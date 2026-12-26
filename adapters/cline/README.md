# Cline adapter

[`hindsight.js`](hindsight.js) is a plugin for [Cline](https://cline.bot)'s CLI and desktop app. It translates Cline's events into the payloads
[Claude Code's hooks](../claude-code/README.md) send, and hands each to
`hindsight-daemon emit --source cline`, one at a time and in order. It prints nothing and never throws, so it
can't disturb Cline.

`hindsight-daemon connect` writes it to `~/.cline/plugins/hindsight.js` with the daemon's full path in the `DAEMON` line, and
`disconnect` removes it. A file of that name that isn't ours is left alone.

## What gets recorded

| Cline | Recorded |
| --- | --- |
| `beforeRun`, `message-added` | A prompt (length and keyed hash) and the start of a run. Cline writes user messages of its own; yours are the ones in `<user_input>`, outside `yolo` mode. |
| `afterTool` | The tool, its duration and whether it failed; for `editor` also the language, lines and a hash of the path. |
| `afterRun` | The end of the run: tokens, model, reply length, and whether you stopped it. |

Shell commands, file reads and tool output are never sent to the daemon. See
[the docs](../../docs/content/tools/more-agents.mdx).

## Tests

```sh
node --test "adapters/test/*.test.mjs"   # from the repo root
```

Written against Cline 3.0.77.

The Cline extension inside VS Code doesn't load these plugins, so it isn't counted.
