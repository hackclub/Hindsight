//! Cursor's agent and its Tab completions, through the hooks in `~/.cursor/hooks.json`
//! (installed by `connect`). Typing in Cursor is the VS Code extension's job.
//!
//! Cursor's hooks have their own names and fields, so [`translate`] turns each payload into
//! the Claude Code shaped [`HookInput`] that `hook::map_hook` reads:
//!
//! | Cursor               | as                   | notes                                        |
//! | -------------------- | -------------------- | -------------------------------------------- |
//! | `beforeSubmitPrompt` | `UserPromptSubmit`   | a background agent's prompt isn't yours      |
//! | `postToolUse`        | `PostToolUse`        | not `Write`: `afterFileEdit` records edits   |
//! | `postToolUseFailure` | `PostToolUseFailure` |                                              |
//! | `afterFileEdit`      | `PostToolUse` `Write`| with the `edits`, so lines are counted once  |
//! | `afterAgentResponse` | nothing              | the reply's length, for the turn's `stop`    |
//! | `stop`               | `Stop`, or `Interrupt` when you stopped it, with the turn's tokens |
//! | `afterTabFileEdit`   | nothing              | the lines go to the local AI-lines table     |
//! | `sessionStart`       | nothing              | remembers background agents                  |
//!
//! Seen in Cursor 3.32 on Windows, where Cursor runs every hook through PowerShell. The edit
//! tool's `postToolUse` is `Write` with the whole new file as `content`, while
//! `afterFileEdit` has just the replaced and new text. `stop` carries the turn's tokens
//! (Cursor's `getTurnUsageAndReset`), though Cursor's docs don't list them.
//!
//! **Privacy:** `user_email`, on every payload, is never read; nor is a failure's
//! `error_message`. Of a tool's output only a shell command's exit code is read, and its
//! command only to see whether it ran a test, build or lint (see `checks`). The agent's reply is read only for its length; the
//! prompt and the edited text only for a length, line counts and keyed hashes, as for
//! Claude Code.

use std::collections::HashSet;

use anyhow::Result;
use hindsight_core::privacy::Hasher;
use serde_json::{json, Value};

use crate::checks::{self, Exit};
use crate::db::Db;
use crate::hook::{line_hash, tracked_line, HookInput, ReportedUsage};

/// The tool name Cursor's file edits have in `postToolUse` and as `afterFileEdit`'s matcher.
const EDIT_TOOL: &str = "Write";

fn event(v: &Value) -> Option<&str> {
    v.get("hook_event_name")?.as_str()
}

fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

/// What the hook prints. Cursor reads a hook's output as JSON, and `beforeSubmitPrompt`
/// could hold the prompt back without `continue`.
pub fn response(v: &Value) -> &'static str {
    if event(v) == Some("beforeSubmitPrompt") {
        r#"{"continue":true}"#
    } else {
        "{}"
    }
}

/// The first workspace folder. Cursor sends them URI style, `/C:/Users/...` on Windows.
fn workspace_root(v: &Value) -> Option<String> {
    let root = v.get("workspace_roots")?.as_array()?.first()?.as_str()?;
    let b = root.as_bytes();
    let root = if b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':' {
        &root[1..]
    } else {
        root
    };
    (!root.is_empty()).then(|| root.to_string())
}

/// The model id: `model_id` (`grok-4.7`) when there is one, since `model` may add the
/// effort to it (`grok-4.7-medium`). `default` (Cursor's Auto, as the CLI sends it) names
/// no model.
fn model(v: &Value) -> Option<String> {
    text(v, "model_id")
        .or_else(|| text(v, "model"))
        .filter(|m| *m != "default")
        .map(str::to_string)
}

/// The turn's tokens, on `stop`. Cursor counts cached input inside `input_tokens` (it works
/// out its cache hit rate as cache reads over input, capped at 1), while Hindsight keeps
/// cache reads apart, as Anthropic counts them.
fn usage(v: &Value) -> Option<ReportedUsage> {
    let n = |key: &str| v.get(key).and_then(Value::as_u64);
    let (input, output) = (n("input_tokens"), n("output_tokens"));
    if input.is_none() && output.is_none() {
        return None;
    }
    let cache_read = n("cache_read_tokens").unwrap_or(0);
    Some(ReportedUsage {
        model: model(v),
        reply_chars: None,
        input: input.unwrap_or(0).saturating_sub(cache_read),
        output: output.unwrap_or(0),
        cache_read,
        cache_write: n("cache_write_tokens").unwrap_or(0),
    })
}

