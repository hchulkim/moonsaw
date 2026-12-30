# munseo (문서)

Open Korean HWP/HWPX documents and save them as DOCX or PDF, and turn Word documents into HWPX. No Hancom Office needed.
Vim-style editing across formats is the goal. A first version edits text in Neovim.

```sh
cargo install --path .
munseo convert 보고서.hwp 보고서.docx
munseo convert 보고서.hwpx 보고서.pdf
munseo convert report.docx report.hwpx
```

It prints a warning for everything the conversion dropped or simplified.
`--strict` writes nothing if anything would be lost. `--force` replaces an existing file.

## Editing in Neovim

With the `munseo` program installed, add this repository to your plugin manager, for example
`{ "hchulkim/moonsaw" }` in lazy.nvim, with `lazy = false`. Then open a file: `nvim report.hwpx`

- Each paragraph is one line. `:w` changes only the text you edited; everything else in the file
  stays byte for byte as it was. New lines take the formatting of the line above.
- `:w other.docx` or `:w other.hwpx` saves a copy, converted if needed.
- `# ` starts a heading, as in Markdown: `##` is the second level, and so on. `**bold**` is bold.
  Adding or removing these signs changes the formatting. `\*` and `\#` are the signs themselves.
- Marks such as `⟦picture 1⟧` stand for objects. They have to stay in their line and order.
  `↵` is a line break inside a paragraph.
- The cells of a table follow it: `⟦1:B2⟧` is column B, row 2 of table 1. Lines below a cell's
  first line belong to that cell too. `⟦end 1⟧` ends the table. Rows and columns cannot be added.
- Commands work with the Korean two-set keyboard layout on: `ㅓ` acts as `j`, `ㅇㅇ` as `dd`, `:ㅈ`
  as `:w`. Two limits come from the input method: keys that join into a syllable, such as `dj` (`어`),
  and most capital letters do not work. This sets Neovim's `langmap`; `vim.g.munseo_korean_keys =
  false` turns it off.
- Old `.hwp` files open too. `:w name.hwpx` saves the document as HWPX, and editing goes on in that
  file. The old file never changes.

Without Neovim, `munseo text file.hwpx` prints the lines and `munseo patch file.hwpx < new.txt`
puts them back.

## Status

| | Read | Write |
|---|---|---|
| HWP | yes | planned |
| HWPX | yes | yes, from DOCX and HWP |
| DOCX | yes, to HWPX | yes |
| PDF | planned, text only | yes, from HWP/HWPX |
| TeX, Markdown, DOC | planned | planned |

DOCX output covers text, fonts, paragraph layout, bullets, automatic numbering, tab stops,
nested and merged tables, footnotes, headers, footers, page numbers and PNG/JPEG/GIF/BMP pictures. It does not yet cover
equations, charts, drawings or live links.

HWPX output covers text, fonts, styles as plain formatting, paragraph layout, lists, tab stops,
tables, page size and margins. Pictures, headers, footers, footnotes, equations and links are
dropped with a warning for now, and the text of a text box moves below its paragraph.

See [docs/ROADMAP.md](docs/ROADMAP.md). HWP parsing and page layout come from
[rhwp](https://github.com/edwardkim/rhwp) (MIT).

## License

MIT
