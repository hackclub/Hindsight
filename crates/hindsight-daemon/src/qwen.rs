//! Qwen Code, through the hooks in its `settings.json` (installed by `connect`).
//!
//! Qwen Code's hooks have Claude Code's names and fields, so [`translate`] has little to do.
//! What's different:
//!
//! * **Its own helpers.** After a run, Qwen Code starts agents of its own (one that writes
//!   memories) and runs hooks for their tool calls, with no `agent_id` to tell them apart.
//!   Their `prompt_id` does: a prompt of yours is `<session>########<n>`.
//! * **Tokens and the model** are in the session's chat file (`transcript_path`, JSONL): one
//!   `assistant` line per model request. [`run_usage`] adds up a run's.
//! * **Stopping it** runs no hook, unless a tool was running. The next prompt finds the run
//!   still open, and ends it where the chat file says it ended. A message you send while it
//!   works has the running prompt's `prompt_id`, and ends nothing.
//! * **`Stop` can come again** for the same prompt, when another hook sends the agent back to
//!   work. Each one counts what came after the last.
//! * **Headless runs.** `qwen "..."` and `qwen -p "..."` run the same hooks and nothing in the
//!   payload says so; the command line does (see `gemini::session_is_headless`).
//!
//! **Privacy:** as `gemini`: prompts, paths and contents are read for a length, a line count
//! or a keyed hash, and only counts, times and the model id are read from the chat file.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use anyhow::Result;
use chrono::{DateTime, Utc};
use hindsight_core::pricing::Tokens;
use hindsight_core::privacy::Hasher;
use serde_json::Value;

use crate::db::Db;
use crate::gemini;
use crate::hook::{HookInput, ReportedUsage, StoppedRun};

/// The hook events that are recorded, which are the ones the hooks file asks for.
const WANTED: [&str; 5] = [
    "UserPromptSubmit",
    "PostToolUse",
    "PostToolUseFailure",
    "Stop",
    "StopFailure",
];

/// What separates the session from the prompt's number in the `prompt_id` of your prompts.
const PROMPT_MARK: &str = "########";

/// Most bytes of a chat file read in one go; a longer one is read from its end.
const MAX_CHAT_READ: u64 = 64 * 1024 * 1024;
/// Enough to hold the end of a chat, where its last reply is.
const MAX_LAST_MESSAGE: u64 = 1024 * 1024;
/// How long [`await_reply`] waits.
const REPLY_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(500);

fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

/// Whether this hook is about one of Qwen Code's own helpers, not your run or a subagent of it.
fn is_helper(v: &Value) -> bool {
    text(v, "agent_id").is_none()
        && text(v, "prompt_id").is_some_and(|id| !id.contains(PROMPT_MARK))
}

/// Whether this hook payload is one we record.
pub fn wanted(v: &Value) -> bool {
    text(v, "hook_event_name").is_some_and(|e| WANTED.contains(&e)) && !is_helper(v)
}

/// A Qwen Code hook payload as the common [`HookInput`]. Only the fields `map_hook` reads are
/// taken.
pub fn translate(v: &Value) -> HookInput {
    let owned = |key: &str| text(v, key).map(str::to_string);
    let tool = text(v, "tool_name").unwrap_or_default();
    let event = match text(v, "hook_event_name") {
        // The model request failed: the run is over, and no `Stop` follows.
        Some("StopFailure") => "Stop",
        other => other.unwrap_or_default(),
    };
    HookInput {
        hook_event_name: Some(event.to_string()),
        session_id: owned("session_id"),
        cwd: owned("cwd"),
        prompt: (event == "UserPromptSubmit")
            .then(|| owned("prompt"))
            .flatten(),
        tool_name: owned("tool_name"),
        // For the other tools a path could be anything, so their inputs are dropped.
        tool_input: matches!(tool, "read_file" | "write_file" | "edit")
            .then(|| v.get("tool_input").cloned())
            .flatten(),
        duration_ms: v.get("duration_ms").and_then(Value::as_u64),
        is_interrupt: v.get("is_interrupt").and_then(Value::as_bool),
        agent_id: owned("agent_id"),
        last_message_chars: text(v, "last_assistant_message").map(|t| t.chars().count() as u64),
        // The chat file is read by `annotate`, not by the Claude Code code in `emit`.
        ..HookInput::default()
    }
}

