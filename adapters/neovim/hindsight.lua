-- Hindsight's plugin for Neovim: counts your hand coding. `hindsight-daemon connect` writes it
-- to `site/plugin/` in Neovim's data folder, and `disconnect` removes it.
--
-- It tells the Hindsight daemon about each change to an open file, over the Language Server
-- Protocol, and the daemon keeps only counts. Neovim's own LSP client can't be used for it: it
-- sends a pasted register, a macro or a completion one character at a time, which looks like
-- typing. Here everything one key did is one change.

if vim.g.loaded_hindsight or vim.fn.has("nvim-0.8") ~= 1 then
  return
end
vim.g.loaded_hindsight = true

-- `hindsight-daemon connect` puts the daemon's full path here.
local daemon = "hindsight-daemon"

-- Seconds before a daemon that stopped is started again.
local RETRY = 60

-- Open files, by buffer: `uri`, `lines` (the text as the daemon knows it) and `dirty`, the
-- lines that changed since: `first` up to `old` in `lines` are `first` up to `new` in the
-- buffer. `reload` says it was read from disk again.
local files = {}
-- Buffers with a listener, which stays when a file is renamed.
local attached = {}
local job, tried
local version = 0

local function write(method, params, id)
  local body = vim.json.encode({ jsonrpc = "2.0", id = id, method = method, params = params })
  pcall(vim.fn.chansend, job, "Content-Length: " .. #body .. "\r\n\r\n" .. body)
end

local function did_open(file)
  write("textDocument/didOpen", {
    textDocument = {
      uri = file.uri,
      languageId = "",
      version = 0,
      text = table.concat(file.lines, "\n") .. "\n",
    },
  })
end

-- Start the daemon if it isn't running, and tell it about every open file. True if it was
-- running already.
local function running()
  if job then
    return true
  end
  local now = os.time()
  if (tried and now - tried < RETRY) or vim.fn.executable(daemon) ~= 1 then
    return false
  end
  tried = now
  local ok, id = pcall(vim.fn.jobstart, { daemon, "lsp" }, {
    on_exit = function(gone)
      if gone == job then
        job = nil
      end
    end,
  })
  if not ok or id <= 0 then
    return false
  end
  job = id
  write("initialize", {
    processId = vim.fn.getpid(),
    clientInfo = { name = "Neovim" },
    capabilities = { general = { positionEncodings = { "utf-8" } } },
  }, 0)
  write("initialized", vim.empty_dict())
  for _, file in pairs(files) do
    did_open(file)
  end
  return false
end

local function notify(file, method, params)
  params = params or {}
  params.textDocument = { uri = file.uri, version = params.contentChanges and version or nil }
  if running() then
    write(method, params)
  end
end

-- A byte inside a UTF-8 character, not its first.
local function inside(s, i)
  local b = s:byte(i)
  return b ~= nil and b >= 0x80 and b < 0xC0
end

-- How many bytes two strings begin with alike, in whole characters.
local function same_start(a, b)
  local n, most = 0, math.min(#a, #b)
  while n < most and a:byte(n + 1) == b:byte(n + 1) do
    n = n + 1
  end
  while n > 0 and (inside(a, n + 1) or inside(b, n + 1)) do
    n = n - 1
  end
  return n
end

-- How many bytes two strings end with alike, in whole characters, `most` at most.
local function same_end(a, b, most)
  local n = 0
  while n < most and a:byte(#a - n) == b:byte(#b - n) do
    n = n + 1
  end
  while n > 0 and inside(a, #a - n + 1) do
    n = n - 1
  end
  return n
end

-- Lines `i` to `j`, each with its line break.
local function joined(lines, i, j)
  return j >= i and table.concat(lines, "\n", i, j) .. "\n" or ""
end

-- What turned `old` into `new`, the lines from `first` on, as narrowly as it can be said. Nil
-- if nothing did.
local function change(first, old, new)
  local i, j, k = 1, #old, #new
  while i <= j and i <= k and old[i] == new[i] do
    i = i + 1
  end
  while j >= i and k >= i and old[j] == new[k] do
    j, k = j - 1, k - 1
  end
  if i > j and i > k then
    return nil
  end
  local was, now = joined(old, i, j), joined(new, i, k)
  local from = { line = first + i - 1, character = 0 }
  local to = { line = first + j, character = 0 }
  if i <= j and i <= k then
    local head = same_start(old[i], new[i])
    -- The two ends can't overlap: `aa` becoming `aaa` begins and ends alike. The final line
    -- break is in both.
    local room = math.min(#was, #now) - head - 1
    local tail = same_end(old[j], new[k], math.min(room, #old[j], #new[k]))
    from.character = head
    to = { line = first + j - 1, character = #old[j] - tail }
    now = now:sub(head + 1, #now - 1 - tail)
  end
  return { range = { start = from, ["end"] = to }, text = now }
end

-- Put `new` where lines `first` up to `last` are.
local function splice(lines, first, last, new)
  local count, by = #lines, #new - (last - first)
  if by > 0 then
    for i = count, last + 1, -1 do
      lines[i + by] = lines[i]
    end
  elseif by < 0 then
    for i = last + 1, count do
      lines[i + by] = lines[i]
    end
    for i = count + by + 1, count do
      lines[i] = nil
    end
  end
  for i, line in ipairs(new) do
    lines[first + i] = line
  end
end

local function flush(buf)
  local file = files[buf]
  if not file or not (file.dirty or file.reload) then
    return
  end
  local dirty, reload = file.dirty, file.reload
  file.dirty, file.reload = nil, nil
  if reload then
    -- What's on disk now: nobody typed that.
    notify(file, "textDocument/didClose")
    file.lines = vim.api.nvim_buf_get_lines(buf, 0, -1, false)
    if running() then
      did_open(file)
    end
    return
  end
  local old = {}
  for i = dirty.first + 1, dirty.old do
    old[#old + 1] = file.lines[i]
  end
  local new = vim.api.nvim_buf_get_lines(buf, dirty.first, dirty.new, false)
  splice(file.lines, dirty.first, dirty.old, new)
  local c = change(dirty.first, old, new)
  if c then
    version = version + 1
    notify(file, "textDocument/didChange", { contentChanges = { c } })
  end
end

-- Once Neovim has done all that this key asked for.
local function flush_soon(buf)
  local file = files[buf]
  if not file.waiting then
    file.waiting = true
    vim.schedule(function()
      file.waiting = nil
      if files[buf] == file and vim.api.nvim_buf_is_loaded(buf) then
        flush(buf)
      end
    end)
  end
end

local function close(buf)
  local file = files[buf]
  if file then
    files[buf] = nil
    notify(file, "textDocument/didClose")
  end
end

local listener = {
  on_lines = function(_, buf, _, first, last, now)
    local file = files[buf]
    if not file then
      return
    end
    local d = file.dirty
    if not d then
      file.dirty = { first = first, old = last, new = now }
    else
      if last > d.new then
        d.old, d.new = d.old + last - d.new, last
      end
      d.first = math.min(d.first, first)
      d.new = d.new + now - last
    end
    flush_soon(buf)
  end,
  on_reload = function(_, buf)
    if files[buf] then
      files[buf].reload = true
      flush_soon(buf)
    end
  end,
  on_detach = function(_, buf)
    attached[buf] = nil
    close(buf)
  end,
}

local function open(buf)
  local name = vim.api.nvim_buf_get_name(buf)
  if
    files[buf]
    or name == ""
    or name:find("://", 1, true)
    or name:find("[/\\]%.git[/\\]")
    or not vim.api.nvim_buf_is_loaded(buf)
    or vim.bo[buf].buftype ~= ""
    or not (job or vim.fn.executable(daemon) == 1)
  then
    return
  end
  if not attached[buf] then
    attached[buf] = vim.api.nvim_buf_attach(buf, false, listener)
    if not attached[buf] then
      return
    end
  end
  local file = { uri = vim.uri_from_fname(name), lines = vim.api.nvim_buf_get_lines(buf, 0, -1, false) }
  local was_running = running()
  files[buf] = file
  if was_running or job then
    did_open(file)
  end
end

local group = vim.api.nvim_create_augroup("hindsight", {})
local function on(events, callback)
  vim.api.nvim_create_autocmd(events, {
    group = group,
    callback = function(e)
      callback(e.buf)
    end,
  })
end

on({ "BufReadPost", "BufNewFile", "BufFilePost" }, open)
-- A new name is a new file.
on("BufFilePre", function(buf)
  flush(buf)
  close(buf)
end)
on("BufWritePost", function(buf)
  flush(buf)
  if files[buf] then
    notify(files[buf], "textDocument/didSave")
  else
    open(buf)
  end
end)
-- Files named on the command line are open before this runs.
on("VimEnter", function()
  for _, buf in ipairs(vim.api.nvim_list_bufs()) do
    open(buf)
  end
end)
on("VimLeavePre", function()
  for buf in pairs(files) do
    if vim.api.nvim_buf_is_loaded(buf) then
      flush(buf)
    end
  end
  if job then
    write("shutdown", nil, 1)
    write("exit")
    -- So what you typed last is stored before Neovim exits.
    vim.fn.jobwait({ job }, 1500)
  end
end)
