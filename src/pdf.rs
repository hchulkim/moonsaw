//! PDF output, using rhwp's own page layout.

use crate::docx::{old_hangul, OLD_HANGUL};
use crate::{Report, Result};
use rhwp::DocumentCore;

pub fn write(input: &[u8]) -> Result<(Vec<u8>, Report)> {
    let core = DocumentCore::from_bytes(input).map_err(|e| format!("cannot read document: {e}"))?;
    let pages = (0..core.page_count())
        .map(|n| core.render_page_svg_native(n).map_err(|e| format!("page {}: {e}", n + 1)))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let bytes = rhwp::renderer::pdf::svgs_to_pdf(&pages)?;
    let mut report = Report::default();
    if pages.iter().any(|page| page.contains(old_hangul)) {
        report.lost(OLD_HANGUL);
    }
    Ok((bytes, report))
}