/// What a run used and showed, from the chat file.
#[derive(Debug, Default, PartialEq)]
pub struct RunUsage {
    pub tokens: Tokens,
    pub model: Option<String>,
    /// Characters of text the agent wrote in its replies.
    pub reply_chars: u64,
    /// When the last thing in it happened.
    pub last: Option<DateTime<Utc>>,
}

impl RunUsage {
    fn reported(self) -> ReportedUsage {
        ReportedUsage {
            model: self.model,
            reply_chars: Some(self.reply_chars),
            input: self.tokens.input,
            output: self.tokens.output,
            cache_read: self.tokens.cache_read,
            cache_write: self.tokens.cache_write,
        }
    }
}

/// The key of a session's running run; the value is when it began.
fn open_key(session: &str) -> String {
    format!("qwen_run:{session}")
}

/// The key of a session's last prompt; the value is its hashed `prompt_id`.
fn prompt_key(session: &str) -> String {
    format!("qwen_prompt:{session}")
}

/// The key of how far into a session's chat its last `Stop` counted.
fn counted_key(session: &str) -> String {
    format!("qwen_counted:{session}")
}

/// What `emit` can't get from the payload alone, put on `input`: whether a prompt was typed,
/// and a finished run's tokens. Returns the run before this prompt if you stopped it.
pub fn annotate(
    db: &Db,
    hasher: &Hasher,
    v: &Value,
    input: &mut HookInput,
    now: DateTime<Utc>,
) -> Result<Option<StoppedRun>> {
    let Some(session) = input.session_id.as_deref().map(|s| hasher.hash(s)) else {
        return Ok(None);
    };
    let at = gemini::payload_time(v).unwrap_or(now);
    let chat = text(v, "transcript_path").map(Path::new);
    match input.hook_event_name.as_deref() {
        // A subagent's prompt is the agent's own; `map_hook` sees its `agent_id`.
        Some("UserPromptSubmit") if input.agent_id.is_none() => {
            // `source` says another session sent the prompt.
            input.headless = text(v, "source").is_some()
                || gemini::session_is_headless(
                    db,
                    &format!("qwen_headless:{session}"),
                    "qwen",
                    args_are_headless,
                )?;
            let prompt = text(v, "prompt_id").map(|id| hasher.hash(id));
            if prompt.is_some() && prompt == db.kv_get(&prompt_key(&session))? {
                // You sent it while the agent works: the run goes on.
                return Ok(None);
            }
            if let Some(prompt) = &prompt {
                db.kv_set(&prompt_key(&session), prompt)?;
            }
            db.kv_delete(&counted_key(&session))?;
            let open = db.kv_get_ms(&open_key(&session))?;
            db.kv_set_ms(&open_key(&session), at)?;
            let Some(since) = open else {
                return Ok(None);
            };
            let usage = chat
                .and_then(|p| run_usage(p, Some(since), Some(at)).ok())
                .unwrap_or_default();
            Ok(Some(StoppedRun {
                at: Some(usage.last.unwrap_or(since)),
                usage: usage.reported(),
            }))
        }
        Some("Stop") if input.agent_id.is_none() => {
            let since = match db.kv_get_ms(&open_key(&session))? {
                Some(began) => Some(began),
                None => db.kv_get_ms(&counted_key(&session))?,
            };
            db.kv_delete(&open_key(&session))?;
            let usage = chat.and_then(|p| {
                await_reply(p, text(v, "last_assistant_message"));
                run_usage(p, since, None).ok()
            });
            if let Some(last) = usage.as_ref().and_then(|u| u.last) {
                let next = last + chrono::Duration::milliseconds(1);
                db.kv_set_ms(&counted_key(&session), next)?;
            }
            input.agent_usage = Some(match usage {
                Some(u) => {
                    let mut u = u.reported();
                    u.reply_chars = u
                        .reply_chars
                        .filter(|c| *c > 0)
                        .or(input.last_message_chars);
                    u
                }
                None => ReportedUsage {
                    reply_chars: input.last_message_chars,
                    ..ReportedUsage::default()
                },
            });
            Ok(None)
        }
        _ => Ok(None),
    }
}

