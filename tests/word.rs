//! Word documents to HWPX. The documents are built here, and the results read back with rhwp.

use munseo::{convert, hwpx, Format};
use rhwp::model::{
    control::Control,
    document::Document,
    paragraph::{ColumnBreakType, Paragraph},
    style::{Alignment, HeadType, LineSpacingType, ParaShape},
    table::Table,
};
use std::io::{Cursor, Write};

const NS: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;

const STYLES: &str = r#"
<w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii="Arial" w:eastAsia="바탕"/><w:sz w:val="22"/></w:rPr></w:rPrDefault>
<w:pPrDefault><w:pPr><w:spacing w:after="160"/></w:pPr></w:pPrDefault></w:docDefaults>
<w:style w:type="paragraph" w:default="1" w:styleId="N"/>
<w:style w:type="paragraph" w:styleId="Big"><w:basedOn w:val="N"/><w:rPr><w:b/><w:sz w:val="32"/></w:rPr></w:style>
<w:style w:type="table" w:styleId="Grid"><w:tblPr><w:tblBorders>
<w:top w:val="single" w:sz="4" w:color="FF0000"/><w:insideH w:val="single" w:sz="4"/></w:tblBorders></w:tblPr></w:style>"#;

const LISTS: &str = r#"
<w:abstractNum w:abstractNumId="0">
<w:lvl w:ilvl="0"><w:start w:val="3"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/><w:pPr><w:ind w:left="720" w:hanging="360"/></w:pPr></w:lvl>
<w:lvl w:ilvl="1"><w:start w:val="1"/><w:numFmt w:val="ganada"/><w:lvlText w:val="%2)"/></w:lvl></w:abstractNum>
<w:abstractNum w:abstractNumId="1"><w:lvl w:ilvl="0"><w:numFmt w:val="bullet"/><w:lvlText w:val="&#xF0B7;"/>
<w:rPr><w:rFonts w:ascii="Symbol"/></w:rPr></w:lvl></w:abstractNum>
<w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num><w:num w:numId="2"><w:abstractNumId w:val="1"/></w:num>"#;

fn docx(body: &str) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(vec![]));
    for (name, root, xml) in [
        ("[Content_Types].xml", "w:types", ""),
        ("word/document.xml", "w:document", &*format!("<w:body>{body}</w:body>")),
        ("word/styles.xml", "w:styles", STYLES),
        ("word/numbering.xml", "w:numbering", LISTS),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
        write!(zip, "<{root} {NS}>{xml}</{root}>").unwrap();
    }
    zip.finish().unwrap().into_inner()
}

/// Converts and reads the result back, as another program would.
fn read(body: &str) -> (Document, Vec<String>) {
    let (bytes, report) = convert(&docx(body), Format::Hwpx).unwrap();
    (
        rhwp::parse_document(&bytes).unwrap(),
        report.to_string().lines().map(String::from).collect(),
    )
}

fn paragraphs(doc: &Document) -> &[Paragraph] {
    &doc.sections[0].paragraphs
}

fn shape<'a>(doc: &'a Document, p: &Paragraph) -> &'a ParaShape {
    &doc.doc_info.para_shapes[p.para_shape_id as usize]
}

fn table(doc: &Document) -> &Table {
    let controls = paragraphs(doc).iter().flat_map(|p| &p.controls);
    let mut tables = controls.filter_map(|c| match c {
        Control::Table(t) => Some(&**t),
        _ => None,
    });
    tables.next().unwrap()
}

fn cell(props: &str, text: &str) -> String {
    format!("<w:tc><w:tcPr>{props}</w:tcPr><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:tc>")
}

#[test]
fn text_and_character_formatting_survive() {
    let (doc, lost) = read(
        r#"<w:p><w:pPr><w:pStyle w:val="Big"/></w:pPr><w:r><w:t>대한민국 &amp; </w:t></w:r>
        <w:r><w:rPr><w:b w:val="0"/><w:color w:val="FF0000"/></w:rPr><w:t>red</w:t><w:tab/><w:t>끝😀</w:t></w:r></w:p>"#,
    );
    let p = &paragraphs(&doc)[0];
    assert_eq!(p.text, "대한민국 & red\t끝😀");
    let shape = |i: usize| &doc.doc_info.char_shapes[p.char_shapes[i].char_shape_id as usize];
    assert!(shape(0).bold && !shape(1).bold);
    assert_eq!((shape(0).base_size, shape(1).text_color), (1600, 0x0000FF));
    let faces = &doc.doc_info.font_faces;
    assert_eq!(faces[0][shape(0).font_ids[0] as usize].name, "바탕");
    assert_eq!(faces[1][shape(0).font_ids[1] as usize].name, "Arial");
    assert!(lost.is_empty(), "{lost:?}");
}

