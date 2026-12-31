//! Antigravity's agent (the Antigravity app, the IDE and the `agy` CLI all run the same
//! one; all three verified), through the hooks in `~/.gemini/config/hooks.json` (installed by `connect`). Typing
//! in Antigravity IDE is the VS Code extension's job.
//!
//! Antigravity has no prompt hook, so [`translate`] and [`read_turn`] put a run together
//! from what it does have:
//!
//! | Antigravity                       | as                                 | notes                              |
//! | --------------------------------- | ---------------------------------- | ---------------------------------- |
//! | `PreInvocation`, first of a turn  | `AgentRunStart`                    | the turn's prompts come from the transcript |
//! | `PostToolUse`                     | `PostToolUse`, or `PostToolUseFailure` with an `error` | edits in Claude's shapes |
//! | `Stop`                            | `Stop`, or `Interrupt` when you cancelled it | the run's tokens from the transcript |
//! | anything else                     | nothing                            | a subagent's runs are its parent's |
//!
//! Seen in `agy` 1.5.20 (Antigravity IDE 2.8, Windows), which runs each hook through
//! `cmd /s /c "..."` with the payload on stdin and reads a JSON answer from stdout:
//!
//! - The transcript (`transcriptPath`, one JSON line per step) has each model response's
//!   tokens (`input_tokens` without the cached part, `cache_read_tokens`, `output_tokens`),
//!   and each prompt you sent as a `USER_INPUT` step from `USER_EXPLICIT`, with its time.
//!   It's written by the time `Stop` runs, but a prompt sent while the agent was still busy
//!   joins the running turn and may not be in it yet at `PreInvocation`. So prompts are
//!   read from it at both, and after each tool call of a running turn (how long you typed is
//!   only known for a few minutes, see `writing`), from where the last read stopped.
//! - Stopping the agent runs no hook at all, as with Claude Code. The run is closed as
//!   stopped when the next one starts.
//! - A subagent has its own conversation and an empty `lastUserInput`. It never waits for
//!   you, so its runs aren't recorded; its tokens go to the next run its parent finishes in
//!   the same project (the parent often stops before the subagent does, then wakes up when
//!   it reports back).
//!
//! **Privacy:** the transcript holds the whole conversation. Only the step types, times,
//! token counts and model are read from it, and your prompts only for a length and a keyed
//! hash, as for Claude Code. A failed tool's `error` is read only for whether it's empty, a
//! command only to see whether it ran a test, build or lint (see `checks`), and of its
//! `result` only the first line, for the exit code.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use anyhow::Result;
use chrono::{DateTime, Utc};
use hindsight_core::pricing::Tokens;
use hindsight_core::privacy::Hasher;
use hindsight_core::{Event, EventKind, EventMeta, Source};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::checks::Exit;
use crate::db::Db;
use crate::hook::{is_automated_prompt, project_from_cwd, HookInput, ReportedUsage};

/// What every hook prints: no decision of ours, so Antigravity carries on as it would.
pub const RESPONSE: &str = "{}";

/// Most transcript bytes read in one go; a longer backlog is skipped, not parsed.
const MAX_READ: u64 = 64 * 1024 * 1024;

fn event(v: &Value) -> Option<&str> {
    v.get("hookEventName")?.as_str()
}

fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

fn text_any<'a>(v: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| text(v, k))
}

/// A subagent's events carry no prompt: its task came from the agent, not from you.
fn is_subagent(v: &Value) -> bool {
    text(v, "lastUserInput").is_none()
}

/// Which model call of the turn this is; the first is 0 (and may be left out, as protobuf
/// JSON leaves out zeros).
fn invocation(v: &Value) -> u64 {
    v.get("invocationNum").and_then(Value::as_u64).unwrap_or(0)
}

/// Whether this hook can record anything. `PreInvocation` runs before every model call, so
/// the rest are let go before the database is opened: hooks hold the agent up.
pub fn wanted(v: &Value) -> bool {
    match event(v) {
        Some("PreInvocation") => invocation(v) == 0 && !is_subagent(v),
        Some("PostToolUse" | "Stop") => true,
        _ => false,
    }
}

fn session(v: &Value) -> Option<&str> {
    text(v, "conversationId")
}

