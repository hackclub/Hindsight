//! Kimi Code, through the `[[hooks]]` in its `config.toml` (installed by `connect`).
//!
//! The events have Claude Code's names, with fields of their own: a prompt is a list of parts,
//! every payload says whose it is (`agent_id`, `"main"` for the agent you talk to), a file's
//! path is `path`, and `Interrupt` says you stopped it. [`translate`] turns them into a
//! [`HookInput`].
//!
//! * **Tokens and the model** are in the session's log (`agents/main/wire.jsonl`): a
//!   `usage.record` line per model request, and the model's id when the turn ends.
//!   `Stop` names the file; `Interrupt` doesn't, so it's looked up by the session's id.
//! * **Runs you didn't prompt** (a background task finished) are told apart by `TurnStarted`'s
//!   `origin_kind`.
//! * **Headless runs** (`kimi -p`) are known by the command line (see
//!   `gemini::session_is_headless`). They exit before running `Stop`. On macOS and Linux Kimi
//!   Code renames its process, which hides its arguments, and neither the payloads nor the
//!   session's files say it either: there, a `-p` prompt counts as typed.
//!
//! **Privacy:** as `gemini`: prompts, paths and contents are read for a length, a line count
//! or a keyed hash, and only token counts and the model id are read from the log.

use std::path::{Path, PathBuf};

use anyhow::Result;
use hindsight_core::pricing::Tokens;
use hindsight_core::privacy::Hasher;
use serde_json::Value;

use crate::db::Db;
use crate::gemini;
use crate::hook::{HookInput, ReportedUsage};

/// The hook events that are recorded, which are the ones `connect` asks for.
pub const EVENTS: [&str; 7] = [
    "UserPromptSubmit",
    "TurnStarted",
    "PostToolUse",
    "PostToolUseFailure",
    "Stop",
    "StopFailure",
    "Interrupt",
];

/// Most bytes of a session's log read in one go; a longer one is read from its end.
const MAX_LOG_READ: u64 = 64 * 1024 * 1024;

fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

/// Whether a payload is about a subagent, which the agent started, not you.
fn is_subagent(v: &Value) -> bool {
    text(v, "agent_id").is_some_and(|id| id != "main")
}

/// Whether this hook payload is one we record. Of a subagent only its tool calls: its prompts
/// and its end are inside a run of yours. A turn is only news when nobody prompted it.
pub fn wanted(v: &Value) -> bool {
    match text(v, "hook_event_name") {
        Some("PostToolUse" | "PostToolUseFailure") => true,
        Some("TurnStarted") => {
            !is_subagent(v) && text(v, "origin_kind").is_some_and(|k| k != "user")
        }
        Some(e) => EVENTS.contains(&e) && !is_subagent(v),
        None => false,
    }
}

/// A prompt's text: a string, or a list of parts of which some are text.
fn prompt_text(v: &Value) -> Option<String> {
    match v.get("prompt")? {
        Value::String(s) => Some(s.clone()),
        Value::Array(parts) => Some(
            parts
                .iter()
                .filter_map(|p| text(p, "text"))
                .collect::<Vec<_>>()
                .join("\n"),
        ),
        _ => None,
    }
}

/// A Kimi Code hook payload as the common [`HookInput`]. Only the fields `map_hook` reads are
/// taken.
pub fn translate(v: &Value) -> HookInput {
    let owned = |key: &str| text(v, key).map(str::to_string);
    let event = match text(v, "hook_event_name") {
        Some("TurnStarted") => "AgentRunStart",
        // The model request failed: the run is over, and no `Stop` follows.
        Some("StopFailure") => "Stop",
        other => other.unwrap_or_default(),
    };
    let tool = text(v, "tool_name").unwrap_or_default();
    HookInput {
        hook_event_name: Some(event.to_string()),
        session_id: owned("session_id"),
        cwd: owned("cwd"),
        prompt: (event == "UserPromptSubmit")
            .then(|| prompt_text(v))
            .flatten(),
        tool_name: owned("tool_name"),
        // For the other tools a path could be anything, so their inputs are dropped.
        tool_input: matches!(tool, "Read" | "Write" | "Edit")
            .then(|| v.get("tool_input").cloned())
            .flatten(),
        last_message_chars: text(v, "response_text").map(|t| t.chars().count() as u64),
        ..HookInput::default()
    }
}

