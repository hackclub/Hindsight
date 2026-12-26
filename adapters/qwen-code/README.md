# Qwen Code adapter

Hindsight learns about [Qwen Code](https://github.com/QwenLM/qwen-code) through its hooks.
`hindsight-daemon connect` merges [`hooks.json`](hooks.json) into `~/.qwen/settings.json` (or `$QWEN_HOME`), with
the daemon's full path and next to any hooks you have. Ours are named `hindsight`, and `disconnect` removes only
those.

| Hook | Recorded |
| --- | --- |
| `UserPromptSubmit` | A prompt (length and keyed hash) and the start of a run. Only the start for `qwen -p`. |
| `PostToolUse`, `PostToolUseFailure` | The tool, its duration and whether it failed; for edits also the language, lines and a hash of the path. |
| `Stop`, `StopFailure` | The end of the run: tokens, model and reply length, read from the session's chat file. |

Stopping Qwen Code runs no hook. The next prompt ends the run, at the time the chat file gives. The daemon's side is
`crates/hindsight-daemon/src/qwen.rs`. Written against Qwen Code 0.31.1.

Kimi Code works the same way, with `[[hooks]]` in `~/.kimi-code/config.toml`; `connect` writes those itself
(`kimi.rs` and `connect/plugins.rs`), so it has no folder here.
