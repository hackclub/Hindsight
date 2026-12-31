# Antigravity adapter

Typing in Antigravity IDE is recorded by the [VS Code extension](../vscode/README.md), which
Antigravity IDE runs. This adapter records Antigravity's **agent**, through
[Antigravity hooks](https://antigravity.google/docs/hooks). The Antigravity app, the IDE and
the `agy` CLI run the same agent and read the same global hooks file, so one install covers
all three. Time with the Antigravity app's window focused counts like time in the Claude app.

Each hook runs `hindsight-daemon emit --source antigravity-agent`. It reads the hook's JSON
from stdin, records a privacy-safe event in the local database, and prints the empty answer
(`{}`) Antigravity waits for.

## Install

The Hindsight installer does this for you (see [INSTALL.md](../../INSTALL.md)), and so does
`hindsight-daemon connect`. It adds the `hindsight` entry of [`hooks.json`](hooks.json) to
Antigravity's global hooks file, `~/.gemini/config/hooks.json`, with the daemon's full path.
Hooks you already have stay as they are. Antigravity picks the change up by itself, and
there's nothing to approve.

T3 Code runs Antigravity from a folder of its own, which doesn't get your hooks. `connect` adds
the entry there too, in `~/.t3/userdata/providers/antigravity/<id>/config/hooks.json`. T3 Code
then no longer uses Antigravity to write its own short texts, such as thread titles.

On Windows Antigravity runs hooks through `cmd /s /c "..."`, so the command is written as
`"C:\...\hindsight-daemon.exe" emit --source antigravity-agent`.

By hand: install `hindsight-daemon`, put it on your `PATH`, and copy [`hooks.json`](hooks.json)
to `~/.gemini/config/hooks.json` (or add its `"hindsight"` entry to yours). On Windows, write
each command as above, with the daemon's full path.

Check that events arrive:

```sh
hindsight-daemon status
```

`events` should grow as you prompt Antigravity's agent.

## What gets recorded

| Hook                                | Hindsight event(s)                 | Recorded                                                    |
| ----------------------------------- | ---------------------------------- | ----------------------------------------------------------- |
| `PreInvocation` (a turn's first)    | `AgentRunStarted`, `PromptSubmitted` | prompt **length** and a keyed **hash**, from the transcript |
| `PostToolUse`                       | `ToolUsed`                         | tool name; for a file, its language and path **hash**; lines +/- for an edit; whether it failed |
| `Stop`                              | `AgentRunFinished`                 | the run's tokens and model id, from the transcript; whether you cancelled it |

Antigravity has no prompt hook, and stopping the agent runs no hook at all. So:

- **Prompts** come from the conversation's transcript (`transcriptPath`), where each prompt
  you send is a step with its time. A prompt you send while the agent is still busy joins
  the running turn, so it's picked up at that turn's `Stop`.
- **A run you stopped** is recorded as stopped (`interrupts: 1`, with the tokens it used)
  when the next run in that conversation starts.
- **Tokens** are each model response's, from the same transcript. Antigravity already counts
  cached input apart from the rest.
- **Subagents** have a conversation of their own and no prompt. They start no runs of their
  own. Their tool calls are recorded, and their tokens go to the next run their parent
  finishes in the same project. The parent often finishes before its subagent does, then
  runs again when the subagent reports back, and that run isn't counted as a prompt of yours.
- Commits made by the agent's commands (they get `ANTIGRAVITY_CONVERSATION_ID`; terminals you
  open in the IDE don't) are marked as the agent's.

From the transcript Hindsight reads only each step's type, time, token counts and model id,
your prompts' text only to measure and hash, and the agent's replies only to measure (how
long reading them takes counts after a run). It never reads the agent's thinking or a
failed tool's error (only whether there was one). A shell command is read only to see whether
it ran a test, build or lint, and of its output only the first line, for the exit code.

`agy -p` (headless) runs the hooks too. Nothing in the payload or in the environment
Antigravity gives its hooks tells a headless run from an interactive one (seen in `agy`
1.5.20), so its prompts are recorded as prompts.

## Uninstall

`hindsight-daemon disconnect` (the uninstaller runs it) removes only the `hindsight` entry from
`~/.gemini/config/hooks.json`, and the file itself if nothing else was in it.
