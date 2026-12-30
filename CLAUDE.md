# munseo

HWP/HWPX to DOCX and PDF converter in Rust, with text editing in Neovim. Read docs/ROADMAP.md
for scope and design decisions before starting a feature.

## Commands
- `cargo build`, `cargo test`, `cargo clippy --all-targets -- -D warnings`, `cargo fmt`
- `cargo run -- convert in.hwp out.docx --force`; also `in.docx out.hwpx`
- The first build compiles rhwp: a couple of minutes in debug, much longer with `--release`.
- PDF export is slow in debug builds. Use `--release` to judge PDF speed. For quicker builds while
  measuring, set `CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16`.

## Layout
- `src/main.rs` command line; `src/lib.rs` entry point `convert()`
- `src/docx.rs` rhwp model to WordprocessingML; `src/pdf.rs` rhwp pages to PDF
- `src/pdf/fonts.rs` finds the fonts a PDF needs, so that rhwp keeps them in memory
- `src/docx/pages.rs` headers, footers, page numbers and the Word sections they need
- `src/hwpx.rs` DOCX to rhwp model to HWPX; `src/hwpx/word.rs` styles, lists and theme of a Word file;
  `src/hwpx/table.rs` tables
- `src/edit.rs` text view of HWPX/DOCX and patching edits back; `src/edit/markdown.rs` its
  Markdown, `src/edit/looks.rs` styles; `plugin/`, `lua/`, `syntax/` Neovim plugin,
  tested by `tests/nvim.lua` (run on Linux in CI)
- `src/numbering.rs` HWP counters to Word lists (numbering.xml)
- `src/report.rs` loss report; `tests/convert.rs` in-memory documents

## Rules
- Anything dropped or simplified must call `report.lost("...")`. Never lose content silently.
- WordprocessingML child order matters: Word can reject files LibreOffice opens.
- `rhwp` is pinned exactly; its model changes between releases. Upgrade on purpose, then retest.
- Do not clone the rhwp git repo (about 12 GB). Read the crate source in `~/.cargo/registry/src`.
- Editing changes the original XML in place; it never rebuilds a file from a model.
- `usvg` must stay the version rhwp uses. Speed work must leave the PDF bytes unchanged.
- Never commit real documents without checking for personal data; .gitignore blocks them.

## Checking output
Convert, then `soffice --headless --convert-to pdf out.docx`, and compare the page images with
munseo's own PDF of the same input. If Korean shows as boxes on a Mac, LibreOffice is not finding
the system fonts: point FONTCONFIG_FILE at a config that lists /System/Library/Fonts. Also open results in real Word: this has not been done yet.

## Known gaps, in suggested order
1. Some DOCX files still run longer than the original (27 pages against 19 in one press release).
   Line pitch, row heights and column widths now come from the HWP file, so check fonts first:
   a substitute font with wider letters wraps more lines. LibreOffice also ignores `w:wordWrap`.
2. Multi-column text comes out as one column.
3. Master pages (바탕쪽), page borders and page backgrounds are dropped, with a warning.
