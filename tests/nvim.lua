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

-- Commands typed with the Korean layout. Text and the letter after `f` stay Korean.
local function keys(typed)
  vim.api.nvim_feedkeys(vim.keycode(typed), 'xt', false)
end
assert(vim.uv.fs_copyfile('tests/fixtures/plain.docx', file))
same(reopen(file), { '제목', '본문 one', '끝' })
keys('ggㅓㅐㅓ 줄<Esc>')
same(lines(), { '제목', '본문 one', 'ㅓ 줄', '끝' })
-- Not in one go: after `f줄`, Neovim takes a waiting key without looking at the layout.
keys('0f줄')
same(vim.fn.charcol('.'), 3)
keys('ㅌ')
same(lines(), { '제목', '본문 one', 'ㅓ ', '끝' })
keys('ㅇㅇ:ㅈ<CR>')
assert(not vim.bo.modified)
same(reopen(file), { '제목', '본문 one', '끝' })
print('ok\n')