// ---- headless -----------------------------------------------------------------------------

/// Options of `qwen` that take no value, so what follows one can be a prompt.
const SWITCHES: [&str; 13] = [
    "-y",
    "--yolo",
    "-d",
    "--debug",
    "-c",
    "--continue",
    "--bare",
    "--safe-mode",
    "--insecure",
    "--fork-session",
    "--screen-reader",
    "--chat-recording",
    "--openai-logging",
];

/// Options that take every value up to the next option.
const LISTS: [&str; 11] = [
    "-e",
    "--extensions",
    "--allowed-tools",
    "--allowed-mcp-server-names",
    "--disable-mcp-server",
    "--include-directories",
    "--add-dir",
    "--core-tools",
    "--exclude-tools",
    "--disabled-slash-commands",
    "--fallback-model",
];

/// Whether a `qwen` command line runs one prompt and exits: a prompt given with `-p` or on
/// its own. `-i` runs one and stays, and `--acp` is an editor driving Qwen Code for you to
/// type into. An option this doesn't know is taken to have a value, so a doubtful command
/// line counts as attended.
fn args_are_headless(args: &[String]) -> bool {
    enum Takes {
        Nothing,
        One,
        All,
    }
    let mut takes = Takes::Nothing;
    let mut headless = false;
    for arg in args {
        if !arg.starts_with('-') {
            match takes {
                Takes::Nothing => headless = true,
                Takes::One => takes = Takes::Nothing,
                Takes::All => {}
            }
            continue;
        }
        let name = arg.split_once('=').map_or(arg.as_str(), |(n, _)| n);
        match name {
            "--" => break,
            "-i" | "--prompt-interactive" | "--acp" | "--experimental-acp" => return false,
            "-p" | "--prompt" => headless = true,
            _ => {}
        }
        takes = if arg.contains('=') || SWITCHES.contains(&name) {
            Takes::Nothing
        } else if LISTS.contains(&name) {
            Takes::All
        } else {
            Takes::One
        };
    }
    headless
}

// ---- the chat file ------------------------------------------------------------------------

/// The tokens one model request used. The prompt's count includes what came from the cache,
/// which [`Tokens::input`] leaves out. Providers disagree on whether the reply's count
/// includes reasoning; the total settles it, when there is one.
fn usage(v: &Value) -> Tokens {
    let n = |key: &str| v.get(key).and_then(Value::as_u64).unwrap_or(0);
    let (prompt, cached) = (n("promptTokenCount"), n("cachedContentTokenCount"));
    Tokens {
        input: prompt.saturating_sub(cached),
        output: match n("totalTokenCount").checked_sub(prompt) {
            Some(rest) if rest > 0 => rest,
            _ => n("candidatesTokenCount") + n("thoughtsTokenCount"),
        },
        cache_read: cached,
        cache_write: 0,
    }
}