/// What `emit` can't get from the payload alone, put on `input`: whether a prompt was typed,
/// and a finished run's tokens.
pub fn annotate(
    db: &Db,
    hasher: &Hasher,
    v: &Value,
    input: &mut HookInput,
    home: Option<&Path>,
) -> Result<()> {
    let Some(session) = input.session_id.as_deref() else {
        return Ok(());
    };
    match input.hook_event_name.as_deref() {
        Some("UserPromptSubmit") => {
            input.headless = gemini::session_is_headless(
                db,
                &format!("kimi_headless:{}", hasher.hash(session)),
                "kimi",
                args_are_headless,
            )?;
        }
        Some("Stop" | "Interrupt") => {
            let log = text(v, "transcript_path")
                .map(PathBuf::from)
                .or_else(|| find_log(home?, session));
            let run = log
                .and_then(|p| crate::qwen::read_end(&p, MAX_LOG_READ).ok())
                .map(|bytes| parse_run(&bytes))
                .unwrap_or_default();
            input.agent_usage = Some(ReportedUsage {
                // Kimi says only what its last message was, not the ones before it.
                reply_chars: input.last_message_chars,
                ..run
            });
        }
        _ => {}
    }
    Ok(())
}

/// Kimi Code's folder: `$KIMI_CODE_HOME`, or `~/.kimi-code`.
pub fn kimi_home(home: &Path) -> PathBuf {
    crate::config::env_dir("KIMI_CODE_HOME").unwrap_or_else(|| home.join(".kimi-code"))
}

/// The log of a session's main agent: `sessions/<folder of the project>/<session>/agents/main`.
fn find_log(kimi: &Path, session: &str) -> Option<PathBuf> {
    // It goes in a path, so it must be a plain name.
    if session.contains(['/', '\\']) || session.contains("..") {
        return None;
    }
    std::fs::read_dir(kimi.join("sessions"))
        .ok()?
        .flatten()
        .map(|e| {
            e.path()
                .join(session)
                .join("agents")
                .join("main")
                .join("wire.jsonl")
        })
        .find(|p| p.is_file())
}

/// Whether a `kimi` command line runs one prompt and exits. `kimi acp` is an editor driving
/// Kimi Code for you to type into.
fn args_are_headless(args: &[String]) -> bool {
    args.iter()
        .take_while(|a| *a != "--")
        .any(|a| a == "-p" || a == "--prompt" || a.starts_with("--prompt="))
}

