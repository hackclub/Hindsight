# Hindsight for Sublime Text

[`hindsight.py`](hindsight.py) tells the Hindsight daemon about each change to an open file, and the daemon counts what you
typed. The daemon does that as a language server (`hindsight-daemon lsp`), the same one [Zed](../zed/README.md) runs, with
the same rules and privacy. It offers no completions or diagnostics.

`hindsight-daemon connect` writes it to `Packages/Hindsight/` in Sublime Text's data folder, with the daemon's full path in it, and `disconnect` removes it.

Needs Sublime Text 4. It keeps to Python 3.3 syntax, which is what Sublime Text runs a package on by default. Tested with
build 4215.

See [the docs](../../docs/content/tools/more-editors.mdx).
