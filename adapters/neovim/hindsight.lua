-- Hindsight's plugin for Neovim: counts your hand coding. `hindsight-daemon connect` writes it
-- to `site/plugin/` in Neovim's data folder, and `disconnect` removes it.
--
-- Neovim's own LSP client does the work: the Hindsight daemon is the server, hears about each
-- change to an open file and keeps only counts. It offers no completions or diagnostics.

if vim.g.loaded_hindsight or not (vim.lsp and vim.lsp.start) then
  return
end
vim.g.loaded_hindsight = true

-- `hindsight-daemon connect` puts the daemon's full path here.
local daemon = "hindsight-daemon"

local function attach(buf)
  local name = vim.api.nvim_buf_get_name(buf)
  if
    name == ""
    or name:find("://", 1, true)
    or name:find("[/\\]%.git[/\\]")
    or not vim.api.nvim_buf_is_loaded(buf)
    or vim.bo[buf].buftype ~= ""
    or vim.fn.executable(daemon) ~= 1
  then
    return
  end
  vim.lsp.start({
    name = "hindsight",
    cmd = { daemon, "lsp" },
    -- Each keystroke on its own: several in one message would count as one.
    flags = { debounce_text_changes = 0 },
  }, { bufnr = buf })
end

local group = vim.api.nvim_create_augroup("hindsight", {})
vim.api.nvim_create_autocmd({ "BufReadPost", "BufNewFile", "BufFilePost" }, {
  group = group,
  callback = function(e)
    attach(e.buf)
  end,
})
-- Files named on the command line are open before this runs.
vim.api.nvim_create_autocmd("VimEnter", {
  group = group,
  callback = function()
    for _, buf in ipairs(vim.api.nvim_list_bufs()) do
      attach(buf)
    end
  end,
})