/// The agent's working directory, else its first workspace folder.
fn cwd(v: &Value) -> Option<String> {
    text(v, "cwd")
        .or_else(|| v.get("workspacePaths")?.as_array()?.first()?.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// `gemini-4-hydrogen-high`. `auto` names no model.
fn model(v: &Value) -> Option<String> {
    text(v, "modelName")
        .filter(|m| *m != "auto")
        .map(str::to_string)
}

/// The keys a file path goes by in Antigravity's tools: the CLI's and the IDE's agent
/// (`read_file`, `edit_file`, `write_file`) and the tools Antigravity's docs list
/// (`view_file`, `replace_file_content`, `write_to_file`...).
const PATH_KEYS: [&str; 3] = ["Path", "TargetFile", "AbsolutePath"];

/// One replacement, as Claude's `old_string` / `new_string`.
fn replacement(e: &Value) -> Value {
    json!({
        "old_string": text_any(e, &["Target", "TargetContent"]).unwrap_or(""),
        "new_string": text_any(e, &["Replacement", "ReplacementContent"]).unwrap_or(""),
    })
}

/// A tool call's arguments in the shapes `hook::map_hook` counts lines from: a file's path,
/// a written file's `content`, an edit's `edits`, and the `command` it looks for checks in, with
/// the folder it ran in.
/// Nothing else is kept (a search, a message).
fn tool_input(name: &str, args: &Value) -> Value {
    let mut input = json!({});
    if let Some(path) = text_any(args, &PATH_KEYS) {
        input["file_path"] = path.into();
    }
    match name {
        "write_file" | "write_to_file" => {
            input["content"] = text_any(args, &["Content", "CodeContent"])
                .unwrap_or("")
                .into();
        }
        "edit_file" | "replace_file_content" | "multi_replace_file_content" => {
            let edits = match args.get("ReplacementChunks").and_then(Value::as_array) {
                Some(chunks) => chunks.iter().map(replacement).collect(),
                None => vec![replacement(args)],
            };
            input["edits"] = Value::Array(edits);
        }
        "run_command" => {
            input["command"] = text(args, "CommandLine").unwrap_or("").into();
            if let Some(dir) = text(args, "Cwd") {
                input["cwd"] = dir.into();
            }
        }
        _ => {}
    }
    input
}

/// How a command ended, from the line Antigravity opens its result with (`Command exited with
/// code 0.`, then the output). One still running opens with something else, and so does one
/// that never ran.
fn exit(v: &Value) -> Exit {
    let code = text(v, "result")
        .and_then(|r| r.lines().next())
        .and_then(|l| l.trim_end().strip_prefix("Command exited with code "))
        .and_then(|l| l.strip_suffix('.')?.parse::<i64>().ok());
    match code {
        Some(0) => Exit::Ok,
        Some(_) => Exit::Failed,
        None => Exit::Unknown,
    }
}

/// The payload as Claude Code would have sent it. A hook Hindsight doesn't use comes back
/// with no `hook_event_name`, which records nothing.
pub fn translate(v: &Value) -> HookInput {
    let mut input = HookInput {
        session_id: session(v).map(str::to_string),
        cwd: cwd(v),
        model: model(v),
        ..HookInput::default()
    };
    let name = match event(v) {
        // The agent starts working. Whether you prompted it is in the transcript.
        Some("PreInvocation") if wanted(v) => "AgentRunStart",
        Some("PostToolUse") => {
            let call = v.get("toolCall");
            let Some(name) = call.and_then(|c| text(c, "name")) else {
                return HookInput::default();
            };
            let args = call.and_then(|c| c.get("args")).unwrap_or(&Value::Null);
            input.tool_input = Some(tool_input(name, args));
            input.tool_name = Some(name.to_string());
            if name == "run_command" {
                input.exit = Some(exit(v));
            }
            if text(v, "error").is_some() {
                "PostToolUseFailure"
            } else {
                "PostToolUse"
            }
        }
        Some("Stop") if !is_subagent(v) => {
            if text(v, "terminationReason") == Some("USER_CANCELED") {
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

/// One transcript line, with only the fields Hindsight reads.
#[derive(Deserialize)]
struct Step {
    step_index: Option<u64>,
    source: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    created_at: Option<String>,
    content: Option<String>,
    model: Option<String>,
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cache_read_tokens: Option<u64>,
}

impl Step {
    fn is_prompt(&self) -> bool {
        self.kind.as_deref() == Some("USER_INPUT")
            && self.source.as_deref() == Some("USER_EXPLICIT")
    }
}

/// What you asked, without what Antigravity wraps around it (the time, your open file).
fn request_text(content: &str) -> &str {
    let inner = content
        .split_once("<USER_REQUEST>")
        .and_then(|(_, rest)| rest.split_once("</USER_REQUEST>"))
        .map_or(content, |(req, _)| req);
    inner.trim()
}

/// Where the transcript was last read, per conversation.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
struct State {
    /// Bytes read so far.
    offset: u64,
    /// The last step counted. None: never read, so only the latest turn counts.
    step: Option<u64>,
    /// A run started and hasn't finished (no `Stop` yet).
    open: bool,
    /// Tokens read outside a run, for the next run to finish.
    #[serde(default)]
    carry: [u64; 3],
    /// Likewise, characters of the agent's replies.
    #[serde(default)]
    carry_reply: u64,
    /// The model of the last response read during a run that hasn't finished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<String>,
}

/// What a read of the transcript found.
#[derive(Debug, Default, PartialEq)]
struct Scan {
    /// Each prompt you sent: when, and its text.
    prompts: Vec<(DateTime<Utc>, String)>,
    tokens: Tokens,
    /// Characters of text the agent showed: its responses' `content`, not their `thinking`
    /// or tool calls. Counted, never kept.
    reply_chars: u64,
    model: Option<String>,
}

fn add(t: &mut Tokens, input: u64, output: u64, cache_read: u64) {
    t.input += input;
    t.output += output;
    t.cache_read += cache_read;
}

/// Read the steps added to the transcript at `path` since `state`, moving it on. A
/// transcript seen for the first time counts from its last prompt: what came before
/// happened before Hindsight was watching. One that got shorter (rewritten) is read again
/// from the start, and only steps after the last one counted count.
fn scan(path: &Path, state: &mut State, now: DateTime<Utc>) -> Result<Scan> {
    let mut file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    if len < state.offset {
        state.offset = 0;
    }
    if len - state.offset > MAX_READ {
        state.offset = len;
        return Ok(Scan::default());
    }
    file.seek(SeekFrom::Start(state.offset))?;
    let mut bytes = Vec::new();
    file.take(len - state.offset).read_to_end(&mut bytes)?;
    // Only whole lines: the last one may still be being written.
    let Some(end) = bytes.iter().rposition(|&b| b == b'\n') else {
        return Ok(Scan::default());
    };
    state.offset += end as u64 + 1;
    let steps: Vec<Step> = String::from_utf8_lossy(&bytes[..end])
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .filter(|s: &Step| match (state.step, s.step_index) {
            (Some(done), Some(i)) => i > done,
            _ => true,
        })
        .collect();
    let from = match state.step {
        Some(_) => 0,
        None => steps.iter().rposition(Step::is_prompt).unwrap_or(0),
    };
    let mut out = Scan::default();
    for s in &steps[from..] {
        if s.is_prompt() {
            let at = s
                .created_at
                .as_deref()
                .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
                .map_or(now, |t| t.with_timezone(&Utc));
            out.prompts.push((
                at,
                request_text(s.content.as_deref().unwrap_or("")).to_string(),
            ));
        }
        if s.kind.as_deref() == Some("PLANNER_RESPONSE") {
            let n = |t: Option<u64>| t.unwrap_or(0);
            add(
                &mut out.tokens,
                n(s.input_tokens),
                n(s.output_tokens),
                n(s.cache_read_tokens),
            );
            if s.model.is_some() {
                out.model.clone_from(&s.model);
            }
            out.reply_chars += s.content.as_deref().map_or(0, |c| c.chars().count() as u64);
        }
    }
    if let Some(last) = steps.iter().filter_map(|s| s.step_index).max() {
        state.step = Some(state.step.map_or(last, |d| d.max(last)));
    } else if state.step.is_none() {
        state.step = Some(0);
    }
    Ok(out)
}

/// `~/...` as Antigravity may write it, from the home directory.
fn expand_home(path: &str) -> PathBuf {
    match path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\")) {
        Some(rest) => crate::config::home_dir()
            .map(|h| h.join(rest))
            .unwrap_or_else(|| PathBuf::from(path)),
        None => PathBuf::from(path),
    }
}

fn state_key(session_hash: &str) -> String {
    format!("antigravity:{session_hash}")
}

/// A finished subagent's tokens wait here (one key each, so two finishing at once can't
/// lose either) for the next run its parent finishes in the project.
fn subagent_prefix(project: Option<&str>) -> String {
    format!("antigravity_subagent:{}:", project.unwrap_or(""))
}

/// What a hook adds from the transcript.
#[derive(Debug, Default)]
pub struct Turn {
    /// To record before the hook's own events: the prompts you sent, and the end of a run
    /// you stopped.
    pub events: Vec<Event>,
    /// On `Stop`: the run's tokens.
    pub usage: Option<ReportedUsage>,
}

/// How many times a read of the transcript is tried again because another hook, running at the
/// same time (an agent can call several tools at once), had read it first.
const READ_TRIES: usize = 10;

/// Read the transcript for a run's start (`PreInvocation`), a tool call in it (`PostToolUse`,
/// for the prompts you sent meanwhile) or its end (`Stop`). `headless`: the prompts weren't
/// typed into a session, so they aren't recorded as yours.
pub fn read_turn(
    db: &Db,
    hasher: &Hasher,
    v: &Value,
    now: DateTime<Utc>,
    headless: bool,
) -> Result<Turn> {
    let at_stop = event(v) == Some("Stop");
    let at_start = event(v) == Some("PreInvocation") && wanted(v);
    let at_tool = event(v) == Some("PostToolUse");
    let (Some(session), Some(path)) = (session(v), text(v, "transcriptPath")) else {
        return Ok(Turn::default());
    };
    if !(at_stop || at_start || at_tool) {
        return Ok(Turn::default());
    }
    let session_hash = hasher.hash(session);
    let project = cwd(v).as_deref().and_then(project_from_cwd);
    let key = state_key(&session_hash);
    let source = Source::antigravity_agent();
    let new_event = |at: DateTime<Utc>, kind: EventKind, mut meta: EventMeta| {
        meta.session_hash = Some(session_hash.clone());
        Event::new(at, source.clone(), kind)
            .with_project(project.clone())
            .with_meta(meta)
    };

    for _ in 0..READ_TRIES {
        let stored = db.kv_get(&key)?;
        let mut state: State = stored
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_default();
        // Only a run of yours that's going on. A subagent's never counts as open.
        if at_tool && !state.open {
            return Ok(Turn::default());
        }
        let found = scan(&expand_home(path), &mut state, now).unwrap_or_default();
        let saved =
            |state: &State| db.kv_swap(&key, stored.as_deref(), &serde_json::to_string(state)?);

        if !at_tool && is_subagent(v) {
            // Only `Stop` gets here for a subagent (see `wanted`).
            if !saved(&state)? {
                continue;
            }
            let t = &found.tokens;
            if t.total() > 0 {
                db.kv_set(
                    &format!("{}{session_hash}", subagent_prefix(project.as_deref())),
                    &format!("{} {} {}", t.input, t.output, t.cache_read),
                )?;
            }
            return Ok(Turn::default());
        }

        let mut turn = Turn::default();
        let known = found.model.clone().or_else(|| state.model.take());
        let mut tokens = found.tokens;
        let carried = std::mem::take(&mut state.carry);
        add(&mut tokens, carried[0], carried[1], carried[2]);
        let reply = found.reply_chars + std::mem::take(&mut state.carry_reply);

        if at_start && state.open {
            // The last run never got its `Stop`: you stopped it. It ends here, with what it
            // used.
            let mut fin = new_event(now, EventKind::AgentRunFinished, EventMeta::default());
            fin.meta.interrupts = Some(1);
            crate::attach_usage(&mut fin, &tokens, known.clone().or_else(|| model(v)));
            crate::attach_reply(&mut fin, reply);
            turn.events.push(fin);
        } else if !at_stop {
            // For the run to finish with.
            state.carry = [tokens.input, tokens.output, tokens.cache_read];
            state.carry_reply = reply;
            if at_tool {
                state.model.clone_from(&known);
            }
        }
        if !headless {
            // One T3 Code sent by itself (a scheduled task, another agent) isn't yours either.
            let yours = |(_, prompt): &&(_, String)| !is_automated_prompt(prompt);
            for (at, prompt) in found.prompts.iter().filter(yours) {
                turn.events.push(new_event(
                    *at,
                    EventKind::PromptSubmitted,
                    hasher.prompt_meta(prompt, None),
                ));
            }
        }
        state.open = !at_stop;
        if !saved(&state)? {
            continue;
        }
        if at_stop {
            for (_, value) in db.kv_take_prefix(&subagent_prefix(project.as_deref()))? {
                let mut n = value.split(' ').map(|n| n.parse::<u64>().unwrap_or(0));
                let mut next = || n.next().unwrap_or(0);
                add(&mut tokens, next(), next(), next());
            }
            turn.usage = Some(ReportedUsage {
                model: known.or_else(|| model(v)),
                reply_chars: Some(reply),
                input: tokens.input,
                output: tokens.output,
                cache_read: tokens.cache_read,
                cache_write: 0,
            });
        }
        return Ok(turn);
    }
    // A tool call can do without: the next hook reads what this one would have, and its own
    // event has to be recorded either way.
    if at_tool {
        return Ok(Turn::default());
    }
    anyhow::bail!("other hooks kept reading the transcript first")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hook::map_hook;

    fn hasher() -> Hasher {
        Hasher::new([5; 32])
    }

    /// The project folder, as this system writes paths: its name is the project.
    const CWD: &str = if cfg!(windows) {
        r"C:\Users\me\code\ag-test"
    } else {
        "/home/me/code/ag-test"
    };

    /// Fields every payload has, as `agy` 1.5.20 sends them (on Windows).
    fn payload(event: &str, transcript: &Path, extra: Value) -> Value {
        let mut v = json!({
            "conversationId": "e00a79bf-742b-4d5e-ad36-5c1505c71d89",
            "cwd": CWD,
            "workspacePaths": [CWD],
            "transcriptPath": transcript.to_string_lossy(),
            "artifactDirectoryPath": r"C:\Users\me\.gemini\antigravity\brain\e00a79bf",
            "modelName": "gemini-4-hydrogen-high",
            "lastUserInput": "Change add to print its result",
            "hookEventName": event,
        });
        for (k, val) in extra.as_object().unwrap() {
            v[k] = val.clone();
        }
        v
    }

    fn tool(name: &str, args: Value, error: &str) -> Value {
        payload(
            "PostToolUse",
            Path::new("t.jsonl"),
            json!({"stepIdx": 9, "error": error,
                   "toolCall": {"id": "call_1", "name": name, "args": args}}),
        )
    }

    #[test]
    fn a_commands_result_opens_with_its_exit_code() {
        use hindsight_core::CheckResult::*;
        for (result, expected) in [
            (
                json!("Command exited with code 0.\nOutput:\nsecret"),
                Passed,
            ),
            (
                json!("Command exited with code 101.\nOutput:\nsecret"),
                Failed,
            ),
            // Still running, never ran, or only the output says so.
            (json!("Tool is running as a background task"), Unknown),
            (json!("secret\nCommand exited with code 0."), Unknown),
            (json!("Command exited with code 0. secret"), Unknown),
            (json!(null), Unknown),
        ] {
            let args = json!({"CommandLine": "cargo test secret", "Cwd": CWD});
            let mut v = tool("run_command", args, "");
            v["result"] = result.clone();
            let e = map(&v);
            assert_eq!(e[0].meta.checks.len(), 1);
            assert_eq!(e[0].meta.checks[0].result, expected, "{result}");
            assert!(!serde_json::to_string(&e).unwrap().contains("secret"));
        }
    }

    #[test]
    fn a_command_is_told_apart_by_the_folder_it_ran_in() {
        let target = |dir: &str| {
            let dir = Path::new(CWD).join(dir);
            let args = json!({"CommandLine": "npm test", "Cwd": dir});
            map(&tool("run_command", args, ""))[0].meta.checks[0]
                .target
                .clone()
        };
        assert!(target("web").is_some());
        assert_ne!(target("web"), target("api"));
    }

    fn map(v: &Value) -> Vec<Event> {
        map_hook(
            &translate(v),
            Source::antigravity_agent(),
            Utc::now(),
            &hasher(),
        )
    }

    #[test]
    fn only_a_turns_first_model_call_starts_a_run() {
        let t = Path::new("t.jsonl");
        let first = payload(
            "PreInvocation",
            t,
            json!({"invocationNum": 0, "initialNumSteps": 1}),
        );
        assert!(wanted(&first));
        let events = map(&first);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, EventKind::AgentRunStarted);
        assert_eq!(events[0].project.as_deref(), Some("ag-test"));
        // Protobuf JSON may leave the zero out.
        assert!(wanted(&payload("PreInvocation", t, json!({}))));

        let later = payload(
            "PreInvocation",
            t,
            json!({"invocationNum": 2, "initialNumSteps": 10}),
        );
        assert!(!wanted(&later));
        assert!(map(&later).is_empty());
        // A subagent's task isn't yours.
        let sub = payload(
            "PreInvocation",
            t,
            json!({"invocationNum": 0, "lastUserInput": ""}),
        );
        assert!(!wanted(&sub));
        assert!(map(&sub).is_empty());
        for other in ["SessionStart", "PostInvocation", "PreToolUse"] {
            assert!(!wanted(&payload(other, t, json!({}))), "{other}");
        }
    }

    #[test]
    fn edits_are_counted_in_claudes_shapes() {
        let path = r"c:\Users\me\code\ag-test\calc.py";
        let edit = map(&tool(
            "edit_file",
            json!({"Path": path,
                   "Target": "def add(a, b):\n    return a + b",
                   "Replacement": "def add(a, b):\n    result = a + b\n    print(result)\n    return result"}),
            "",
        ));
        let m = &edit[0].meta;
        assert_eq!(edit[0].kind, EventKind::ToolUsed);
        assert_eq!(m.tool_name.as_deref(), Some("edit_file"));
        assert_eq!((m.lines_added, m.lines_removed), (Some(4), Some(2)));
        assert_eq!(m.language.as_deref(), Some("Python"));
        assert_eq!(m.entity_hash, Some(hasher().hash(path)));

        let write = map(&tool(
            "write_file",
            json!({"Path": r"c:\Users\me\code\ag-test\greet.py",
                   "Content": "def greet(name):\n    return \"Hello, \" + name\n"}),
            "",
        ));
        assert_eq!(
            (write[0].meta.lines_added, write[0].meta.lines_removed),
            (Some(2), None)
        );

        // The tools Antigravity's docs name.
        let multi = map(&tool(
            "multi_replace_file_content",
            json!({"TargetFile": path, "ReplacementChunks": [
                {"TargetContent": "a\nb", "ReplacementContent": "a\nb\nc"},
                {"TargetContent": "x", "ReplacementContent": "y"}]}),
            "",
        ));
        assert_eq!(
            (multi[0].meta.lines_added, multi[0].meta.lines_removed),
            (Some(4), Some(3))
        );
        let replace = map(&tool(
            "replace_file_content",
            json!({"TargetFile": path, "TargetContent": "a", "ReplacementContent": "a\nb"}),
            "",
        ));
        assert_eq!(
            (replace[0].meta.lines_added, replace[0].meta.lines_removed),
            (Some(2), Some(1))
        );
        let written = map(&tool(
            "write_to_file",
            json!({"TargetFile": path, "CodeContent": "a\nb\nc", "Overwrite": false}),
            "",
        ));
        assert_eq!(written[0].meta.lines_added, Some(3));

        // A read names its file but changes nothing; a command names no file.
        let read = map(&tool("read_file", json!({"Path": path}), ""));
        assert_eq!(read[0].meta.entity_hash, Some(hasher().hash(path)));
        assert_eq!(read[0].meta.lines_added, None);
        let run = translate(&tool(
            "run_command",
            json!({"CommandLine": "python calc.py", "WaitMsBeforeAsync": 5000}),
            "",
        ));
        assert_eq!(
            run.tool_input,
            Some(json!({"command": "python calc.py"})),
            "read for checks, and dropped"
        );
    }

    #[test]
    fn a_failed_tool_is_failed_and_counts_no_lines() {
        let e = map(&tool(
            "edit_file",
            json!({"Path": "/p/a.py", "Target": "x", "Replacement": "y\nz"}),
            "target content not found",
        ));
        assert_eq!(e[0].meta.tool_failed, Some(true));
        assert_eq!(e[0].meta.lines_added, None);
        assert_eq!(e[0].meta.interrupted, None);
    }

    #[test]
    fn a_stop_ends_the_run_and_a_cancel_is_an_interrupt() {
        let t = Path::new("t.jsonl");
        let stop = payload(
            "Stop",
            t,
            json!({"terminationReason": "NO_TOOL_CALL", "fullyIdle": true}),
        );
        let e = map(&stop);
        assert_eq!(e[0].kind, EventKind::AgentRunFinished);
        assert_eq!(e[0].meta.interrupts, None);
        let cancel = payload("Stop", t, json!({"terminationReason": "USER_CANCELED"}));
        assert_eq!(map(&cancel)[0].meta.interrupts, Some(1));
        // A subagent finishing ends no run of yours.
        let sub = payload(
            "Stop",
            t,
            json!({"terminationReason": "NO_TOOL_CALL", "lastUserInput": ""}),
        );
        assert!(map(&sub).is_empty());
    }

    fn line(v: Value) -> String {
        v.to_string() + "\n"
    }

    fn user(step: u64, text: &str, at: &str) -> String {
        let content = format!(
            "<USER_REQUEST>\n{text}\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nThe current local time is: {at}.\n</ADDITIONAL_METADATA>"
        );
        line(
            json!({"step_index": step, "source": "USER_EXPLICIT", "type": "USER_INPUT",
            "status": "DONE", "created_at": at, "content": content}),
        )
    }

    fn response(step: u64, input: u64, cache: u64, output: u64) -> String {
        line(
            json!({"step_index": step, "source": "MODEL", "type": "PLANNER_RESPONSE",
            "status": "DONE", "created_at": "2026-11-29T11:22:30Z",
            "model": "gemini-4-hydrogen-high", "input_tokens": input,
            "cache_read_tokens": cache, "output_tokens": output, "content": "secret reply"}),
        )
    }

    fn generic(step: u64) -> String {
        line(
            json!({"step_index": step, "source": "MODEL", "type": "GENERIC",
            "status": "DONE", "content": "tool output"}),
        )
    }

    fn append(path: &Path, text: &str) {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        f.write_all(text.as_bytes()).unwrap();
    }

    fn temp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "hindsight-ag-{name}-{}.jsonl",
            uuid::Uuid::now_v7()
        ))
    }

    fn kinds(events: &[Event]) -> Vec<EventKind> {
        events.iter().map(|e| e.kind).collect()
    }

    fn start(t: &Path, last: &str) -> Value {
        payload(
            "PreInvocation",
            t,
            json!({"invocationNum": 0, "lastUserInput": last}),
        )
    }

    fn stop(t: &Path, last: &str) -> Value {
        payload(
            "Stop",
            t,
            json!({"terminationReason": "NO_TOOL_CALL", "lastUserInput": last, "fullyIdle": true}),
        )
    }

    #[test]
    fn prompts_and_tokens_come_from_the_transcript_once() {
        let (db, h, now) = (Db::open_in_memory().unwrap(), hasher(), Utc::now());
        let t = temp("turns");
        // An earlier turn, from before Hindsight was watching.
        append(&t, &user(0, "old question", "2026-11-29T11:00:00Z"));
        append(&t, &response(1, 999, 0, 999));
        append(&t, &user(2, "Create greet.py", "2026-11-29T11:22:20Z"));

        let begun = read_turn(&db, &h, &start(&t, "Create greet.py"), now, false).unwrap();
        assert_eq!(kinds(&begun.events), [EventKind::PromptSubmitted]);
        let p = &begun.events[0];
        assert_eq!(
            p.ts,
            "2026-11-29T11:22:20Z".parse::<DateTime<Utc>>().unwrap()
        );
        assert_eq!(p.meta.text_len, Some("Create greet.py".len() as u32));
        assert_eq!(p.meta.content_hash, Some(h.hash("Create greet.py")));
        assert_eq!(p.source, Source::antigravity_agent());
        assert_eq!(p.project.as_deref(), Some("ag-test"));
        assert!(begun.usage.is_none());

        append(&t, &response(3, 10063, 0, 229));
        append(&t, &generic(4));
        append(&t, &response(5, 2388, 8014, 198));
        let end = read_turn(&db, &h, &stop(&t, "Create greet.py"), now, false).unwrap();
        assert!(end.events.is_empty());
        let u = end.usage.unwrap();
        assert_eq!((u.input, u.output, u.cache_read), (12451, 427, 8014));
        assert_eq!(u.model.as_deref(), Some("gemini-4-hydrogen-high"));

        // "say ok" twice: the second was sent while the agent was busy, so it isn't in the
        // transcript yet when the run starts; it is by `Stop`.
        append(&t, &user(6, "say ok", "2026-11-29T11:23:06Z"));
        let begun = read_turn(&db, &h, &start(&t, "say ok"), now, false).unwrap();
        assert_eq!(kinds(&begun.events), [EventKind::PromptSubmitted]);
        append(&t, &response(7, 2831, 16098, 19));
        read_turn(&db, &h, &stop(&t, "say ok"), now, false).unwrap();
        let begun = read_turn(&db, &h, &start(&t, "say ok"), now, false).unwrap();
        assert!(begun.events.is_empty());
        append(&t, &user(8, "say ok", "2026-11-29T11:23:13Z"));
        append(&t, &response(9, 2343, 16880, 10));
        let end = read_turn(&db, &h, &stop(&t, "say ok"), now, false).unwrap();
        assert_eq!(kinds(&end.events), [EventKind::PromptSubmitted]);
        assert_eq!(end.usage.unwrap().output, 10);

        // Nor is one T3 Code sent by itself.
        let note =
            r#"[T3 Code: scheduled task "s1" sent this prompt, not the user typing in this chat.]"#;
        let sent = format!("{note}\n\ntidy up");
        append(&t, &user(10, &sent, "2026-11-29T11:23:20Z"));
        let begun = read_turn(&db, &h, &start(&t, &sent), now, false).unwrap();
        assert!(begun.events.is_empty());
        let end = read_turn(&db, &h, &stop(&t, &sent), now, false).unwrap();
        assert!(end.events.is_empty() && end.usage.is_some());

        // Headless: the run is recorded, the prompt isn't yours.
        append(&t, &user(11, "count", "2026-11-29T11:23:31Z"));
        let begun = read_turn(&db, &h, &start(&t, "count"), now, true).unwrap();
        assert!(begun.events.is_empty());
        let _ = std::fs::remove_file(&t);
    }

    #[test]
    fn a_prompt_sent_mid_run_is_found_at_the_next_tool_call() {
        let (db, h, now) = (Db::open_in_memory().unwrap(), hasher(), Utc::now());
        let t = temp("midrun");
        // A subagent's tool call (or one from before Hindsight was watching) reads nothing.
        let tool = || {
            let mut v = payload("PostToolUse", &t, json!({}));
            v.as_object_mut().unwrap().remove("lastUserInput");
            v
        };
        append(&t, &user(0, "count slowly", "2026-11-29T11:23:31Z"));
        assert!(read_turn(&db, &h, &tool(), now, false)
            .unwrap()
            .events
            .is_empty());
        read_turn(&db, &h, &start(&t, "count slowly"), now, false).unwrap();
        append(&t, &response(1, 100, 10, 7));
        append(&t, &user(2, "and backwards", "2026-11-29T11:25:00Z"));
        let turn = read_turn(&db, &h, &tool(), now, false).unwrap();
        assert_eq!(kinds(&turn.events), [EventKind::PromptSubmitted]);
        assert_eq!(turn.events[0].ts.to_rfc3339(), "2026-11-29T11:25:00+00:00");
        assert!(turn.usage.is_none());
        // Once only, and the run still ends with all it used.
        assert!(read_turn(&db, &h, &tool(), now, false)
            .unwrap()
            .events
            .is_empty());
        append(&t, &response(3, 200, 20, 8));
        let end = read_turn(&db, &h, &stop(&t, "and backwards"), now, false).unwrap();
        assert!(end.events.is_empty());
        let usage = end.usage.unwrap();
        assert_eq!((usage.input, usage.cache_read, usage.output), (300, 30, 15));
        assert_eq!(usage.model.as_deref(), Some("gemini-4-hydrogen-high"));
        // Hooks that finish after the run did read nothing more.
        append(&t, &user(4, "again", "2026-11-29T11:26:00Z"));
        assert!(read_turn(&db, &h, &tool(), now, false)
            .unwrap()
            .events
            .is_empty());
        let _ = std::fs::remove_file(&t);
    }

    #[test]
    fn a_run_you_stopped_ends_when_the_next_one_starts() {
        let (db, h, now) = (Db::open_in_memory().unwrap(), hasher(), Utc::now());
        let t = temp("stopped");
        append(&t, &user(0, "count slowly", "2026-11-29T11:23:31Z"));
        read_turn(&db, &h, &start(&t, "count slowly"), now, false).unwrap();
        append(&t, &response(1, 2358, 17174, 1220));
        append(&t, &generic(2));
        // You press Stop: no hook runs. Then you send the next prompt.
        append(&t, &user(3, "never mind", "2026-11-29T11:25:00Z"));
        let begun = read_turn(&db, &h, &start(&t, "never mind"), now, false).unwrap();
        assert_eq!(
            kinds(&begun.events),
            [EventKind::AgentRunFinished, EventKind::PromptSubmitted]
        );
        let fin = &begun.events[0];
        assert_eq!(fin.meta.interrupts, Some(1));
        assert_eq!(fin.meta.output_tokens, Some(1220));
        append(&t, &response(4, 100, 0, 5));
        let end = read_turn(&db, &h, &stop(&t, "never mind"), now, false).unwrap();
        assert_eq!(end.usage.unwrap().output, 5);
        let _ = std::fs::remove_file(&t);
    }

    #[test]
    fn a_subagents_tokens_go_to_its_parents_next_finished_run() {
        let (db, h, now) = (Db::open_in_memory().unwrap(), hasher(), Utc::now());
        let parent = temp("parent");
        let child = temp("child");
        append(&parent, &user(0, "use a subagent", "2026-11-29T11:30:00Z"));
        read_turn(&db, &h, &start(&parent, "use a subagent"), now, false).unwrap();
        append(&parent, &response(1, 1000, 0, 100));
        // The parent stops before its subagent is done...
        let first = read_turn(&db, &h, &stop(&parent, "use a subagent"), now, false).unwrap();
        assert_eq!(first.usage.unwrap().output, 100);
        // ...which has a conversation and a transcript of its own, and no prompt.
        let mut sub_stop = stop(&child, "");
        sub_stop["conversationId"] = "86a11a41-1b35-4091-82c3-7d10a8576bfb".into();
        append(&child, &response(0, 500, 0, 50));
        append(&child, &response(1, 300, 0, 30));
        let sub = read_turn(&db, &h, &sub_stop, now, false).unwrap();
        assert!(sub.events.is_empty() && sub.usage.is_none());
        // When it reports back, the parent works again (nobody prompted it) and finishes.
        let woken = read_turn(&db, &h, &start(&parent, "use a subagent"), now, false).unwrap();
        assert!(woken.events.is_empty());
        append(&parent, &response(2, 200, 0, 20));
        let end = read_turn(&db, &h, &stop(&parent, "use a subagent"), now, false).unwrap();
        let u = end.usage.unwrap();
        assert_eq!((u.input, u.output), (1000, 100));
        let _ = std::fs::remove_file(&parent);
        let _ = std::fs::remove_file(&child);
    }

    #[test]
    fn the_replies_length_is_counted_not_their_thinking_or_tool_output() {
        let (db, h, now) = (Db::open_in_memory().unwrap(), hasher(), Utc::now());
        let t = temp("replies");
        append(&t, &user(0, "explain", "2026-11-29T11:22:20Z"));
        read_turn(&db, &h, &start(&t, "explain"), now, false).unwrap();
        append(
            &t,
            &line(
                json!({"step_index": 1, "source": "MODEL", "type": "PLANNER_RESPONSE",
                "thinking": "a long hidden thought", "tool_calls": [{"name": "read_file"}],
                "output_tokens": 50}),
            ),
        );
        append(&t, &generic(2));
        append(&t, &response(3, 10, 0, 5));
        let end = read_turn(&db, &h, &stop(&t, "explain"), now, false).unwrap();
        let reply = "secret reply".len() as u64;
        assert_eq!(end.usage.unwrap().reply_chars, Some(reply));
        // A run you stopped keeps its reply's length too.
        append(&t, &user(4, "again", "2026-11-29T11:25:00Z"));
        read_turn(&db, &h, &start(&t, "again"), now, false).unwrap();
        append(&t, &response(5, 10, 0, 5));
        append(&t, &user(6, "and again", "2026-11-29T11:26:00Z"));
        let next = read_turn(&db, &h, &start(&t, "and again"), now, false).unwrap();
        assert_eq!(next.events[0].kind, EventKind::AgentRunFinished);
        assert_eq!(next.events[0].meta.reply_len, Some(reply as u32));
        let _ = std::fs::remove_file(&t);
    }

    #[test]
    fn a_rewritten_transcript_counts_nothing_twice() {
        let mut state = State::default();
        let t = temp("rewritten");
        append(&t, &user(0, "hi", "2026-11-29T11:00:00Z"));
        append(&t, &response(1, 10, 0, 1));
        let now = Utc::now();
        assert_eq!(scan(&t, &mut state, now).unwrap().tokens.output, 1);
        // Shorter, as if compacted: only the new step counts.
        std::fs::write(&t, response(1, 10, 0, 1) + &response(2, 20, 0, 2)).unwrap();
        assert_eq!(scan(&t, &mut state, now).unwrap().tokens.output, 2);
        // A half-written last line waits for the next read.
        append(&t, "{\"step_index\":3,\"type\":\"PLANN");
        assert_eq!(scan(&t, &mut state, now).unwrap(), Scan::default());
        let _ = std::fs::remove_file(&t);
    }

    #[test]
    fn the_request_is_read_without_its_wrapping() {
        assert_eq!(
            request_text(
                "<USER_REQUEST>\nSay ok\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nx\n</ADDITIONAL_METADATA>"
            ),
            "Say ok"
        );
        assert_eq!(request_text("plain"), "plain");
    }
}