#[test]
fn paragraph_layout_survives() {
    let (doc, _) = read(
        r#"<w:p><w:pPr><w:spacing w:before="100" w:line="400" w:lineRule="exact"/>
        <w:ind w:left="600" w:hanging="200"/><w:jc w:val="center"/></w:pPr><w:r><w:t>a</w:t></w:r></w:p>
        <w:p><w:r><w:t>b</w:t></w:r></w:p>"#,
    );
    let s = shape(&doc, &paragraphs(&doc)[0]);
    assert_eq!(s.alignment, Alignment::Center);
    assert_eq!((s.margin_left, s.indent), (4000, -2000));
    assert_eq!((s.spacing_before, s.spacing_after), (1000, 1600));
    assert_eq!((s.line_spacing_type, s.line_spacing), (LineSpacingType::Fixed, 4000));
    let s = shape(&doc, &paragraphs(&doc)[1]);
    assert_eq!((s.line_spacing_type, s.line_spacing), (LineSpacingType::Percent, 130));
}

#[test]
fn lists_stay_automatic() {
    let item = |id, level, text: &str| {
        format!(
            r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="{level}"/><w:numId w:val="{id}"/></w:numPr></w:pPr><w:r><w:t>{text}</w:t></w:r></w:p>"#
        )
    };
    let (doc, lost) = read(&[item(1, 0, "하나"), item(1, 1, "둘"), item(2, 0, "셋")].concat());
    let shapes: Vec<_> = paragraphs(&doc).iter().map(|p| shape(&doc, p)).collect();
    assert_eq!((shapes[0].head_type, shapes[0].para_level), (HeadType::Number, 0));
    assert_eq!((shapes[1].head_type, shapes[1].para_level), (HeadType::Number, 1));
    assert_eq!(shapes[0].numbering_id, shapes[1].numbering_id);
    let n = &doc.doc_info.numberings[shapes[0].numbering_id as usize - 1];
    assert_eq!(n.level_formats[..2], ["^1.", "^2)"]);
    assert_eq!((n.level_start_numbers[0], n.heads[1].number_format), (3, 8));
    assert_eq!(shapes[2].head_type, HeadType::Bullet);
    let b = &doc.doc_info.bullets[shapes[2].numbering_id as usize - 1];
    assert_eq!(b.bullet_char, '•');
    assert!(lost.is_empty(), "{lost:?}");
}

