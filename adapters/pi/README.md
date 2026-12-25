# Pi adapter

[`hindsight.js`](hindsight.js) is a [Pi](https://pi.dev) extension. It translates Pi's events into the payloads
[Claude Code's hooks](../claude-code/README.md) send, and hands each to
`hindsight-daemon emit --source pi`, one at a time and in order. It prints nothing and never throws, so it
can't disturb Pi.

`hindsight-daemon connect` writes it to `~/.pi/agent/extensions/hindsight.js` with the daemon's full path in the `DAEMON` line, and
`disconnect` removes it. A file of that name that isn't ours is left alone.

## What gets recorded

| Pi | Recorded |
| --- | --- |
| `input`, `before_agent_start` | A prompt (length and keyed hash) and the start of a run. Only the start when an extension or a script sent it. |
| `tool_execution_end` | The tool, its duration and whether it failed; for `edit` and `write` also the language, lines and a hash of the path. |
| `agent_settled` | The end of the run: tokens, model, reply length, and whether you stopped it. |

Shell commands, file reads and tool output are never sent to the daemon. See
[the docs](../../docs/content/tools/more-agents.mdx).

## Tests

```sh
node --test "adapters/test/*.test.mjs"   # from the repo root
```

Written against Pi 1.11.0.
