# munseo (문서)

Open Korean HWP/HWPX documents and save them as DOCX or PDF. No Hancom Office needed.
Vim-style editing across formats is the goal; **only the converter exists so far.**

```sh
cargo install --path .
munseo convert 보고서.hwp 보고서.docx
munseo convert 보고서.hwpx 보고서.pdf
```

It prints a warning for everything the conversion dropped or simplified.
`--strict` writes nothing if anything would be lost. `--force` replaces an existing file.

## Status

| | Read | Write |
|---|---|---|
| HWP, HWPX | yes | planned |
| DOCX | planned | yes |
| PDF | planned, text only | yes, from HWP/HWPX |
| TeX, Markdown, DOC | planned | planned |

DOCX output covers text, fonts, paragraph layout, bullets, automatic numbering, tab stops,
nested and merged tables, footnotes and PNG/JPEG/GIF/BMP pictures. It does not yet cover headers, footers,
page numbers, equations, charts, drawings or live links.

See [docs/ROADMAP.md](docs/ROADMAP.md). HWP parsing and page layout come from
[rhwp](https://github.com/edwardkim/rhwp) (MIT).

## License

MIT
