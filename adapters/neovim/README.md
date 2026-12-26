# Hindsight for Neovim

[`hindsight.lua`](hindsight.lua) tells the Hindsight daemon about each change to an open file, and the daemon counts what you
typed. The daemon does that as a language server (`hindsight-daemon lsp`), the same one [Zed](../zed/README.md) runs, with
the same rules and privacy. It offers no completions or diagnostics.

`hindsight-daemon connect` writes it to `site/plugin/` in Neovim's data folder, with the daemon's full path in it, and `disconnect` removes it.

Needs Neovim 0.8 or newer. It doesn't use Neovim's own LSP client, which sends a pasted register, a macro or a completion one
character at a time, as if you'd typed it. The folder is `site/plugin` and not a package because lazy.nvim
takes `site/pack` off the runtime path. Tested with Neovim 0.13.0, with and without lazy.nvim.

See [the docs](../../docs/content/tools/more-editors.mdx).
