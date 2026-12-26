# Hindsight for Vim

[`hindsight.vim`](hindsight.vim) tells the Hindsight daemon about each change to an open file, and the daemon counts what you
typed. The daemon does that as a language server (`hindsight-daemon lsp`), the same one [Zed](../zed/README.md) runs, with
the same rules and privacy. It offers no completions or diagnostics.

`hindsight-daemon connect` writes it to `pack/hindsight/start/hindsight/plugin/` in your Vim folder, with the daemon's full path in it, and `disconnect` removes it.

Needs Vim 9, or 8.2.4758, with `+job` and `+channel`. Tested with Vim 9.2.

See [the docs](../../docs/content/tools/more-editors.mdx).
