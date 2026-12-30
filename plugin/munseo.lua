-- Opens .hwpx, .docx and .hwp files as text. The work is in lua/munseo.lua.
if vim.g.loaded_munseo then
  return
end
vim.g.loaded_munseo = true

-- Neovim's zip plugin would show a .docx file as a list of files.
if vim.g.zipPlugin_ext == nil then
  vim.g.zipPlugin_ext = '*.apk,*.celzip,*.crtx,*.ear,*.epub,*.jar,*.odp,*.ods,*.odt,*.pptx,*.war,*.whl,*.xlsx,*.xpi,*.zip'
end

local group = vim.api.nvim_create_augroup('munseo', {})
local pattern = { '*.hwpx', '*.docx', '*.hwp' }
vim.api.nvim_create_autocmd('BufReadCmd', {
  group = group,
  pattern = pattern,
  callback = function(event)
    require('munseo').read(event.buf, event.match)
  end,
})
vim.api.nvim_create_autocmd('BufWriteCmd', {
  group = group,
  pattern = pattern,
  callback = function(event)
    require('munseo').write(event.buf, event.match)
  end,
})
