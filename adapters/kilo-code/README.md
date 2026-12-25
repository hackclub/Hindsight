# Kilo Code adapter

[`hindsight.js`](hindsight.js) is a plugin for [Kilo Code](https://kilo.ai). It translates Kilo Code's events into the payloads
[Claude Code's hooks](../claude-code/README.md) send, and hands each to
`hindsight-daemon emit --source kilo-code`, one at a time and in order. It prints nothing and never throws, so it
can't disturb Kilo Code.

`hindsight-daemon connect` writes it to `~/.config/kilo/plugin/hindsight.js` with the daemon's full path in the `DAEMON` line, and
`disconnect` removes it. A file of that name that isn't ours is left alone.

## What gets recorded

| Kilo Code | Recorded |
| --- | --- |
| `chat.message` | A prompt (length and keyed hash) and the start of a run. Only the start for a subagent or text Kilo adds itself. |
| `message.part.updated` | A finished tool call: the tool, its duration and whether it failed; for the tools that write files also the language, lines and a hash of the path. |
| `session.idle` | The end of the run: tokens, model, reply length, and whether you stopped it. |
| `shell.env` | Nothing. It sets `KILO_SESSION_ID` in the agent's shell, so its commits aren't taken for yours. |

Shell commands, file reads and tool output are never sent to the daemon. See
[the docs](../../docs/content/tools/more-agents.mdx).

## Tests

```sh
node --test "adapters/test/*.test.mjs"   # from the repo root
```

Written against Kilo Code 7.11.3.

Kilo Code is a fork of OpenCode 1, whose plugins are nothing like OpenCode 2's, so it doesn't share
[that adapter](../opencode/README.md).
