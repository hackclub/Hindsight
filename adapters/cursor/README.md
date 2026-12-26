# Cursor adapter

Typing in Cursor is recorded by the [VS Code extension](../vscode/README.md), which Cursor
runs. This adapter records Cursor's **agent** and its **Tab** completions, through
[Cursor hooks](https://cursor.com/docs/hooks). Each hook runs
`hindsight-daemon emit --source cursor-agent`, which reads the hook's JSON from stdin,
records a privacy-safe event in the local database, and prints the empty answer Cursor
expects.

## Install

The Hindsight installer does this for you (see [INSTALL.md](../../INSTALL.md)), and so does
`hindsight-daemon connect`: it merges [`hooks.json`](hooks.json) into Cursor's user hooks
file, `~/.cursor/hooks.json`, with the daemon's full path, next to any hooks you already
have. Cursor picks up the change by itself; there's nothing to trust or restart.

On Windows Cursor runs hooks through PowerShell, so the command is written as
`& 'C:\...\hindsight-daemon.exe' emit --source cursor-agent`.

By hand: install `hindsight-daemon`, put it on your `PATH`, and copy
[`hooks.json`](hooks.json) to `~/.cursor/hooks.json` (or merge its `"hooks"` into yours).
On Windows, write each command as above, with the daemon's full path.

Check that events arrive:

```sh
hindsight-daemon status
```

`events` should grow as you prompt Cursor's agent.

## What gets recorded

| Hook                 | Hindsight event(s)                    | Recorded                                               |
| -------------------- | ------------------------------------- | ------------------------------------------------------ |
| `beforeSubmitPrompt` | `PromptSubmitted` + `AgentRunStarted` | prompt **length** and a keyed **hash**                 |
| `postToolUse`        | `ToolUsed`                            | tool name and duration; for a file, its language and path **hash** |
| `postToolUseFailure` | `ToolUsed` that failed                | the same, and whether it was aborted; never the error  |
| `afterFileEdit`      | `ToolUsed` (`Write`)                  | lines +/-, language, path **hash**                     |
| `afterAgentResponse` | none                                  | the reply's **length**, for the turn's `stop`              |
| `stop`               | `AgentRunFinished`                    | the turn's tokens, model id and replies' length; whether you stopped it |
| `afterTabFileEdit`   | none                                  | keyed hashes of the lines, in the local AI-lines table |
| `sessionStart`       | none                                  | whether it's a background agent                        |

- An edit is counted from `afterFileEdit`, which has just the replaced and new text. The
  edit tool's `postToolUse` carries the whole new file, so it isn't recorded as well.
- Lines from an accepted Tab completion are remembered (on your computer only) as written
  by the AI, so "how much of the AI's code you kept" covers them, and the extension never
  counts them as typed.
- A background agent's prompts start runs but aren't your prompts.
- Commits made by the agent's commands (which get `CURSOR_AGENT=1`; terminals you open
  don't) are marked as the agent's.
- Cursor counts cached input inside its input tokens. Hindsight stores them apart, as cache
  reads, the way it stores Claude's.

Never read: the account email Cursor puts on every hook, or a failure's error message. A
shell command is read only to see whether it ran a test, build or lint, and of its output only
the exit code. The agent's replies are read only for their length (how long reading them takes
counts after a run).

The `cursor-agent` CLI (`agent`) runs the same hooks in its interactive mode, so it's
recorded the same way. In headless mode (`-p`) it runs no hooks at all (seen in
`cursor-agent` 2026.11.22), so nothing is recorded; those prompts aren't yours anyway.
Cloud agents don't run your user hooks, so they aren't recorded either.

Cursor's CLI also runs the Claude Code hooks in `~/.claude/settings.json`. Hindsight's
Claude Code hook sees `CURSOR_VERSION` (which Cursor sets only for the hooks it runs) and
records nothing, so nothing is counted twice.

## Uninstall

`hindsight-daemon disconnect` (the uninstaller runs it) removes only Hindsight's hooks from
`~/.cursor/hooks.json`, and the file itself if nothing else was in it.
