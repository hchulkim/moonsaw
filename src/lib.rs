//! munseo: open Korean HWP/HWPX documents and write them as DOCX or PDF, and Word documents as HWPX.
//!
//! Reading and layout come from the `rhwp` crate. This crate owns the mapping
//! to other formats and, above all, the report of what that mapping lost.

pub mod docx;
pub mod edit;
pub mod hwpx;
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
    Hwpx,
}

impl Format {
    pub fn from_extension(ext: &str) -> Option<Self> {
        match ext.to_ascii_lowercase().as_str() {
            "docx" => Some(Self::Docx),
            "pdf" => Some(Self::Pdf),
            "hwpx" => Some(Self::Hwpx),
            _ => None,
        }
    }
}

/// Convert the bytes of an HWP or HWPX file, or of a DOCX file to HWPX.
pub fn convert(input: &[u8], to: Format) -> Result<(Vec<u8>, Report)> {
    match (is_word(input), to) {
        (true, Format::Docx | Format::Pdf) => return Err("Word documents can only become .hwpx so far".into()),
        (false, Format::Hwpx) => return Err("only Word documents (.docx) can become .hwpx so far".into()),
        _ => {}
    }
    match to {
        Format::Docx => {
            let doc = rhwp::parse_document(input).map_err(|e| format!("cannot read document: {e}"))?;
            docx::write(&doc)
        }
        Format::Pdf => pdf::write(input),
        Format::Hwpx => hwpx::write(input),
    }
}

/// Whether `input` is an Office package. HWPX files are ZIP archives too, but of another kind.
fn is_word(input: &[u8]) -> bool {
    zip::ZipArchive::new(std::io::Cursor::new(input)).is_ok_and(|z| z.index_for_name("[Content_Types].xml").is_some())
}
