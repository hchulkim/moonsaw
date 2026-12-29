//! munseo: open Korean HWP/HWPX documents and write them as DOCX or PDF.
//!
//! Reading and layout come from the `rhwp` crate. This crate owns the mapping
//! to other formats and, above all, the report of what that mapping lost.

pub mod docx;
pub mod numbering;
pub mod pdf;
pub mod report;

pub use report::Report;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Output formats that work today. Planned formats are listed in docs/ROADMAP.md.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Docx,
    Pdf,
}

impl Format {
    pub fn from_extension(ext: &str) -> Option<Self> {
        match ext.to_ascii_lowercase().as_str() {
            "docx" => Some(Self::Docx),
            "pdf" => Some(Self::Pdf),
            _ => None,
        }
    }
}

/// Convert the bytes of an HWP or HWPX file.
pub fn convert(input: &[u8], to: Format) -> Result<(Vec<u8>, Report)> {
    match to {
        Format::Docx => {
            let doc = rhwp::parse_document(input).map_err(|e| format!("cannot read document: {e}"))?;
            docx::write(&doc)
        }
        Format::Pdf => pdf::write(input),
    }
}
