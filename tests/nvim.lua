-- Run from the repository: nvim --headless -u NONE -l tests/nvim.lua path/to/munseo
vim.g.munseo_command = vim.fn.fnamemodify(arg[1], ':p')
vim.opt.runtimepath:prepend(vim.fn.getcwd())
vim.cmd('runtime plugin/munseo.lua')
vim.cmd('runtime! plugin/zipPlugin.vim')

local dir = vim.fn.tempname()
vim.fn.mkdir(dir)
local file, other = dir .. '/a.docx', dir .. '/b.hwpx'
assert(vim.uv.fs_copyfile('tests/fixtures/plain.docx', file))

local function lines()
  return vim.api.nvim_buf_get_lines(0, 0, -1, false)
end
local function reopen(path)
  vim.cmd('silent! bwipeout!')
  vim.cmd.edit(path)
  return lines()
end
local function same(got, want)
  assert(vim.deep_equal(got, want), vim.inspect(got))
end

same(reopen(file), { '제목', '본문 one', '끝' })
assert(not vim.bo.modified)
vim.cmd('normal! jA two')
vim.cmd('normal! o새 줄')
vim.cmd.write()
assert(not vim.bo.modified)
same(reopen(file), { '제목', '본문 one two', '새 줄', '끝' })

-- Another format, with an edit that is not saved in the original.
vim.cmd('normal! Gdd')
vim.cmd.write(other)
assert(vim.bo.modified)
same(reopen(other), { '제목', '본문 one two', '새 줄' })
same(reopen(file), { '제목', '본문 one two', '새 줄', '끝' })
local size = vim.uv.fs_stat(other).size
vim.cmd('silent! write ' .. other)
assert(vim.uv.fs_stat(other).size == size, 'replaced a file without !')

-- A change by another program is not overwritten.
assert(vim.uv.fs_copyfile('tests/fixtures/plain.docx', file))
vim.cmd('normal! ggdd')
vim.cmd('silent! write')
assert(vim.bo.modified)
same(reopen(file), { '제목', '본문 one', '끝' })

-- Headings and bold. A sign without a partner is text, and shows as such after saving.
vim.api.nvim_buf_set_lines(0, 0, -1, false, { '# 제목', '본문 **one**', '** 끝' })
vim.cmd.write()
same(lines(), { '# 제목', '본문 **one**', '\\*\\* 끝' })
assert(not vim.bo.modified)
vim.cmd('normal! G$ax')
vim.cmd.write()
same(reopen(file), { '# 제목', '본문 **one**', '\\*\\* 끝x' })

-- An old file opens, stays as it is, and is saved as HWPX. Editing goes on in the new file.
local old, new = dir .. '/c.hwp', dir .. '/d.hwpx'
assert(vim.uv.fs_copyfile('tests/fixtures/plain.hwp', old))
same(reopen(old), { '제목', '본문 one', '끝' })
vim.cmd('normal! ggA 1')
vim.cmd('silent! write')
assert(vim.bo.modified)
vim.cmd.write(new)
assert(vim.wait(5000, function()
  return vim.fn.expand('%:t') == 'd.hwpx'
end, 20), 'did not go on in the new file')
assert(not vim.bo.modified)
same(lines(), { '제목 1', '본문 one', '끝' })
vim.cmd('normal! GA!')
vim.cmd.write()
assert(not vim.bo.modified)
same(reopen(new), { '제목 1', '본문 one', '끝!' })
same(reopen(old), { '제목', '본문 one', '끝' })
vim.cmd('normal! Gdd')
vim.cmd.write(dir .. '/e.docx')
same(reopen(dir .. '/e.docx'), { '제목', '본문 one' })

-- Commands typed with the Korean layout, into a second Neovim that gets them as from a keyboard.
-- Keys from `feedkeys` skip some of what typed keys go through.
assert(vim.uv.fs_copyfile('tests/fixtures/plain.docx', file))
local child = vim.fn.jobstart({ vim.v.progpath, '--embed', '--headless', '-u', 'NONE' }, { rpc = true })
local function ask(...)
  return vim.rpcrequest(child, ...)
end
ask('nvim_set_var', 'munseo_command', vim.g.munseo_command)
ask('nvim_command', 'set runtimepath^=' .. vim.fn.getcwd())
ask('nvim_command', 'runtime plugin/munseo.lua')
ask('nvim_command', 'edit ' .. file)
local function typed(keys, want)
  ask('nvim_input', keys)
  local got
  vim.wait(5000, function()
    got = ask('nvim_buf_get_lines', 0, 0, -1, false)
    return vim.deep_equal(got, want) and ask('nvim_get_mode').mode == 'n'
  end, 20)
  same(got, want)
end
typed('ㅓㅐㅓ 줄<Esc>', { '제목', '본문 one', 'ㅓ 줄', '끝' })
-- Text and the letter after `f` stay Korean.
typed('0f줄ㅌ', { '제목', '본문 one', 'ㅓ ', '끝' })
typed('ㅇㅇ', { '제목', '본문 one', '끝' })
typed('ㅏㅇㅇ', { '제목', '끝' })
ask('nvim_input', ':ㅈ<CR>')
assert(vim.wait(5000, function()
  return not ask('nvim_get_option_value', 'modified', { buf = 0 })
end, 20), ask('nvim_exec2', 'messages', { output = true }).output)
ask('nvim_input', ':ㅂ<CR>')
assert(vim.fn.jobwait({ child }, 5000)[1] == 0, ':ㅂ did not quit')
same(reopen(file), { '제목', '끝' })
print('ok\n')
