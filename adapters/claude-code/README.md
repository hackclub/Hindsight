# Claude Code adapter

Hindsight learns about your Claude Code activity through
[Claude Code hooks](https://code.claude.com/docs/en/hooks). Each hook runs
`hindsight-daemon emit --source claude-code`, which reads the hook's JSON from stdin and
records a privacy-safe event in the local database.

## Install

The Hindsight installer does this for you (see [INSTALL.md](../../INSTALL.md)), and so does
`hindsight-daemon connect` with a daemon you built yourself: it merges these hooks into
`~/.claude/settings.json` with the daemon's full path. By hand:

1. Install `hindsight-daemon` and make sure it is on your `PATH`
   (`cargo install --path crates/hindsight-daemon` from the repo root).
2. Merge [`hooks.json`](hooks.json) into your Claude Code settings:
   - all projects: `~/.claude/settings.json`
   - one project (shared with the team): `.claude/settings.json`
   - one project (just you): `.claude/settings.local.json`

   If the file already has a `"hooks"` key, add the five events to it instead of replacing it.
3. Restart Claude Code (or run `/hooks` to confirm the hooks are loaded).
4. Check that events arrive:

   ```sh
   hindsight-daemon status
   ```

   `events` should grow as you prompt Claude.

## What gets recorded

| Hook               | Hindsight event(s)                      | Recorded                                        |
| ------------------ | --------------------------------------- | ----------------------------------------------- |
| `UserPromptSubmit` | `PromptSubmitted` + `AgentRunStarted`   | prompt **length** and a keyed **hash**          |
| `PostToolUse`      | `ToolUsed`                              | tool name, duration, language, lines +/-, path **hash** |
| `PostToolUseFailure` | `ToolUsed` that failed                | the same, but no lines; never the error         |
| `Stop`             | `AgentRunFinished`                      | tokens, model id and the replies' **length** from the transcript |
| (Esc: no hook)     | `AgentRunFinished` that you stopped     | when, read from the transcript at your next prompt or `Stop` |
| `SessionStart`     | none yet                                | reserved for session tracking                   |

**Never stored:** prompt text, file paths, file contents, command lines, tool output, or
assistant messages. Session ids are hashed with a per-device random key. The project name is
the directory name of your git root.

## How it counts

A prompt is a *human signal* that opens an attention window (35 seconds by default). Input
while your terminal or editor is the focused window keeps it open; switching to another app
or minimizing closes it at once. Agent time (`AgentRunStarted` .. `AgentRunFinished`,
extended by tool use) is credited only while a window is open, and with several sessions
running only the one you prompted last is credited. See `crates/hindsight-core/src/attention.rs` for the exact rules.

## Hook behaviour you can rely on

- `emit` prints **nothing** to stdout and **always exits 0**. Claude Code injects hook stdout
  into the model's context for `UserPromptSubmit` and `SessionStart`, and a non-zero exit would
  show up as a hook error, so neither can ever happen. Problems are appended to `emit.log` in
  the daemon's data directory instead.
- `emit` writes straight to the local SQLite database, so it works whether or not
  `hindsight-daemon run` is running.
- Each hook has a 5 second timeout; a typical call takes a few milliseconds.
- `Stop` does not fire when you interrupt Claude. At your next prompt (or the session's next
  `Stop`) the daemon finds the interrupt in the transcript and ends the run when you pressed
  Esc; one found more than 10 minutes later is left out. Runs that end some other way without
  `Stop` are closed at the next prompt, or 5 minutes after the last agent activity.
- Older installs have no `PostToolUseFailure` hook: run `hindsight-daemon connect` again to
  add it.

## Troubleshooting

- *No events:* run `hindsight-daemon status` and check `emit.log` in the data directory shown
  there. Make sure `hindsight-daemon` resolves in the shell Claude Code uses
  (on Windows that is usually Git Bash).
- *Test it by hand:*

  ```sh
  echo '{"hook_event_name":"Stop","session_id":"test","cwd":"."}' | hindsight-daemon emit --source claude-code
  hindsight-daemon status
  ```