/// A tool call's `duration`, which Cursor gives in milliseconds with a fraction.
fn duration_ms(v: &Value) -> Option<u64> {
    let ms = v.get("duration")?.as_f64()?;
    // Saturating: a negative or huge value can't wrap around.
    (ms.is_finite() && ms >= 0.0).then(|| ms.round() as u64)
}

/// How a shell command ended. Cursor (3.32) fires `postToolUseFailure` for a non-zero exit,
/// though on one of its paths it is `postToolUse` with the exit code in `tool_output`. A zero
/// there proves nothing: a command that was sent to the background, or that you rejected, has
/// no exit code yet, and Cursor fills in 0 for it. A timeout, a denial or an abort says so in
/// `failure_type` and `is_interrupt`, and one that took no time never ran.
fn exit(v: &Value) -> Exit {
    let failed = if event(v) == Some("postToolUseFailure") {
        text(v, "failure_type") == Some("error")
            && v.get("is_interrupt") != Some(&Value::Bool(true))
            && duration_ms(v) != Some(0)
    } else {
        text(v, "tool_output")
            .and_then(|o| serde_json::from_str::<Value>(o).ok())
            .and_then(|o| o.get("exitCode")?.as_i64())
            .is_some_and(|code| code != 0)
    };
    if failed {
        Exit::Failed
    } else {
        Exit::Unknown
    }
}

/// The payload as Claude Code would have sent it. An event Hindsight doesn't use comes back
/// with no `hook_event_name`, which records nothing.
pub fn translate(v: &Value) -> HookInput {
    let mut input = HookInput {
        session_id: text(v, "conversation_id")
            .or_else(|| text(v, "session_id"))
            .map(str::to_string),
        cwd: workspace_root(v),
        turn_id: text(v, "generation_id").map(str::to_string),
        model: model(v),
        ..HookInput::default()
    };
    let tool = || text(v, "tool_name").map(str::to_string);
    let name = match event(v) {
        Some("beforeSubmitPrompt") => {
            input.prompt = Some(text(v, "prompt").unwrap_or("").to_string());
            "UserPromptSubmit"
        }
        // An edit is recorded from `afterFileEdit`, whose text is the edit's alone.
        Some("postToolUse") if text(v, "tool_name") == Some(EDIT_TOOL) => {
            return HookInput::default();
        }
        Some(name @ ("postToolUse" | "postToolUseFailure")) => {
            input.tool_name = tool();
            input.tool_input = v.get("tool_input").cloned();
            input.duration_ms = duration_ms(v);
            if text(v, "tool_name").is_some_and(checks::is_shell) {
                input.exit = Some(exit(v));
            }
            if name == "postToolUseFailure" {
                input.is_interrupt = v.get("is_interrupt").and_then(Value::as_bool);
                "PostToolUseFailure"
            } else {
                "PostToolUse"
            }
        }
        Some("afterFileEdit") => {
            input.tool_name = Some(EDIT_TOOL.into());
            input.tool_input = Some(json!({
                "file_path": v.get("file_path").cloned().unwrap_or(Value::Null),
                "edits": v.get("edits").cloned().unwrap_or(Value::Null),
            }));
            "PostToolUse"
        }
        Some("stop") => {
            input.agent_usage = usage(v);
            if text(v, "status") == Some("aborted") {
                "Interrupt"
            } else {
                "Stop"
            }
        }
        _ => return HookInput::default(),
    };
    input.hook_event_name = Some(name.into());
    input
}

fn background_key(session_hash: &str) -> String {
    format!("cursor_background:{session_hash}")
}

fn reply_key(session_hash: &str) -> String {
    format!("cursor_reply:{session_hash}")
}

/// What needs the database: `sessionStart` remembers a background agent's session, whose
/// prompts are then the agent's, not yours (it runs on its own, and a script can start one).
/// `afterAgentResponse` adds up how much text the agent showed, for the turn's `stop`.
pub fn note_session(db: &Db, hasher: &Hasher, v: &Value, input: &mut HookInput) -> Result<()> {
    let Some(session) = text(v, "conversation_id").or_else(|| text(v, "session_id")) else {
        return Ok(());
    };
    let session_hash = hasher.hash(session);
    let key = background_key(&session_hash);
    match event(v) {
        Some("sessionStart") if v.get("is_background_agent") == Some(&Value::Bool(true)) => {
            db.kv_set(&key, "1")?;
        }
        Some("beforeSubmitPrompt") => input.headless = db.kv_get(&key)?.is_some(),
        Some("afterAgentResponse") => {
            let chars = text(v, "text").map_or(0, |t| t.chars().count() as u64);
            let key = reply_key(&session_hash);
            let before = db.kv_get(&key)?.and_then(|n| n.parse::<u64>().ok());
            db.kv_set(&key, &(before.unwrap_or(0) + chars).to_string())?;
        }
        Some("stop") => {
            let key = reply_key(&session_hash);
            let chars = db.kv_get(&key)?.and_then(|n| n.parse::<u64>().ok());
            db.kv_delete(&key)?;
            input
                .agent_usage
                .get_or_insert_with(ReportedUsage::default)
                .reply_chars = Some(chars.unwrap_or(0));
        }
        _ => {}
    }
    Ok(())
}