/// Add up the model requests in a chat between `since` and `until`. Without `since` (the run
/// began before Hindsight saw this session), those after your last prompt.
fn parse_run(bytes: &[u8], since: Option<DateTime<Utc>>, until: Option<DateTime<Utc>>) -> RunUsage {
    let mut run = RunUsage::default();
    for line in bytes.split(|b| *b == b'\n') {
        let Ok(v) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        let at = gemini::payload_time(&v);
        if since.is_some_and(|s| at.is_none_or(|t| t < s))
            || until.is_some_and(|u| at.is_some_and(|t| t >= u))
        {
            continue;
        }
        match text(&v, "type") {
            Some("user") => {
                if since.is_none() && text(&v, "provenance") == Some("real_user") {
                    run = RunUsage::default();
                }
            }
            Some("assistant") => {
                if let Some(u) = v.get("usageMetadata") {
                    run.tokens.add(&usage(u));
                }
                if let Some(m) = text(&v, "model") {
                    run.model = Some(m.to_string());
                }
                run.reply_chars += v
                    .pointer("/message/parts")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter(|p| p.get("thought").and_then(Value::as_bool) != Some(true))
                    .filter_map(|p| text(p, "text"))
                    .map(|t| t.chars().count() as u64)
                    .sum::<u64>();
            }
            Some("tool_result") => {}
            _ => continue,
        }
        run.last = at.or(run.last);
    }
    run
}

fn run_usage(
    path: &Path,
    since: Option<DateTime<Utc>>,
    until: Option<DateTime<Utc>>,
) -> std::io::Result<RunUsage> {
    Ok(parse_run(&read_end(path, MAX_CHAT_READ)?, since, until))
}

/// Qwen Code sends `Stop` while its last message is still on its way to the chat file, so
/// wait for it: tens of milliseconds as a rule, and never long.
fn await_reply(path: &Path, reply: Option<&str>) {
    let Some(reply) = reply else { return };
    let deadline = std::time::Instant::now() + REPLY_TIMEOUT;
    while !read_end(path, MAX_LAST_MESSAGE).is_ok_and(|b| ends_with_reply(&b, reply))
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Whether the last thing the agent said in a chat is `reply`.
fn ends_with_reply(bytes: &[u8], reply: &str) -> bool {
    bytes
        .split(|b| *b == b'\n')
        .rev()
        .filter_map(|line| serde_json::from_slice::<Value>(line).ok())
        .find(|v| text(v, "type") == Some("assistant"))
        .is_some_and(|v| {
            let said: String = v
                .pointer("/message/parts")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|p| p.get("thought").and_then(Value::as_bool) != Some(true))
                .filter_map(|p| text(p, "text"))
                .collect();
            said.trim() == reply.trim()
        })
}