#[test]
fn merged_cells_keep_their_place() {
    let restart = r#"<w:vMerge w:val="restart"/>"#;
    let rows = [
        cell(restart, "세로") + &cell(r#"<w:gridSpan w:val="2"/><w:shd w:fill="FFFF00"/>"#, "가로"),
        cell("<w:vMerge/>", "") + &cell("", "b") + &cell("", "c"),
    ];
    let (doc, lost) = read(&format!(
        r#"<w:tbl><w:tblPr><w:tblStyle w:val="Grid"/></w:tblPr><w:tblGrid><w:gridCol w:w="1000"/><w:gridCol w:w="2000"/>
        <w:gridCol w:w="3000"/></w:tblGrid><w:tr>{}</w:tr><w:tr>{}</w:tr></w:tbl><w:p/>"#,
        rows[0], rows[1]
    ));
    let t = table(&doc);
    assert_eq!((t.row_count, t.col_count), (2, 3));
    let cells: Vec<_> = t
        .cells
        .iter()
        .map(|c| (c.row, c.col, c.row_span, c.col_span, c.width))
        .collect();
    assert_eq!(
        cells,
        [
            (0, 0, 2, 1, 5000),
            (0, 1, 1, 2, 25000),
            (1, 1, 1, 1, 10000),
            (1, 2, 1, 1, 15000)
        ]
    );
    assert_eq!(t.cells[0].paragraphs[0].text, "세로");
    let fill = |i: usize| &doc.doc_info.border_fills[t.cells[i].border_fill_id as usize - 1];
    assert_eq!(fill(1).fill.solid.unwrap().background_color, 0x00FFFF);
    // The top of the table is red, the lines inside are not.
    assert_eq!((fill(1).borders[2].color, fill(2).borders[2].color), (0x0000FF, 0));
    assert!(lost.is_empty(), "{lost:?}");
}

#[test]
fn a_short_row_is_filled_up() {
    let row = |n: usize| format!("<w:tr>{}</w:tr>", cell("", "x").repeat(n));
    let (doc, _) = read(&format!("<w:tbl>{}{}</w:tbl><w:p/>", row(3), row(1)));
    let t = table(&doc);
    assert_eq!((t.cells.len(), t.row_sizes.clone()), (6, vec![3, 3]));
}

#[test]
fn page_breaks_and_sections_survive() {
    let sect = |w, h| {
        format!(r#"<w:sectPr><w:pgSz w:w="{w}" w:h="{h}"/><w:pgMar w:top="1000" w:header="400" w:left="700"/></w:sectPr>"#)
    };
    let (doc, _) = read(&format!(
        r#"<w:p><w:pPr>{}</w:pPr><w:r><w:t>앞</w:t><w:br w:type="page"/><w:t>뒤</w:t></w:r></w:p><w:p/>{}"#,
        sect(12000, 16000),
        sect(16000, 12000)
    ));
    assert_eq!(doc.sections.len(), 2);
    let p = paragraphs(&doc);
    assert_eq!((&*p[0].text, &*p[1].text), ("앞", "뒤"));
    assert_eq!(p[1].column_type, ColumnBreakType::Page);
    let page = &doc.sections[0].section_def.page_def;
    assert_eq!((page.width, page.height, page.landscape), (60000, 80000, false));
    assert_eq!((page.margin_header, page.margin_top, page.margin_left), (3000, 2000, 3500));
    let page = &doc.sections[1].section_def.page_def;
    assert_eq!((page.width, page.height, page.landscape), (60000, 80000, true));
}

#[test]
fn what_is_left_out_is_reported() {
    let (doc, lost) = read(
        r#"<w:p><w:r><w:t>글</w:t></w:r><w:r><w:drawing/></w:r><w:r><w:footnoteReference w:id="2"/></w:r>
        <w:hyperlink><w:r><w:t>링크</w:t></w:r></w:hyperlink><w:del><w:r><w:delText>x</w:delText></w:r></w:del>
        <w:r><w:rPr><w:vanish/></w:rPr><w:t>숨김</w:t></w:r></w:p>
        <w:p><w:r><w:pict><w:txbxContent><w:p><w:r><w:t>상자</w:t></w:r></w:p></w:txbxContent></w:pict></w:r></w:p>
        <w:sectPr><w:headerReference w:id="1"/><w:cols w:num="2"/></w:sectPr>"#,
    );
    let text: Vec<_> = paragraphs(&doc).iter().map(|p| &*p.text).collect();
    assert_eq!(text, ["글링크", "", "상자"]);
    for word in [
        "picture",
        "footnote",
        "link",
        "deletion",
        "hidden",
        "text box",
        "header",
        "multi-column",
    ] {
        assert!(lost.iter().any(|l| l.contains(word)), "{word} is missing from {lost:?}");
    }
}

#[test]
fn field_codes_are_not_text() {
    let (doc, lost) = read(
        r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText> PAGE </w:instrText><w:t>code</w:t></w:r>
        <w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>7</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r>
        <w:r><w:t>쪽</w:t></w:r></w:p>"#,
    );
    assert_eq!(paragraphs(&doc)[0].text, "7쪽");
    assert_eq!(lost.len(), 1);
}

#[test]
fn an_empty_document_and_wrong_files_are_handled() {
    let (doc, _) = read("");
    assert_eq!(paragraphs(&doc).len(), 1);
    assert!(hwpx::write(b"not a zip").is_err());
    assert!(convert(&docx("<w:p/>"), Format::Pdf).is_err());
}