/// Keyed hashes of the lines an accepted Tab completion wrote, for "how much of the AI's
/// code you kept". A completion often finishes a line you started, so an edit's first line
/// is taken whole from `new_line` (the line as it ends up); one that starts with a line break
/// leaves that line alone. Lines it only moved are left out, as for the agent's edits.
pub fn tab_line_hashes(v: &Value, hasher: &Hasher) -> Vec<String> {
    if event(v) != Some("afterTabFileEdit") {
        return Vec::new();
    }
    let Some(edits) = v.get("edits").and_then(Value::as_array) else {
        return Vec::new();
    };
    let (mut old, mut added) = (HashSet::new(), Vec::new());
    for e in edits {
        old.extend(text(e, "old_string").unwrap_or("").lines());
        old.extend(text(e, "old_line"));
        let new = text(e, "new_string").unwrap_or("");
        if new.is_empty() {
            continue;
        }
        let mut pieces = new.split('\n');
        let first = pieces.next().unwrap_or("");
        if !first.trim().is_empty() {
            added.push(text(e, "new_line").unwrap_or(first));
        }
        added.extend(pieces);
    }
    let old: HashSet<&str> = old.into_iter().filter_map(tracked_line).collect();
    let mut seen = HashSet::new();
    added
        .into_iter()
        .filter_map(tracked_line)
        .filter(|l| !old.contains(l) && seen.insert(*l))
        .map(|l| line_hash(hasher, l))
        .collect()
}

