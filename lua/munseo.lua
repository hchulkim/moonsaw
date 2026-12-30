-- Shows HWPX and DOCX files as text, one line for each paragraph. `:w` changes only the edited
-- text in the file; the munseo program does that part.
local M = {}

-- What each buffer was read from: the file, and its text at that time.
local open = {}

local function run(args, input)
  local command = { vim.g.munseo_command or 'munseo' }
  vim.list_extend(command, args)
  local started, process = pcall(vim.system, command, { stdin = input })
  if not started then
    return nil, 'cannot run ' .. command[1] .. ': install it with `cargo install --path .`'
  end
  local result = process:wait()
  if result.code ~= 0 then
    return nil, vim.trim(result.stderr)
  end
  return result.stdout, vim.trim(result.stderr)
end

local function fail(message)
  vim.api.nvim_echo({ { 'munseo: ' .. message, 'ErrorMsg' } }, true, {})
end

local function extension(path)
  return vim.fn.fnamemodify(path, ':e'):lower()
end

-- The keys of the Korean two-set layout, and the Latin letters on them.
local jamo = 'ㅂㅈㄷㄱㅅㅛㅕㅑㅐㅔㅁㄴㅇㄹㅎㅗㅓㅏㅣㅋㅌㅊㅍㅠㅜㅡㅃㅉㄸㄲㅆㅒㅖ'
local latin = 'qwertyuiopasdfghjklzxcvbnmQWERTOP'

-- Lets commands work while the keyboard types Korean: `ㅓ` acts as `j`, and `:ㅈ` as `:w`.
-- Typed text, and the letter after `f` or `r`, stay Korean.
local function korean_keys(buf)
  if vim.g.munseo_korean_keys == false then
    return
  end
  local set = vim.o.langmap
  for i = 1, #latin do
    local key = vim.fn.strcharpart(jamo, i - 1, 1)
    -- What the user chose for a key stays.
    if not set:find(key, 1, true) then
      vim.opt.langmap:append(key .. latin:sub(i, i))
    end
  end
  for key, command in pairs({ ['ㅈ'] = 'w', ['ㅂ'] = 'q', ['ㅈㅂ'] = 'wq', ['ㅌ'] = 'x' }) do
    vim.keymap.set('ca', key, function()
      local whole = vim.fn.getcmdtype() == ':' and vim.fn.getcmdline() == key
      return whole and command or key
    end, { buffer = buf, expr = true })
  end
end

function M.read(buf, path)
  if not vim.uv.fs_stat(path) then
    vim.bo[buf].modifiable = false
    return fail(path .. ' does not exist, and new documents cannot be made yet')
  end
  local text, message = run({ 'text', path })
  if not text then
    vim.bo[buf].modifiable = false
    return fail(message)
  end
  vim.bo[buf].modifiable = true
  local lines = vim.split(text, '\n')
  table.remove(lines)
  -- Reading is not a change that `u` should undo.
  local levels = vim.bo[buf].undolevels
  vim.bo[buf].undolevels = -1
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, lines)
  vim.bo[buf].undolevels = levels
  vim.bo[buf].modified = false
  vim.bo[buf].swapfile = false
  vim.bo[buf].filetype = 'munseo'
  open[buf] = { path = path, text = text }
  korean_keys(buf)
end

-- Writes `new` into the document `path`, which still has to hold the text `old`.
local function patch(path, old, new)
  local before = vim.fn.tempname()
  vim.fn.writefile(vim.split(old, '\n'), before, 'b')
  local done, message = run({ 'patch', path, before }, new)
  vim.fn.delete(before)
  return done, message
end

function M.write(buf, path)
  local from = open[buf]
  if not from then
    return fail('this buffer was not opened from a document')
  end
  local new = table.concat(vim.api.nvim_buf_get_lines(buf, 0, -1, false), '\n') .. '\n'

  local old = extension(from.path) == 'hwp'
  if path == from.path and old then
    local name = vim.fn.fnamemodify(path, ':t:r')
    return fail(('old .hwp files cannot be changed. Save as HWPX with `:w %s.hwpx`'):format(name))
  end
  if path == from.path then
    local done, message = patch(path, from.text, new)
    if not done then
      return fail(message)
    end
    -- The program may write the Markdown in another way, so show what is in the file now.
    from.text = run({ 'text', path }) or new
    if from.text ~= new then
      local lines = vim.split(from.text, '\n')
      table.remove(lines)
      vim.api.nvim_buf_set_lines(buf, 0, -1, false, lines)
    end
    vim.bo[buf].modified = false
    vim.api.nvim_echo({ { ('"%s" saved'):format(vim.fn.fnamemodify(path, ':~:.')) } }, false, {})
    return
  end

  -- `:w other.docx`: change a copy, and convert it if the format is another one.
  if vim.uv.fs_stat(path) and vim.v.cmdbang == 0 then
    return fail(path .. ' exists (add ! to replace it)')
  end
  if old and extension(path) == 'hwp' then
    return fail('old .hwp files cannot be written, only .hwpx and .docx')
  end
  local format = old and 'hwpx' or extension(from.path)
  local copy = vim.fn.tempname() .. '.' .. format
  local done, message, warning
  if old then
    done, message = run({ 'convert', from.path, copy })
    warning = message
  else
    done, message = vim.uv.fs_copyfile(from.path, copy)
  end
  if done then
    done, message = patch(copy, from.text, new)
  end
  if done and extension(path) == format then
    done, message = vim.uv.fs_copyfile(copy, path)
  elseif done then
    done, message = run({ 'convert', copy, path, '--force' })
  end
  vim.fn.delete(copy)
  if not done then
    return fail(message)
  end
  vim.api.nvim_echo({ { ('"%s" written'):format(vim.fn.fnamemodify(path, ':~:.')) } }, false, {})
  for _, text in ipairs({ warning or '', message or '' }) do
    if text ~= '' then
      vim.api.nvim_echo({ { text, 'WarningMsg' } }, true, {})
    end
  end
  -- From an old file, go on in the new one: the next `:w` can save there. It opens after this
  -- write has ended, because a buffer must not change under it.
  if old and extension(path) == 'hwpx' then
    vim.bo[buf].modified = false
    vim.schedule(function()
      if vim.api.nvim_get_current_buf() ~= buf then
        return
      end
      local cursor = vim.api.nvim_win_get_cursor(0)
      vim.cmd.edit(vim.fn.fnameescape(path))
      if vim.api.nvim_get_current_buf() ~= buf then
        pcall(vim.api.nvim_win_set_cursor, 0, cursor)
        vim.api.nvim_buf_delete(buf, { force = true })
      end
    end)
  end
end

vim.api.nvim_create_autocmd('BufWipeout', {
  group = vim.api.nvim_create_augroup('munseo_buffers', {}),
  callback = function(event)
    open[event.buf] = nil
  end,
})

return M
