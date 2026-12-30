# Roadmap

**Promise:** open anything, edit with Vim keys, save as anything, and never lose content silently.

## v0.1 Converter: HWP/HWPX to DOCX and PDF, DOCX to HWPX
- [x] Text, character and paragraph styles, tables, footnotes, pictures, loss report
- [x] Bullets and automatic numbering
- [x] Headers, footers and page numbers
- [x] DOCX to HWPX: text, styles, lists, tables, page size
- [ ] DOCX to HWPX: pictures, headers, footers, page numbers, footnotes, floating tables
- [ ] Links, equations
- [ ] Text boxes and simple drawings in place
- [ ] PCX and WMF/EMF pictures
- [ ] A test set of public forms, comparing rendered pages with the original

## v0.2 Neovim editing for HWPX and DOCX
- [x] Show a document as a text buffer; `:w` writes back to the original file
- [x] Paragraph text
- [x] Text in table cells
- [ ] Add and delete table rows; move lines with objects
- [x] `:w other.docx` converts
- [x] Markdown signs for headings and bold in the view
- [ ] Italic and lists in the view
- [ ] Keep heading levels when converting between HWP and Word
- [ ] Old HWP files: open, and save as HWPX
- [ ] Normal mode works with a Korean keyboard layout active (`ㅓ` acts as `j`)

The Markdown is a view, the same for HWP and Word files: each edit is patched back into the
original file, which keeps everything Markdown cannot express. Tables stay one line for each cell,
because Markdown tables have no merged cells.

## v0.3 TeX and Markdown, through Pandoc

## v0.4 PDF text import, and old DOC files through LibreOffice

## Design decisions
- **Editing patches the original file.** Rebuilding a file from a shared model loses whatever the
  model does not know. A shared model is used for conversion only.
- **Neovim supplies the Vim behaviour.** We do not write our own Vim.
- **PDF is never edited in place.** Its text is imported as a new document.
- **Old binary HWP:** prefer saving edits as HWPX.

## Related projects
hwp-vi (vi-style HWP), docx.vim and tuidoc (Vim-style DOCX), Foxy Word (Vim keys for Markdown,
Word and LaTeX), hwpx2f (HWP conversion), pypandoc-hwpx (to HWPX).
