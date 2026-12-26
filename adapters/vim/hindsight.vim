" Hindsight's plugin for Vim: counts your hand coding. `hindsight-daemon connect` writes it to
" `pack/hindsight/start/hindsight/plugin/` in your Vim folder, and `disconnect` removes it.
"
" It tells the Hindsight daemon about each change to an open file, over the Language Server
" Protocol, and the daemon keeps only counts. Needs Vim 9 (or 8.2.4758). Neovim has a plugin of
" its own.

if exists('g:loaded_hindsight') || has('nvim') || !has('job') || !has('channel')
      \ || !has('listener') && !exists('*listener_add') || !has('patch-8.2.4758')
  finish
endif
let g:loaded_hindsight = 1

" `hindsight-daemon connect` puts the daemon's full path here.
let s:daemon = 'hindsight-daemon'

" The text of each file as the daemon knows it, by buffer.
let s:lines = {}
" What `listener_add` gave for each.
let s:listeners = {}
let s:job = v:null
" When the daemon was last started. One that stopped is started again after a minute.
let s:tried = 0

function! s:Uri(buf) abort
  let l:path = substitute(fnamemodify(bufname(a:buf), ':p'), '\\', '/', 'g')
  if has('win32unix')
    " Git's Vim says `/c/…` for `C:/…`.
    let l:path = substitute(l:path, '^/\(\a\)/', '\u\1:/', '')
  endif
  " Byte by byte: a character outside ASCII is several.
  let l:bytes = map(range(strlen(l:path)), {_, i -> strpart(l:path, i, 1)})
  call map(l:bytes, {_, c -> c =~# '^[A-Za-z0-9/._~:-]$' ? c : printf('%%%02X', char2nr(c, 0))})
  return 'file://' . (l:path =~# '^/' ? '' : '/') . join(l:bytes, '')
endfunction

function! s:Running() abort
  return s:job isnot v:null && job_status(s:job) ==# 'run'
endfunction

function! s:Notify(method, params) abort
  if s:Running()
    call ch_sendexpr(s:job, {'method': a:method, 'params': a:params})
  endif
endfunction

" Start the daemon if it isn't running, and tell it about every file in `s:lines`.
function! s:Start() abort
  if s:Running() || localtime() - s:tried < 60 || !executable(s:daemon)
    return
  endif
  let s:tried = localtime()
  let s:job = job_start([s:daemon, 'lsp'], {
        \ 'in_mode': 'lsp', 'out_mode': 'lsp', 'err_io': 'null', 'noblock': 1, 'stoponexit': ''})
  if !s:Running()
    return
  endif
  call ch_sendexpr(s:job, {'method': 'initialize', 'params': {
        \ 'processId': getpid(),
        \ 'clientInfo': {'name': 'Vim'},
        \ 'rootUri': v:null,
        \ 'capabilities': {'general': {'positionEncodings': ['utf-8']}},
        \ }}, {'callback': {_, msg -> 0}})
  call s:Notify('initialized', {})
  for l:buf in keys(s:lines)
    call s:DidOpen(str2nr(l:buf))
  endfor
endfunction

function! s:DidOpen(buf) abort
  call s:Notify('textDocument/didOpen', {'textDocument': {
        \ 'uri': s:Uri(a:buf), 'languageId': getbufvar(a:buf, '&filetype'), 'version': 0,
        \ 'text': join(s:lines[a:buf], "\n") . "\n"}})
endfunction

function! s:Open(buf) abort
  if has_key(s:lines, a:buf) || !bufloaded(a:buf) || bufname(a:buf) ==# ''
        \ || getbufvar(a:buf, '&buftype') !=# '' || bufname(a:buf) =~# '://\|[/\\]\.git[/\\]'
    return
  endif
  call s:Start()
  if s:tried == 0
    return
  endif
  let s:lines[a:buf] = getbufline(a:buf, 1, '$')
  call s:DidOpen(a:buf)
  let s:listeners[a:buf] = listener_add(function('s:Changed'), a:buf)
endfunction

function! s:Close(buf) abort
  if has_key(s:lines, a:buf)
    call listener_remove(remove(s:listeners, a:buf))
    call remove(s:lines, a:buf)
    call s:Notify('textDocument/didClose', {'textDocument': {'uri': s:Uri(a:buf)}})
  endif
endfunction

" Read again from disk: the text the daemon knows is no longer what's there, and nobody typed
" the difference.
function! s:Reopen(buf) abort
  if has_key(s:lines, a:buf)
    call s:Close(a:buf)
    call s:Open(a:buf)
  endif
endfunction

" How many bytes two strings begin with alike, in whole characters.
function! s:Common(a, b) abort
  let l:n = 0
  for l:i in range(min([len(a:a), len(a:b)]))
    if a:a[l:i] !=# a:b[l:i]
      break
    endif
    let l:n += strlen(a:a[l:i])
  endfor
  return l:n
endfunction

" Lines `start` up to `end` became `end - start + added` lines: tell the daemon what changed
" in them, as narrowly as it can be said.
function! s:Changed(buf, start, end, added, changes) abort
  if !has_key(s:lines, a:buf)
    return
  endif
  let l:all = s:lines[a:buf]
  let l:first = a:start - 1
  let l:old = l:all[l:first : a:end - 2]
  let l:last = a:end - 1 + a:added
  let l:new = l:last >= a:start ? getbufline(a:buf, a:start, l:last) : []
  if a:end - 2 < l:first
    let l:old = []
  endif
  " In place: this runs on every key, and the file can be long.
  if len(l:old) == len(l:new)
    for l:i in range(len(l:new))
      let l:all[l:first + l:i] = l:new[l:i]
    endfor
  else
    if !empty(l:old)
      call remove(l:all, l:first, l:first + len(l:old) - 1)
    endif
    call extend(l:all, l:new, l:first)
  endif
  if !s:Running()
    " A daemon that starts now is sent the text as it is.
    call s:Start()
    return
  endif

  while !empty(l:old) && !empty(l:new) && l:old[0] ==# l:new[0]
    call remove(l:old, 0)
    call remove(l:new, 0)
    let l:first += 1
  endwhile
  while !empty(l:old) && !empty(l:new) && l:old[-1] ==# l:new[-1]
    call remove(l:old, -1)
    call remove(l:new, -1)
  endwhile
  if empty(l:old) && empty(l:new)
    return
  endif

  " Each line with its line break, so lines that came or went need no special case.
  let l:was = join(map(copy(l:old), 'v:val . "\n"'), '')
  let l:now = join(map(copy(l:new), 'v:val . "\n"'), '')
  let l:from = [l:first, 0]
  let l:to = [l:first + len(l:old), 0]
  if !empty(l:old) && !empty(l:new) && len(l:was) + len(l:now) < 20000
    let l:head = s:Common(split(l:old[0], '\zs'), split(l:new[0], '\zs'))
    let l:room = min([strlen(l:was), strlen(l:now)]) - l:head
    let l:tail = s:Common(reverse(split(l:old[-1], '\zs')), reverse(split(l:new[-1], '\zs')))
    " The two ends can't overlap: `aa` becoming `aaa` begins and ends alike. The final line
    " break is in both.
    let l:tail = max([min([l:tail, l:room - 1]), 0])
    let l:from = [l:first, l:head]
    let l:to = [l:first + len(l:old) - 1, strlen(l:old[-1]) - l:tail]
    let l:now = strpart(l:now, l:head, strlen(l:now) - 1 - l:tail - l:head)
  endif
  let s:version = get(s:, 'version', 0) + 1
  call s:Notify('textDocument/didChange', {
        \ 'textDocument': {'uri': s:Uri(a:buf), 'version': s:version},
        \ 'contentChanges': [{
        \   'range': {'start': {'line': l:from[0], 'character': l:from[1]},
        \             'end': {'line': l:to[0], 'character': l:to[1]}},
        \   'text': l:now}]})
endfunction

function! s:Stop() abort
  if s:Running()
    " Waits for the answer, so what you typed last is stored before Vim exits.
    call ch_evalexpr(s:job, {'method': 'shutdown'}, {'timeout': 1500})
    call s:Notify('exit', {})
  endif
endfunction

augroup hindsight
  autocmd!
  autocmd BufReadPost,BufNewFile,BufFilePost * call s:Open(str2nr(expand('<abuf>')))
  autocmd VimEnter * call map(getbufinfo({'bufloaded': 1}), {_, b -> s:Open(b.bufnr)})
  autocmd BufFilePre,BufUnload * call s:Close(str2nr(expand('<abuf>')))
  autocmd FileChangedShellPost * call s:Reopen(str2nr(expand('<abuf>')))
  autocmd BufWritePost * if has_key(s:lines, str2nr(expand('<abuf>')))
        \ | call s:Notify('textDocument/didSave', {'textDocument': {'uri': s:Uri(str2nr(expand('<abuf>')))}})
        \ | endif
  " Each keystroke on its own: several in one message would count as one.
  autocmd TextChanged,TextChangedI,TextChangedP * call listener_flush(bufnr())
  autocmd VimLeavePre * call s:Stop()
augroup END