/// The last `max` bytes of a JSONL file, starting at the beginning of a line.
pub(crate) fn read_end(path: &Path, max: u64) -> std::io::Result<Vec<u8>> {
    let mut file = std::fs::File::open(path)?;
    let start = file.metadata()?.len().saturating_sub(max);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.take(max).read_to_end(&mut bytes)?;
    if start > 0 {
        let first = bytes.iter().position(|b| *b == b'\n').map_or(0, |i| i + 1);
        bytes.drain(..first);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hindsight_core::{EventKind, Source};
    use serde_json::json;

    const SESSION: &str = "a80606c1-secret";

    fn hasher() -> Hasher {
        Hasher::new([9; 32])
    }

    /// As Qwen Code 0.31.1 sends them.
    fn payload(event: &str, at: &str, extra: Value) -> Value {
        let mut v = json!({
            "session_id": SESSION,
            "transcript_path": "",
            "cwd": "/home/me/proj",
            "hook_event_name": event,
            "timestamp": at,
            "permission_mode": "default",
            "prompt_id": format!("{SESSION}########0"),
        });
        for (k, val) in extra.as_object().unwrap() {
            v[k] = val.clone();
        }
        v
    }

    fn time(s: &str) -> DateTime<Utc> {
        s.parse().unwrap()
    }

    fn reply(at: &str, text: &str) -> String {
        json!({"type": "assistant", "timestamp": at, "model": "qwen3-coder",
            "message": {"role": "model", "parts": [{"text": "hidden", "thought": true}, {"text": text}]},
            "usageMetadata": {"promptTokenCount": 1000, "candidatesTokenCount": 50,
                "thoughtsTokenCount": 20, "totalTokenCount": 1050, "cachedContentTokenCount": 200}})
        .to_string()
            + "\n"
    }

    fn prompt(at: &str) -> String {
        json!({"type": "user", "provenance": "real_user", "timestamp": at,
            "message": {"role": "user", "parts": [{"text": "do it"}]}})
        .to_string()
            + "\n"
    }

    #[test]
    fn a_chat_is_checked_for_the_last_reply() {
        let chat = reply("2026-12-25T16:29:51Z", "Working on it")
            + &reply("2026-12-25T16:29:52Z", "Done.\n");
        assert!(ends_with_reply(chat.as_bytes(), "Done."));
        assert!(!ends_with_reply(chat.as_bytes(), "Working on it"));
        // Half of a line that is still being written.
        let half = format!("{chat}{{\"type\": \"assis");
        assert!(ends_with_reply(half.as_bytes(), "Done."));
        assert!(!ends_with_reply(b"", "Done."));
    }

    #[test]
    fn its_own_helpers_are_left_out_and_subagents_are_not() {
        let at = "2026-12-25T16:29:50.153Z";
        assert!(wanted(&payload("Stop", at, json!({}))));
        assert!(!wanted(&payload("PreToolUse", at, json!({}))));
        let helper = format!("{SESSION}#managed-auto-memory-extractor-ca991df9#0");
        let tool = json!({"tool_name": "write_file", "prompt_id": helper});
        assert!(!wanted(&payload("PostToolUse", at, tool)));
        let sub = json!({"tool_name": "edit", "prompt_id": format!("{SESSION}#general#0"), "agent_id": "g1"});
        assert!(wanted(&payload("PostToolUse", at, sub)));
    }

    #[test]
    fn an_edit_counts_lines_and_a_shell_command_is_dropped() {
        let at = "2026-12-25T16:29:50.153Z";
        let edit = payload(
            "PostToolUse",
            at,
            json!({"tool_name": "edit", "duration_ms": 32, "tool_input": {
                "file_path": "/home/me/proj/a.js", "old_string": "one", "new_string": "two\nthree"}}),
        );
        let ev = crate::hook::map_hook(
            &translate(&edit),
            Source::qwen_code(),
            Utc::now(),
            &hasher(),
        );
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].kind, EventKind::ToolUsed);
        assert_eq!(
            (ev[0].meta.lines_added, ev[0].meta.lines_removed),
            (Some(2), Some(1))
        );
        assert_eq!(ev[0].meta.duration_ms, Some(32));
        let shell = payload(
            "PostToolUseFailure",
            at,
            json!({"tool_name": "run_shell_command", "is_interrupt": true,
                "tool_input": {"command": "cat secret"}}),
        );
        let input = translate(&shell);
        assert!(input.tool_input.is_none());
        assert_eq!(input.is_interrupt, Some(true));
    }

    #[test]
    fn a_run_is_counted_between_its_prompt_and_the_next() {
        let chat = [
            prompt("2026-12-25T10:00:00.100Z"),
            reply("2026-12-25T10:00:01Z", "one"),
            reply("2026-12-25T10:00:02Z", "four"),
            prompt("2026-12-25T10:05:00.100Z"),
            reply("2026-12-25T10:05:01Z", "later"),
        ]
        .concat();
        let run = parse_run(
            chat.as_bytes(),
            Some(time("2026-12-25T10:00:00Z")),
            Some(time("2026-12-25T10:05:00Z")),
        );
        assert_eq!(
            run.tokens,
            Tokens {
                input: 1600,
                output: 100,
                cache_read: 400,
                cache_write: 0
            }
        );
        assert_eq!(run.reply_chars, 7);
        assert_eq!(run.model.as_deref(), Some("qwen3-coder"));
        assert_eq!(run.last, Some(time("2026-12-25T10:00:02Z")));
        // Without a start: what came after the last prompt.
        assert_eq!(parse_run(chat.as_bytes(), None, None).reply_chars, 5);
    }

    #[test]
    fn a_run_you_stopped_ends_at_the_next_prompt() {
        let dir = std::env::temp_dir().join(format!("hindsight-qwen-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).unwrap();
        let chat = dir.join("chat.jsonl");
        std::fs::write(
            &chat,
            prompt("2026-12-25T10:00:00.100Z") + &reply("2026-12-25T10:00:09Z", "partly"),
        )
        .unwrap();
        let db = Db::open(&dir.join("t.db")).unwrap();
        let h = hasher();
        let key = format!("qwen_headless:{}", h.hash(SESSION));
        db.kv_set(&key, "0").unwrap();
        let send = |event: &str, prompt: u8, at: &str| {
            let v = payload(
                event,
                at,
                json!({"transcript_path": chat, "prompt": "go",
                    "prompt_id": format!("{SESSION}########{prompt}")}),
            );
            let mut input = translate(&v);
            let stopped = annotate(&db, &h, &v, &mut input, Utc::now()).unwrap();
            (input, stopped)
        };
        let (first, none) = send("UserPromptSubmit", 0, "2026-12-25T10:00:00Z");
        assert!(!first.headless && none.is_none());
        // Sent while it works: same prompt id, and the run goes on.
        assert!(send("UserPromptSubmit", 0, "2026-12-25T10:00:05Z")
            .1
            .is_none());
        let (_, stopped) = send("UserPromptSubmit", 1, "2026-12-25T10:05:00Z");
        let stopped = stopped.unwrap();
        assert_eq!(stopped.at, Some(time("2026-12-25T10:00:09Z")));
        assert_eq!(stopped.usage.input, 800);
        // A run that ends on its own leaves nothing for the next prompt.
        let (end, _) = send("Stop", 1, "2026-12-25T10:06:00Z");
        assert!(end.agent_usage.is_some());
        assert!(send("UserPromptSubmit", 2, "2026-12-25T10:07:00Z")
            .1
            .is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_second_stop_counts_only_what_came_after_the_first() {
        let dir = std::env::temp_dir().join(format!("hindsight-qwen-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).unwrap();
        let chat = dir.join("chat.jsonl");
        let db = Db::open(&dir.join("t.db")).unwrap();
        let h = hasher();
        db.kv_set(&format!("qwen_headless:{}", h.hash(SESSION)), "0")
            .unwrap();
        let send = |event: &str, at: &str| {
            let v = payload(event, at, json!({"transcript_path": chat, "prompt": "go"}));
            let mut input = translate(&v);
            annotate(&db, &h, &v, &mut input, Utc::now()).unwrap();
            input.agent_usage.map(|u| (u.input, u.reply_chars))
        };
        let mut log = prompt("2026-12-25T10:00:00.100Z") + &reply("2026-12-25T10:00:09Z", "done");
        std::fs::write(&chat, &log).unwrap();
        send("UserPromptSubmit", "2026-12-25T10:00:00Z");
        assert_eq!(send("Stop", "2026-12-25T10:00:09Z"), Some((800, Some(4))));
        // Another hook sent it back to work.
        log += &reply("2026-12-25T10:00:20Z", "tested");
        std::fs::write(&chat, &log).unwrap();
        assert_eq!(send("Stop", "2026-12-25T10:00:20Z"), Some((800, Some(6))));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_a_one_shot_command_line_is_headless() {
        let headless = |line: &str| {
            args_are_headless(
                &line
                    .split_whitespace()
                    .map(str::to_string)
                    .collect::<Vec<_>>(),
            )
        };
        for yes in ["-p fix", "--prompt=fix", "fix", "--yolo fix", "-m max fix"] {
            assert!(headless(yes), "{yes}");
        }
        for no in [
            "",
            "--yolo",
            "-m max",
            "-i fix",
            "--acp",
            "--allowed-tools edit write",
            "--resume abc",
            "--some-new-option value",
        ] {
            assert!(!headless(no), "{no}");
        }
    }
}