/// The tokens and model of the last turn in a session's log.
fn parse_run(bytes: &[u8]) -> ReportedUsage {
    let mut run = ReportedUsage::default();
    let mut tokens = Tokens::default();
    // What the user calls the model in their config, if the log doesn't say its id.
    let mut alias = None;
    for line in bytes.split(|b| *b == b'\n') {
        let Ok(v) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        match text(&v, "type") {
            Some("turn.prompt") => {
                tokens = Tokens::default();
                run = ReportedUsage::default();
            }
            Some("usage.record") if text(&v, "usageScope") == Some("turn") => {
                let n = |key: &str| {
                    v.pointer(&format!("/usage/{key}"))
                        .and_then(Value::as_u64)
                        .unwrap_or(0)
                };
                tokens.add(&Tokens {
                    input: n("inputOther"),
                    output: n("output"),
                    cache_read: n("inputCacheRead"),
                    cache_write: n("inputCacheCreation"),
                });
                alias = text(&v, "model").map(str::to_string);
            }
            Some("turn.ended") => {
                run.model = v
                    .pointer("/replyModel/model")
                    .and_then(Value::as_str)
                    .map(str::to_string);
            }
            _ => {}
        }
    }
    ReportedUsage {
        model: run.model.or(alias),
        input: tokens.input,
        output: tokens.output,
        cache_read: tokens.cache_read,
        cache_write: tokens.cache_write,
        ..run
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use hindsight_core::{EventKind, Source};
    use serde_json::json;

    const SESSION: &str = "session_db8b0108";

    fn hasher() -> Hasher {
        Hasher::new([9; 32])
    }

    /// As Kimi Code 2.11.0 sends them.
    fn payload(event: &str, extra: Value) -> Value {
        let mut v = json!({
            "hook_event_name": event, "session_id": SESSION, "cwd": "C:/Users/me/proj",
            "client_type": "kimi_code_cli", "agent_id": "main",
        });
        for (k, val) in extra.as_object().unwrap() {
            v[k] = val.clone();
        }
        v
    }

    fn kinds(v: &Value) -> Vec<EventKind> {
        crate::hook::map_hook(&translate(v), Source::kimi_code(), Utc::now(), &hasher())
            .into_iter()
            .map(|e| e.kind)
            .collect()
    }

    const LOG: &str = concat!(
        r#"{"type":"turn.prompt","origin":{"kind":"user"},"turnId":0}"#,
        "\n",
        r#"{"type":"usage.record","model":"m","usage":{"inputOther":9,"output":9},"usageScope":"turn"}"#,
        "\n",
        r#"{"type":"turn.ended","turnId":0,"replyModel":{"model":"old"}}"#,
        "\n",
        r#"{"type":"turn.prompt","origin":{"kind":"user"},"turnId":1}"#,
        "\n",
        r#"{"type":"usage.record","model":"m","usage":{"inputOther":800,"output":50,"inputCacheRead":200,"inputCacheCreation":3},"usageScope":"turn"}"#,
        "\n",
        r#"{"type":"usage.record","model":"m","usage":{"inputOther":800,"output":50,"inputCacheRead":200,"inputCacheCreation":0},"usageScope":"turn"}"#,
        "\n",
        r#"{"type":"usage.record","model":"m","usage":{"inputOther":5,"output":5},"usageScope":"session"}"#,
        "\n",
    );

    #[test]
    fn a_prompt_is_its_text_parts() {
        let v = payload(
            "UserPromptSubmit",
            json!({"prompt": [{"type": "text", "text": "fix"}, {"type": "image"}, {"type": "text", "text": "it"}]}),
        );
        assert!(wanted(&v));
        assert_eq!(translate(&v).prompt.as_deref(), Some("fix\nit"));
        assert_eq!(
            kinds(&v),
            [EventKind::PromptSubmitted, EventKind::AgentRunStarted]
        );
    }

    #[test]
    fn a_turn_is_recorded_only_when_nobody_prompted_it() {
        let yours = payload("TurnStarted", json!({"origin_kind": "user"}));
        assert!(!wanted(&yours));
        let task = payload("TurnStarted", json!({"origin_kind": "background_task"}));
        assert!(wanted(&task));
        assert_eq!(kinds(&task), [EventKind::AgentRunStarted]);
    }

    #[test]
    fn of_a_subagent_only_its_tool_calls_count() {
        let sub = |e: &str| payload(e, json!({"agent_id": "agent-0", "tool_name": "Write"}));
        assert!(wanted(&sub("PostToolUse")));
        for e in ["UserPromptSubmit", "Stop", "Interrupt", "TurnStarted"] {
            assert!(!wanted(&sub(e)), "{e}");
        }
    }

    #[test]
    fn tools_carry_their_path_and_lines() {
        let v = payload(
            "PostToolUse",
            json!({"tool_name": "Edit", "tool_input": {"path": "C:/Users/me/proj/a.js",
                "old_string": "a", "new_string": "b\nc"}}),
        );
        let ev = crate::hook::map_hook(&translate(&v), Source::kimi_code(), Utc::now(), &hasher());
        assert_eq!(ev[0].meta.lines_added, Some(2));
        assert_eq!(ev[0].meta.language.as_deref(), Some("JavaScript"));
        let bash = payload(
            "PostToolUseFailure",
            json!({"tool_name": "Bash", "tool_input": {"command": "x"},
                "error": {"code": "internal"}}),
        );
        assert!(translate(&bash).tool_input.is_none());
    }

    #[test]
    fn the_last_turns_requests_are_added_up() {
        let run = parse_run(LOG.as_bytes());
        assert_eq!(
            (run.input, run.output, run.cache_read, run.cache_write),
            (1600, 100, 400, 3)
        );
        // The turn's end isn't written yet: the name in the config stands in.
        assert_eq!(run.model.as_deref(), Some("m"));
        let ended = format!(
            "{LOG}{}\n",
            r#"{"type":"turn.ended","turnId":1,"replyModel":{"model":"kimi-k3.2"}}"#
        );
        assert_eq!(
            parse_run(ended.as_bytes()).model.as_deref(),
            Some("kimi-k3.2")
        );
    }

    #[test]
    fn stopping_it_finds_the_log_by_session() {
        let dir = std::env::temp_dir().join(format!("hindsight-kimi-{}", uuid::Uuid::now_v7()));
        let main = dir
            .join("sessions/wd_proj_1")
            .join(SESSION)
            .join("agents/main");
        std::fs::create_dir_all(&main).unwrap();
        std::fs::write(main.join("wire.jsonl"), LOG).unwrap();
        let db = Db::open(&dir.join("t.db")).unwrap();
        let v = payload("Interrupt", json!({"turn_id": 1, "reason": "cancelled"}));
        let mut input = translate(&v);
        annotate(&db, &hasher(), &v, &mut input, Some(&dir)).unwrap();
        assert_eq!(input.agent_usage.unwrap().input, 1600);
        assert_eq!(kinds(&v), [EventKind::AgentRunFinished]);
        assert!(find_log(&dir, "../../etc").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_prompt_on_the_command_line_is_headless() {
        let headless = |line: &str| {
            args_are_headless(
                &line
                    .split_whitespace()
                    .map(str::to_string)
                    .collect::<Vec<_>>(),
            )
        };
        assert!(headless("-p fix") && headless("--yolo --prompt=fix"));
        assert!(!headless("") && !headless("--yolo") && !headless("acp"));
    }
}