/// The project a Tab completion was in, for its lines.
pub fn tab_project(v: &Value) -> Option<String> {
    workspace_root(v)
        .as_deref()
        .and_then(crate::hook::project_from_cwd)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hindsight_core::{EventKind, Source};

    fn hasher() -> Hasher {
        Hasher::new([7; 32])
    }

    /// Fields every payload has, as Cursor 3.32 sends them (the email is a placeholder).
    fn payload(event: &str, extra: Value) -> Value {
        let mut v = json!({
            "conversation_id": "2baa822a", "generation_id": "ca88cefc",
            "model": "grok-4.7-medium", "model_id": "grok-4.7",
            "hook_event_name": event, "cursor_version": "3.32.10",
            "workspace_roots": ["/C:/Users/me/code/cursor-test"],
            "user_email": "someone@example.invalid", "transcript_path": null
        });
        for (k, val) in extra.as_object().unwrap() {
            v[k] = val.clone();
        }
        v
    }

    fn events(v: &Value) -> Vec<hindsight_core::Event> {
        crate::hook::map_hook(
            &translate(v),
            Source::cursor_agent(),
            chrono::Utc::now(),
            &hasher(),
        )
    }

    #[test]
    fn a_prompt_starts_a_run_in_the_workspace_folder() {
        let v = payload(
            "beforeSubmitPrompt",
            json!({"prompt": "Add a multiply function", "composer_mode": "agent", "attachments": []}),
        );
        let input = translate(&v);
        assert_eq!(input.cwd.as_deref(), Some("C:/Users/me/code/cursor-test"));
        assert_eq!(input.model.as_deref(), Some("grok-4.7"));
        let e = events(&v);
        let kinds: Vec<_> = e.iter().map(|e| e.kind).collect();
        assert_eq!(
            kinds,
            [EventKind::PromptSubmitted, EventKind::AgentRunStarted]
        );
        assert_eq!(e[0].meta.text_len, Some(23));
        assert_eq!(e[0].project.as_deref(), Some("cursor-test"));
        assert_eq!(response(&v), r#"{"continue":true}"#);
        assert_eq!(response(&payload("stop", json!({}))), "{}");
    }

    #[test]
    fn tools_are_recorded_and_edits_counted_once_from_after_file_edit() {
        let read = payload(
            "postToolUse",
            json!({"tool_name": "Read", "tool_input": {"file_path": "C:\\code\\math.js"},
                   "tool_output": "{\"content_length\":121}", "duration": 6.548}),
        );
        let e = events(&read);
        assert_eq!(e[0].meta.tool_name.as_deref(), Some("Read"));
        assert_eq!(e[0].meta.duration_ms, Some(7));
        assert_eq!(e[0].meta.language.as_deref(), Some("JavaScript"));

        // The edit tool's call carries the whole file: counting it would add every line.
        let write = payload(
            "postToolUse",
            json!({"tool_name": "Write",
                   "tool_input": {"file_path": "C:\\code\\math.js", "content": "a\nb\nc\nd\n"}}),
        );
        assert!(events(&write).is_empty());

        let edit = payload(
            "afterFileEdit",
            json!({"file_path": "C:\\code\\math.js", "edits": [{
                "old_string": "module.exports = { add, subtract };",
                "new_string": "function multiply(a, b) {\n  return a * b;\n}\n\nmodule.exports = { add, subtract, multiply };"
            }]}),
        );
        let e = events(&edit);
        assert_eq!(e[0].meta.tool_name.as_deref(), Some("Write"));
        assert_eq!(
            (e[0].meta.lines_added, e[0].meta.lines_removed),
            (Some(5), Some(1))
        );
        let lines = crate::hook::ai_line_hashes(&translate(&edit), &hasher());
        // `function multiply(a, b) {`, `return a * b;` and the new exports line.
        assert_eq!(lines.len(), 3);
    }

    #[test]
    fn a_failed_tool_call_never_reads_the_error() {
        let v = payload(
            "postToolUseFailure",
            json!({"tool_name": "Shell", "tool_input": {"command": "npm test"},
                   "error_message": "secret output", "failure_type": "error",
                   "duration": 10, "is_interrupt": true}),
        );
        let e = events(&v);
        assert_eq!(e[0].meta.tool_failed, Some(true));
        assert_eq!(e[0].meta.interrupted, Some(true));
        assert!(!serde_json::to_string(&e[0]).unwrap().contains("secret"));
    }

    #[test]
    fn a_shell_command_can_only_be_known_to_have_failed() {
        use hindsight_core::CheckResult::{self, *};
        let result = |event: &str, extra: Value| -> CheckResult {
            let mut v = payload(
                event,
                json!({"tool_name": "Shell", "duration": 1200.5, "is_interrupt": false,
                       "tool_input": {"command": "cargo test secret", "cwd": ""}}),
            );
            for (k, val) in extra.as_object().unwrap() {
                v[k] = val.clone();
            }
            let e = events(&v);
            assert_eq!(e[0].meta.checks.len(), 1);
            assert!(!serde_json::to_string(&e).unwrap().contains("secret"));
            e[0].meta.checks[0].result
        };
        let failure = "postToolUseFailure";
        let error = json!({"failure_type": "error", "error_message": "secret"});
        assert_eq!(result(failure, error), Failed);
        for extra in [
            json!({"failure_type": "timeout"}),
            json!({"failure_type": "permission_denied"}),
            json!({"failure_type": "error", "is_interrupt": true}),
            json!({"failure_type": "error", "duration": 0}),
            json!({}),
        ] {
            assert_eq!(result(failure, extra.clone()), Unknown, "{extra}");
        }
        let output = |o: &str| json!({ "tool_output": o });
        let exited = r#"{"output":"secret","exitCode":101}"#;
        assert_eq!(result("postToolUse", output(exited)), Failed);
        // 0 is also what a command in the background gets.
        let zero = r#"{"output":"secret","exitCode":0}"#;
        assert_eq!(result("postToolUse", output(zero)), Unknown);
        assert_eq!(result("postToolUse", output("secret")), Unknown);
    }

    #[test]
    fn a_turn_ends_with_its_tokens_and_stopping_it_counts_as_an_interrupt() {
        let tokens = json!({"status": "completed", "loop_count": 0,
            "input_tokens": 70122, "output_tokens": 541,
            "cache_read_tokens": 58496, "cache_write_tokens": 0});
        let input = translate(&payload("stop", tokens.clone()));
        assert_eq!(input.hook_event_name.as_deref(), Some("Stop"));
        let u = input.agent_usage.unwrap();
        assert_eq!(
            (u.input, u.output, u.cache_read, u.cache_write),
            (11626, 541, 58496, 0)
        );
        assert_eq!(u.model.as_deref(), Some("grok-4.7"));

        let mut aborted = tokens;
        aborted["status"] = json!("aborted");
        let e = events(&payload("stop", aborted));
        assert_eq!(e[0].kind, EventKind::AgentRunFinished);
        assert_eq!(e[0].meta.interrupts, Some(1));

        // The CLI on Auto names no model.
        let mut auto = payload("stop", json!({"input_tokens": 5, "output_tokens": 1}));
        auto["model"] = json!("default");
        auto.as_object_mut().unwrap().remove("model_id");
        assert_eq!(translate(&auto).agent_usage.unwrap().model, None);

        // An older Cursor without tokens on `stop` still ends the run.
        assert!(translate(&payload("stop", json!({"status": "completed"})))
            .agent_usage
            .is_none());
    }

    #[test]
    fn the_replies_length_goes_to_the_turns_stop() {
        let (db, h) = (Db::open_in_memory().unwrap(), Hasher::new([1; 32]));
        for text in ["Here is the plan.", "Done."] {
            let v = payload("afterAgentResponse", json!({ "text": text }));
            let mut input = translate(&v);
            note_session(&db, &h, &v, &mut input).unwrap();
        }
        let v = payload(
            "stop",
            json!({"status": "completed", "input_tokens": 10, "output_tokens": 5}),
        );
        let mut input = translate(&v);
        note_session(&db, &h, &v, &mut input).unwrap();
        assert_eq!(input.agent_usage.unwrap().reply_chars, Some(22));
        // The next turn starts from nothing.
        let mut input = translate(&v);
        note_session(&db, &h, &v, &mut input).unwrap();
        assert_eq!(input.agent_usage.unwrap().reply_chars, Some(0));
    }

    #[test]
    fn events_hindsight_does_not_use_record_nothing() {
        for name in [
            "afterAgentResponse",
            "afterShellExecution",
            "sessionEnd",
            "workspaceOpen",
        ] {
            assert!(
                events(&payload(name, json!({"text": "hi"}))).is_empty(),
                "{name}"
            );
        }
        assert!(events(&payload("afterTabFileEdit", json!({}))).is_empty());
    }

    #[test]
    fn a_background_agents_prompts_are_not_yours() {
        let db = Db::open_in_memory().unwrap();
        let h = hasher();
        let start = |bg: bool, conv: &str| {
            let mut v = payload("sessionStart", json!({"is_background_agent": bg}));
            v["conversation_id"] = json!(conv);
            note_session(&db, &h, &v, &mut HookInput::default()).unwrap();
        };
        let prompt = |conv: &str| {
            let mut v = payload("beforeSubmitPrompt", json!({"prompt": "go"}));
            v["conversation_id"] = json!(conv);
            let mut input = translate(&v);
            note_session(&db, &h, &v, &mut input).unwrap();
            crate::hook::map_hook(&input, Source::cursor_agent(), chrono::Utc::now(), &h)
                .iter()
                .map(|e| e.kind)
                .collect::<Vec<_>>()
        };
        start(true, "bg");
        start(false, "fg");
        assert_eq!(prompt("bg"), [EventKind::AgentRunStarted]);
        assert_eq!(
            prompt("fg"),
            [EventKind::PromptSubmitted, EventKind::AgentRunStarted]
        );
    }

    #[test]
    fn tab_completions_are_remembered_as_ai_lines_whole() {
        let h = hasher();
        let tab = |edits: Value| {
            let mut v = payload(
                "afterTabFileEdit",
                json!({"file_path": "c:\\code\\math.js"}),
            );
            v["model"] = json!("tab");
            v["edits"] = edits;
            tab_line_hashes(&v, &h)
        };
        // You typed `func`, Tab wrote the rest of the line: the whole line is the AI's.
        let finished = tab(
            json!([{"old_string": "", "new_string": "tion divide(a, b) {",
            "range": {"start_line_number": 15, "start_column": 5}, "old_line": "func",
            "new_line": "function divide(a, b) {"}]),
        );
        assert_eq!(finished, [line_hash(&h, "function divide(a, b) {")]);

        // A completion starting at the end of your line leaves that line alone.
        let body = tab(json!([{"old_string": "",
            "new_string": "\n  return a / b;\n}\n\nmodule.exports = { add, subtract, multiply, divide };",
            "old_line": "function divide(a, b) {", "new_line": "function divide(a, b) {"}]));
        assert_eq!(
            body,
            [
                line_hash(&h, "return a / b;"),
                line_hash(&h, "module.exports = { add, subtract, multiply, divide };")
            ]
        );

        // Deleting lines adds none.
        assert!(tab(
            json!([{"old_string": "\nmodule.exports = { add };\n", "new_string": "",
            "old_line": "", "new_line": ""}])
        )
        .is_empty());
        assert_eq!(
            tab_project(&payload("afterTabFileEdit", json!({}))).as_deref(),
            Some("cursor-test")
        );
    }
}
