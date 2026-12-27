# Hindsight for VS Code

Counts your hand coding and diff reviews in [Hindsight](../../README.md). It talks only to
the Hindsight daemon on your own computer.

## What it sends

Four kinds of report, to `POST http://127.0.0.1:5292/v1/editor`:

- **edit**: you typed in a file. Edits are batched per file and sent every 15 seconds while
  you type, on save, and when VS Code loses focus. Each report says how many **keystrokes**
  changed the file (and how many of those only deleted: Backspace, Delete, deleting a word)
  and how many characters changed some other way (pastes, completions,
  formatting, undo, or the agent rewriting the file you have open). A file where you typed
  nothing isn't reported at all. The daemon judges an edit like a prompt: fewer than 20
  keystrokes only count for a minute either side.
- **review**: a diff (Source Control, or one the agent opened) was on screen for 15
  seconds with VS Code focused, and you scrolled or clicked in it. Each diff counts once;
  if the agent changes the file, the new diff counts again.
- **read**: a file (not a diff) was on screen for 15 seconds with VS Code focused, and you
  scrolled or clicked in it. Many agents show their changes outside a diff (Cursor's inline
  Keep/Undo, Antigravity's review, or simply the edited file), so reading a file an agent
  edited counts as reviewing it. The daemon checks: only if an agent edited that file since
  you last reviewed it does it record a review. Otherwise it records nothing. Each version
  of a file is reported once.
- **lines**: the lines you typed, so a commit can tell your lines from the agent's ("Code by
  you" on the dashboard). The extension follows every line of a file you type in, as lines
  above it come and go, and keeps count of how many of its characters you typed and how many
  got there some other way. A line where at least half are keystrokes, and that is at least
  12 characters long, is sent along with the edits (and when you close the file), and again
  only if it changes.

Every report also names the editor (`vscode.env.appName`: Visual Studio Code, Cursor,
Antigravity IDE, Windsurf...), so the dashboard shows your time under its name instead of "Editor". The
daemon keeps it only if it's one of the editors it knows.

It also says when the tab you're in is a preview of your site (Live Preview, or a local page in
VS Code's built-in browser), to `POST /v1/preview`: that it's open, the window's folder and the editor. Not which
page. That time is Testing.

Nothing else: no cursor moves, no opening files, no scrolling elsewhere (the daemon's
presence check already sees you're at the computer). Only the file you're looking at
counts, and only while VS Code is focused, so the agent editing other open files isn't
mistaken for you. A held-down key counts 3 times, not 30 times a second.

## Privacy

- **Only the lines you typed, and only to the daemon on this computer.** The daemon keeps a
  keyed hash of each one, never the text, and uses it only to count which lines of your
  commits are yours. Only that count is uploaded. Everything else is counts.
- **The file path goes to the daemon, which never stores it.** It works out the project
  (the git repo's folder name, a worktree's being its main repo's, or the workspace
  folder's) and the language from it, and stores only a keyed hash of the path.
- **Until you trust the folder you opened, reports leave out the file**, and reading one isn't
  reported: the daemon runs git where the file is.
- **A file you read goes to the daemon only to check it against the agent's edits.** The
  daemon remembers, for a day, a keyed hash of each file an agent edited, and forgets it
  once you've reviewed it. A file no agent touched leaves no trace.
- To tell diffs apart, the extension hashes both sides locally. That hash is never sent.

## Install

The Hindsight installer installs the extension into VS Code, Cursor and Antigravity IDE for you (see
[INSTALL.md](../../INSTALL.md)). By hand:

```sh
cd adapters/vscode
npm install
npm run compile
npx @vscode/vsce package      # makes hindsight-0.1.0.vsix
code --install-extension hindsight-0.1.0.vsix
```

For development, open `adapters/vscode` in VS Code and press F5.

The daemon must have run once (`hindsight-daemon run`) so its `local-token` exists. The
extension finds it where the daemon keeps it:

| OS      | Data directory                                         |
| ------- | ------------------------------------------------------ |
| Windows | `%LOCALAPPDATA%\hackclub\hindsight\data`               |
| macOS   | `~/Library/Application Support/org.hackclub.hindsight` |
| Linux   | `$XDG_DATA_HOME/hindsight` (`~/.local/share/hindsight`) |

`HINDSIGHT_DATA_DIR` and `HINDSIGHT_PORT` are respected, as are the `hindsight.dataDir` and
`hindsight.port` settings. Those two only count in your user settings, so a folder you open
can't change them. With VS Code Remote (SSH, WSL, containers), the extension runs on your
side, next to the daemon.

## Status bar

The eye in the status bar shows your effort today (Hands-on + Watching + Testing) on the project you're
in: the git repo of the file you have open, else the workspace folder. Point at it for the
effort ring, drawn like the dashboard's in your theme's colours. Click it to refresh. A
closed eye means it can't reach the daemon; edits made meanwhile are kept and sent for up to
9 minutes. So are edits the daemon failed to store, though it gives up on those after 20 tries.

**Hindsight: Show Log** says what the extension is connected to. Turn the eye off with
`hindsight.statusBar`, or the whole extension with `hindsight.enabled`.

The ring uses [Geist](https://github.com/vercel/geist-font), like the dashboard, under the
SIL Open Font License (`media/GEIST-LICENSE.txt`).

## Tests

```sh
npm test
```
