//! Builds small documents in memory, so no real (possibly private) files are needed.

use munseo::docx;
use rhwp::model::{
    control::Control,
    document::{Document, Section},
    footnote::Footnote,
    paragraph::Paragraph,
    table::{Cell, Table},
};
use std::io::{Cursor, Read};

fn para(text: &str) -> Paragraph {
    Paragraph {
        text: text.into(),
        char_offsets: (0..text.chars().count() as u32).collect(),
        ..Default::default()
    }
}

fn with(control: Control) -> Paragraph {
    Paragraph {
        controls: vec![control],
        ..Default::default()
    }
}

fn write(paragraphs: Vec<Paragraph>) -> (zip::ZipArchive<Cursor<Vec<u8>>>, munseo::Report) {
    let doc = Document {
        sections: vec![Section {
            paragraphs,
            ..Default::default()
        }],
        ..Default::default()
    };
    let (bytes, report) = docx::write(&doc).unwrap();
    (zip::ZipArchive::new(Cursor::new(bytes)).unwrap(), report)
}

fn part(zip: &mut zip::ZipArchive<Cursor<Vec<u8>>>, name: &str) -> String {
    let mut s = String::new();
    zip.by_name(name).unwrap().read_to_string(&mut s).unwrap();
    s
}

#[test]
fn korean_text_survives() {
    let (mut zip, report) = write(vec![para("대한민국 & 한글")]);
    assert!(part(&mut zip, "word/document.xml").contains("대한민국 &amp; 한글"));
    assert!(report.is_empty());
}

#[test]
fn merged_cells_become_spans() {
    let cell = |row, col, row_span, col_span, text: &str| Cell {
        row,
        col,
        row_span,
        col_span,
        width: 5000 * col_span as u32,
        paragraphs: vec![para(text)],
        ..Default::default()
    };
    let table = Table {
        row_count: 2,
        col_count: 3,
        cells: vec![
            cell(0, 0, 2, 1, "세로"),
            cell(0, 1, 1, 2, "가로"),
            cell(1, 1, 1, 1, "가"),
            cell(1, 2, 1, 1, "나"),
        ],
        ..Default::default()
    };
    let (mut zip, _) = write(vec![with(Control::Table(Box::new(table)))]);
    let xml = part(&mut zip, "word/document.xml");
    assert!(xml.contains(r#"<w:gridSpan w:val="2"/>"#));
    assert!(xml.contains(r#"<w:vMerge w:val="restart"/>"#) && xml.contains(r#"<w:vMerge w:val="continue"/>"#));
    assert_eq!(xml.matches("세로").count(), 1, "merged text must not repeat");
    assert_eq!(xml.matches("<w:tc>").count(), 5);
}

#[test]
fn footnotes_are_real_footnotes() {
    let note = Footnote {
        paragraphs: vec![para("각주")],
        ..Default::default()
    };
    let (mut zip, _) = write(vec![with(Control::Footnote(Box::new(note)))]);
    assert!(part(&mut zip, "word/document.xml").contains(r#"<w:footnoteReference w:id="1"/>"#));
    assert!(part(&mut zip, "word/footnotes.xml").contains("각주"));
}

#[test]
fn losses_are_reported() {
    let (_, report) = write(vec![with(Control::Equation(Box::default()))]);
    assert_eq!(report.count("equation dropped"), 1);
}
