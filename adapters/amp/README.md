# Amp adapter

[`hindsight.js`](hindsight.js) is an [Amp](https://ampcode.com) plugin. It translates Amp's events into the payloads
[Claude Code's hooks](../claude-code/README.md) send, and hands each to
`hindsight-daemon emit --source amp`, one at a time and in order. It prints nothing and never throws, so it
can't disturb Amp.

`hindsight-daemon connect` writes it to `~/.config/amp/plugins/hindsight.js` with the daemon's full path in the `DAEMON`
line, and `disconnect` removes it. A file of that name that isn't ours is left alone.

## What gets recorded

| Amp | Recorded |
| --- | --- |
| `agent.start` | A prompt (length and keyed hash) and the start of a run. Only the start when a script (`amp -x`), a button (Ship, Push to Branch) or Amp itself (a background subagent ended) sent it. |
| `tool.result` | The tool, how long it took and whether it failed; for `edit_file`, `create_file` and `apply_patch` also the language, lines and a hash of the path. |
| `agent.end` | The end of the run: tokens, model, reply length, and whether you stopped it. |
| `amp threads export`, after a run that used subagents | Each model they used, as a finished run of its own with its tokens. `agent.end` leaves them out. |

Shell commands, file reads and tool output are never sent to the daemon. The export holds the whole thread, and only its
subagents' token counts and model ids are sent. Amp has no events for the tools that run on its
own servers. See [the docs](../../docs/content/tools/more-agents.mdx).

## Tests

```sh
node --test "adapters/test/*.test.mjs"   # from the repo root
```

Written against Amp 0.0.1798804847.
