# munseo

HWP/HWPX to DOCX and PDF converter in Rust; Neovim editing comes later. Read docs/ROADMAP.md
for scope and design decisions before starting a feature.

## Commands
- `cargo build`, `cargo test`, `cargo clippy --all-targets -- -D warnings`, `cargo fmt`
- `cargo run -- convert in.hwp out.docx --force`
- The first build compiles rhwp: a couple of minutes in debug, much longer with `--release`.
- PDF export is slow in debug builds. Use `--release` to judge PDF speed.

## Layout
- `src/main.rs` command line; `src/lib.rs` entry point `convert()`
- `src/docx.rs` rhwp model to WordprocessingML; `src/pdf.rs` rhwp pages to PDF
- `src/docx/pages.rs` headers, footers, page numbers and the Word sections they need
- `src/numbering.rs` HWP counters to Word lists (numbering.xml)
- `src/report.rs` loss report; `tests/convert.rs` in-memory documents

## Rules
- Anything dropped or simplified must call `report.lost("...")`. Never lose content silently.
- WordprocessingML child order matters: Word can reject files LibreOffice opens.
- `rhwp` is pinned exactly; its model changes between releases. Upgrade on purpose, then retest.
- Do not clone the rhwp git repo (about 12 GB). Read the crate source in `~/.cargo/registry/src`.
- Never commit real documents without checking for personal data; .gitignore blocks them.

## Checking output
Convert, then `soffice --headless --convert-to pdf out.docx`, and compare the page images with
munseo's own PDF of the same input. If Korean shows as boxes on a Mac, LibreOffice is not finding
the system fonts: point FONTCONFIG_FILE at a config that lists /System/Library/Fonts. Also open results in real Word: this has not been done yet.

## Known gaps, in suggested order
1. The DOCX of dense documents runs longer than the original (13 pages against 9 in one press
   release; a one-page form became two). Look at line spacing and row heights first.
2. Percent line spacing uses an approximate 10/13 factor in `para_props`.
