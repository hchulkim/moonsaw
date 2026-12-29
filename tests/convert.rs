//! Builds small documents in memory, so no real (possibly private) files are needed.

use munseo::docx;
use rhwp::model::{
    control::{AutoNumber, AutoNumberType, Control, NewNumber, PageHide, PageNumberPos},
    document::{Document, Section},
    footnote::Footnote,
    header_footer::{Header, HeaderFooterApply},
    image::Picture,
    paragraph::{CharShapeRef, ColumnBreakType, LineSeg, Paragraph},
    shape::{Caption, TextWrap, VertRelTo},
    style::{BorderFill, Bullet, CharShape, Fill, FillType, GradientFill, HeadType, Numbering, ParaShape, TabDef, TabItem},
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

/// Paragraph shapes: 0 plain, 1 numbered level 1, 2 numbered level 2, 3 bullet.
fn list_document(paragraphs: Vec<Paragraph>) -> Document {
    let shape = |head_type, para_level| ParaShape {
        head_type,
        para_level,
        numbering_id: 1,
        ..Default::default()
    };
    let mut numbering = Numbering {
        level_start_numbers: [1; 10],
        ..Default::default()
    };
    numbering.level_formats[0] = "^1.".into();
    numbering.level_formats[1] = "^2)".into();
    numbering.heads[1].number_format = 8;
    for head in &mut numbering.heads {
        head.attr = 1 << 3;
        head.text_distance = 50;
        head.char_shape_id = u32::MAX;
    }
    let mut doc = Document::default();
    doc.doc_info.char_shapes = vec![CharShape {
        base_size: 1000,
        ..Default::default()
    }];
    doc.doc_info.para_shapes = vec![
        shape(HeadType::None, 0),
        shape(HeadType::Number, 0),
        shape(HeadType::Number, 1),
        shape(HeadType::Bullet, 0),
    ];
    doc.doc_info.numberings = vec![numbering];
    doc.doc_info.bullets = vec![Bullet {
        bullet_char: '\u{F06C}',
        attr: 1 << 3,
        text_distance: 50,
        char_shape_id: u32::MAX,
        ..Default::default()
    }];
    doc.sections = vec![Section {
        paragraphs,
        ..Default::default()
    }];
    doc
}

fn shaped(para_shape_id: u16, p: Paragraph) -> Paragraph {
    Paragraph { para_shape_id, ..p }
}

fn write_doc(doc: &Document) -> (zip::ZipArchive<Cursor<Vec<u8>>>, munseo::Report) {
    let (bytes, report) = docx::write(doc).unwrap();
    (zip::ZipArchive::new(Cursor::new(bytes)).unwrap(), report)
}

#[test]
fn numbers_and_bullets_become_word_lists() {
    let doc = list_document(vec![
        shaped(1, para("첫째")),
        shaped(2, para("가지")),
        shaped(1, para("둘째")),
        shaped(3, para("점")),
        para("본문"),
    ]);
    let (mut zip, report) = write_doc(&doc);
    assert!(report.is_empty(), "{report}");
    let xml = part(&mut zip, "word/document.xml");
    let item = |level, num| format!(r#"<w:numPr><w:ilvl w:val="{level}"/><w:numId w:val="{num}"/></w:numPr>"#);
    assert_eq!(xml.matches(&item(0, 1)).count(), 2);
    assert_eq!(xml.matches(&item(1, 1)).count(), 1);
    assert_eq!(xml.matches(&item(0, 2)).count(), 1);
    assert_eq!(xml.matches("<w:numPr>").count(), 4);
    // "1." is one 10 pt cell, plus half a cell of distance: 300 twips.
    assert!(xml.contains(r#"<w:ind w:left="300" w:right="0" w:hanging="300"/>"#));
    let lists = part(&mut zip, "word/numbering.xml");
    assert!(lists.contains(r#"<w:numFmt w:val="ganada"/><w:suff w:val="tab"/><w:lvlText w:val="%2)"/>"#));
    assert!(lists.contains(r#"<w:lvlText w:val="●"/>"#));
    assert!(part(&mut zip, "[Content_Types].xml").contains("/word/numbering.xml"));
    assert!(part(&mut zip, "word/_rels/document.xml.rels").contains(r#"Target="numbering.xml""#));
}

#[test]
fn documents_without_lists_have_no_numbering_part() {
    let (mut zip, _) = write(vec![para("본문")]);
    assert!(zip.by_name("word/numbering.xml").is_err());
}

#[test]
fn numbers_word_lacks_are_written_out_and_reported() {
    let mut doc = list_document(vec![shaped(2, para("항목"))]);
    doc.doc_info.numberings[0].heads[1].number_format = 9;
    let (mut zip, report) = write_doc(&doc);
    let xml = part(&mut zip, "word/document.xml");
    assert!(xml.contains("㉮)</w:t><w:tab/>") && !xml.contains("<w:numPr>"));
    assert_eq!(report.count("automatic number written as plain text"), 1);
}

#[test]
fn a_paragraph_split_by_a_table_is_numbered_once() {
    let table = Table {
        row_count: 1,
        col_count: 1,
        cells: vec![Cell {
            width: 5000,
            paragraphs: vec![para("칸")],
            ..Default::default()
        }],
        ..Default::default()
    };
    let mut p = para("앞뒤");
    // A table takes eight units of the text, here between the two characters.
    p.char_offsets = vec![0, 9];
    p.controls = vec![Control::Table(Box::new(table))];
    let (mut zip, _) = write_doc(&list_document(vec![shaped(1, p)]));
    let xml = part(&mut zip, "word/document.xml");
    let (front, table, back) = (xml.find("앞").unwrap(), xml.find("칸").unwrap(), xml.find("뒤").unwrap());
    assert!(front < table && table < back);
    assert_eq!(xml.matches("<w:numPr>").count(), 1);
}

#[test]
fn caption_numbers_are_kept() {
    let mut p = para("표   제목");
    p.char_offsets = vec![0, 1, 2, 10, 11, 12];
    p.controls = vec![Control::AutoNumber(AutoNumber {
        number_type: AutoNumberType::Table,
        assigned_number: 3,
        suffix_char: '.',
        ..Default::default()
    })];
    let (mut zip, report) = write(vec![p]);
    let xml = part(&mut zip, "word/document.xml");
    let text: String = xml
        .split("<w:t xml:space=\"preserve\">")
        .skip(1)
        .map(|s| s.split('<').next().unwrap())
        .collect();
    assert_eq!(text, "표 3. 제목");
    assert_eq!(report.count("caption number written as plain text"), 1);
}

#[test]
fn gradient_cells_keep_a_background() {
    let fill = Fill {
        fill_type: FillType::Gradient,
        gradient: Some(GradientFill {
            colors: vec![0x000000, 0x404040],
            ..Default::default()
        }),
        ..Default::default()
    };
    let table = Table {
        row_count: 1,
        col_count: 1,
        cells: vec![Cell {
            border_fill_id: 1,
            paragraphs: vec![para("제목")],
            ..Default::default()
        }],
        ..Default::default()
    };
    let mut doc = list_document(vec![with(Control::Table(Box::new(table)))]);
    doc.doc_info.border_fills = vec![BorderFill {
        fill,
        ..Default::default()
    }];
    let (mut zip, report) = write_doc(&doc);
    assert!(part(&mut zip, "word/document.xml").contains(r#"w:fill="202020""#));
    // White text gets the darkest colour, or it would fade into the background.
    doc.doc_info.char_shapes[0].text_color = 0xFFFFFF;
    let Control::Table(t) = &mut doc.sections[0].paragraphs[0].controls[0] else {
        panic!()
    };
    t.cells[0].paragraphs[0].char_shapes = vec![CharShapeRef {
        start_pos: 0,
        char_shape_id: 0,
    }];
    let xml = part(&mut write_doc(&doc).0, "word/document.xml");
    assert!(xml.contains(r#"w:fill="000000""#));
    assert_eq!(report.count("gradient background written as one colour"), 1);
}

#[test]
fn tab_stops_are_kept() {
    let mut doc = list_document(vec![para("이름\t값")]);
    doc.doc_info.tab_defs = vec![TabDef {
        tabs: vec![TabItem {
            position: 20000,
            tab_type: 2,
            fill_type: 3,
        }],
        auto_tab_right: true,
        ..Default::default()
    }];
    let (mut zip, _) = write_doc(&doc);
    // Without a page size the text is 9026 twips wide.
    assert!(part(&mut zip, "word/document.xml").contains(
        r#"<w:tabs><w:tab w:val="center" w:leader="dot" w:pos="2000"/><w:tab w:val="right" w:leader="none" w:pos="9026"/></w:tabs>"#
    ));
}

#[test]
fn tables_in_one_line_stay_side_by_side() {
    let table = |text: &str, width| {
        let mut t = Table {
            row_count: 1,
            col_count: 1,
            cells: vec![Cell {
                width,
                paragraphs: vec![para(text)],
                ..Default::default()
            }],
            ..Default::default()
        };
        t.common.treat_as_char = true;
        t.common.width = width;
        Control::Table(Box::new(t))
    };
    let xml = |width| {
        let p = Paragraph {
            controls: vec![table("왼쪽", width), table("오른쪽", width)],
            ..Default::default()
        };
        part(&mut write(vec![p]).0, "word/document.xml")
    };
    let narrow = xml(10000);
    assert_eq!(narrow.matches("<w:tbl>").count(), 3, "two tables inside a layout table");
    assert!(narrow.find("왼쪽").unwrap() < narrow.find("오른쪽").unwrap());
    // Too wide for one line: they follow each other, as in HWP.
    assert_eq!(xml(40000).matches("<w:tbl>").count(), 2);
}

#[test]
fn private_code_points_become_readable() {
    let (mut zip, report) = write(vec![para("\u{F53A}글 \u{F06C} \u{F02B1} \u{AD} 항목")]);
    let xml = part(&mut zip, "word/document.xml");
    assert!(xml.contains("\u{1112}\u{119E}\u{11AB}글 ●") && xml.contains(" - 항목"));
    assert_eq!(report.count("symbol needs its original font"), 1);
}

#[test]
fn picture_captions_are_kept() {
    let pic = Picture {
        caption: Some(Caption {
            paragraphs: vec![para("그림 설명")],
            ..Default::default()
        }),
        ..Default::default()
    };
    let (mut zip, _) = write(vec![with(Control::Picture(Box::new(pic)))]);
    assert!(part(&mut zip, "word/document.xml").contains("그림 설명"));
}

#[test]
fn korean_words_break_where_hwp_breaks_them() {
    let mut doc = list_document(vec![shaped(1, para("글자 단위")), shaped(2, para("어절 단위"))]);
    doc.doc_info.para_shapes[1].attr1 = 1 << 7;
    doc.doc_info.para_shapes[2].attr1 = 0;
    let (mut zip, _) = write_doc(&doc);
    let xml = part(&mut zip, "word/document.xml");
    let paragraphs: Vec<_> = xml.split("<w:p>").skip(1).collect();
    assert!(paragraphs[0].contains(r#"<w:wordWrap w:val="0"/><w:spacing"#));
    assert!(!paragraphs[1].contains("wordWrap"));
}

#[test]
fn old_hangul_warns_about_fonts() {
    let (mut zip, report) = write(vec![para("\u{F53A}글")]);
    assert!(part(&mut zip, "word/document.xml").contains("\u{1112}\u{119E}\u{11AB}글"));
    assert_eq!(report.count("old Hangul comes apart without a font that supports it"), 1);
}

/// Lines at the given heights on the page.
fn lines(heights: &[i32], p: Paragraph) -> Paragraph {
    let line = |&vertical_pos| LineSeg {
        vertical_pos,
        ..Default::default()
    };
    Paragraph {
        line_segs: heights.iter().map(line).collect(),
        ..p
    }
}

fn page_number(position: u8) -> Control {
    Control::PageNumberPos(PageNumberPos {
        position,
        dash_char: '-',
        ..Default::default()
    })
}

fn restart(number: u16) -> Control {
    Control::NewNumber(NewNumber {
        number_type: AutoNumberType::Page,
        number,
    })
}

fn hide_number() -> Control {
    Control::PageHide(PageHide {
        hide_page_num: true,
        ..Default::default()
    })
}

fn header(apply_to: HeaderFooterApply, text: &str) -> Control {
    Control::Header(Box::new(Header {
        apply_to,
        paragraphs: vec![para(text)],
        ..Default::default()
    }))
}

fn sections(xml: &str) -> Vec<&str> {
    xml.split("<w:sectPr>").skip(1).collect()
}

#[test]
fn headers_and_page_numbers_become_word_parts() {
    let mut first = para("본문");
    first.controls = vec![header(HeaderFooterApply::Both, "머리말"), page_number(5)];
    let (mut zip, report) = write(vec![first]);
    assert!(report.is_empty(), "{report}");
    assert!(part(&mut zip, "word/header1.xml").contains("머리말"));
    let footer = part(&mut zip, "word/footer2.xml");
    assert!(footer.contains(r#"<w:jc w:val="center"/>"#) && footer.contains(r#"w:instr=" PAGE ""#));
    assert!(footer.contains("- </w:t>") && footer.contains("> -</w:t>"));
    let xml = part(&mut zip, "word/document.xml");
    assert!(xml.contains(
        r#"<w:headerReference w:type="default" r:id="rPart1"/><w:footerReference w:type="default" r:id="rPart2"/><w:pgSz"#
    ));
    assert!(!xml.contains("머리말"));
    assert!(part(&mut zip, "[Content_Types].xml").contains("/word/footer2.xml"));
    assert!(part(&mut zip, "word/_rels/document.xml.rels").contains(r#"Id="rPart2""#));
}

#[test]
fn odd_and_even_pages_differ() {
    let mut first = para("본문");
    first.controls = vec![
        header(HeaderFooterApply::Odd, "홀수"),
        header(HeaderFooterApply::Even, "짝수"),
        page_number(8),
    ];
    let (mut zip, _) = write(vec![first]);
    assert!(part(&mut zip, "word/settings.xml").contains("<w:evenAndOddHeaders/>"));
    assert!(part(&mut zip, "word/header1.xml").contains("홀수"));
    assert!(part(&mut zip, "word/header2.xml").contains("짝수"));
    assert!(part(&mut zip, "word/footer3.xml").contains(r#"<w:jc w:val="right"/>"#));
    assert!(part(&mut zip, "word/footer4.xml").contains(r#"<w:jc w:val="left"/>"#));
}

#[test]
fn a_cover_hides_its_number_and_the_text_restarts() {
    let mut cover = para("표지");
    cover.controls = vec![page_number(5), hide_number()];
    let mut text = para("본문");
    text.column_type = ColumnBreakType::Page;
    text.controls = vec![restart(1)];
    let (mut zip, report) = write(vec![cover, text]);
    assert!(report.is_empty(), "{report}");
    let xml = part(&mut zip, "word/document.xml");
    let sections = sections(&xml);
    assert_eq!(sections.len(), 2);
    assert!(sections[0].contains("<w:titlePg/></w:sectPr>") && sections[0].contains(r#"w:type="first""#));
    assert!(sections[1].contains(r#"<w:pgNumType w:start="1"/>"#) && !sections[1].contains("titlePg"));
    // The section already begins a page, so the break must not come twice.
    assert!(!xml.contains(r#"w:type="page""#));
}

#[test]
fn changes_after_a_page_turn_of_the_layout() {
    let mut text = lines(&[0], para("본문"));
    text.controls = vec![restart(1)];
    // The page turns before a paragraph: Word can start a section there.
    let first = || lines(&[0, 1000], para("앞쪽"));
    let (mut zip, report) = write(vec![first(), text.clone()]);
    assert!(part(&mut zip, "word/document.xml").contains(r#"<w:pgNumType w:start="1"/>"#));
    assert_eq!(
        report.count("page break added where headers, footers or page numbers change"),
        1
    );
    // It turns inside one: there is no place for it.
    text.line_segs[0].vertical_pos = 1000;
    let (mut zip, report) = write(vec![lines(&[5000, 0], para("앞쪽")), text.clone()]);
    assert!(!part(&mut zip, "word/document.xml").contains("pgNumType"));
    assert_eq!(report.count("page number restart dropped"), 1);
    // Unless the page before shows no number and can count one less.
    let mut cover = lines(&[0, 0], para("표지"));
    cover.controls = vec![hide_number()];
    let (mut zip, report) = write(vec![cover, text]);
    assert!(part(&mut zip, "word/document.xml").contains(r#"<w:pgNumType w:start="0"/>"#));
    assert_eq!(report.count("page number restart dropped"), 0);
}

#[test]
fn page_numbers_in_the_text_are_fields() {
    let number = |number_type, format| {
        Control::AutoNumber(AutoNumber {
            number_type,
            format,
            ..Default::default()
        })
    };
    let (mut zip, report) = write(vec![
        with(number(AutoNumberType::Page, 3)),
        with(number(AutoNumberType::TotalPage, 0)),
    ]);
    let xml = part(&mut zip, "word/document.xml");
    assert!(xml.contains(r#"w:instr=" PAGE \* roman ""#) && xml.contains(r#"w:instr=" NUMPAGES \* Arabic ""#));
    assert!(report.is_empty(), "{report}");
}

#[test]
fn paragraphs_that_always_begin_a_page_do_so() {
    let mut doc = list_document(vec![para("앞"), shaped(1, para("뒤"))]);
    doc.doc_info.para_shapes[1] = ParaShape {
        attr1: 1 << 19,
        ..Default::default()
    };
    let (mut zip, _) = write_doc(&doc);
    assert_eq!(
        part(&mut zip, "word/document.xml")
            .matches(r#"<w:br w:type="page"/>"#)
            .count(),
        1
    );
}

#[test]
fn line_spacing_does_not_depend_on_the_font() {
    let mut doc = list_document(vec![para("본문")]);
    doc.doc_info.para_shapes[0].line_spacing = 160;
    let mut p = para("본문");
    p.char_shapes = vec![CharShapeRef {
        start_pos: 0,
        char_shape_id: 0,
    }];
    doc.sections[0].paragraphs = vec![p.clone()];
    // 160 % of 10 pt is 16 pt.
    let xml = part(&mut write_doc(&doc).0, "word/document.xml");
    assert!(xml.contains(r#"w:line="320" w:lineRule="exact""#), "{xml}");
    // A picture higher than the text must not be cut off.
    let mut pic = Picture::default();
    pic.common.treat_as_char = true;
    pic.common.height = 5000;
    p.controls = vec![Control::Picture(Box::new(pic))];
    doc.sections[0].paragraphs = vec![p];
    let xml = part(&mut write_doc(&doc).0, "word/document.xml");
    assert!(xml.contains(r#"w:line="320" w:lineRule="atLeast""#));
}

#[test]
fn table_rows_keep_their_height() {
    let mut doc = list_document(vec![]);
    doc.doc_info.para_shapes[0].line_spacing = 160;
    // One line of 10 pt with 6 pt below it, in a row that has room for the line alone.
    let mut line = lines(&[0], para("칸"));
    line.char_shapes = vec![CharShapeRef {
        start_pos: 0,
        char_shape_id: 0,
    }];
    line.line_segs[0].line_height = 1000;
    line.line_segs[0].line_spacing = 600;
    let mut table = Table {
        row_count: 1,
        col_count: 1,
        cells: vec![Cell {
            width: 10000,
            height: 1282,
            paragraphs: vec![line],
            ..Default::default()
        }],
        ..Default::default()
    };
    (table.padding.top, table.padding.bottom) = (141, 141);
    doc.sections[0].paragraphs = vec![with(Control::Table(Box::new(table)))];
    let xml = part(&mut write_doc(&doc).0, "word/document.xml");
    // 256 twips: 28 of margin and 228 of text.
    assert!(xml.contains(r#"<w:trHeight w:val="228" w:hRule="atLeast"/>"#), "{xml}");
    assert!(xml.contains(r#"<w:top w:w="28" w:type="dxa"/>"#) && xml.contains(r#"<w:bottom w:w="0" w:type="dxa"/>"#));
    assert!(xml.contains(r#"w:line="228" w:lineRule="exact""#), "{xml}");
}

#[test]
fn column_edges_come_from_cells_that_span_differently() {
    let cell = |row, col, col_span, width| Cell {
        row,
        col,
        col_span,
        row_span: 1,
        width,
        paragraphs: vec![para("칸")],
        ..Default::default()
    };
    // The middle edges only follow from the two rows together: 0-1-3 and 0-2-3.
    let table = Table {
        row_count: 2,
        col_count: 3,
        cells: vec![
            cell(0, 0, 1, 10000),
            cell(0, 1, 2, 30000),
            cell(1, 0, 2, 25000),
            cell(1, 2, 1, 15000),
        ],
        ..Default::default()
    };
    let xml = part(&mut write(vec![with(Control::Table(Box::new(table)))]).0, "word/document.xml");
    assert!(xml.contains(r#"<w:gridCol w:w="2000"/><w:gridCol w:w="3000"/><w:gridCol w:w="3000"/>"#));
}

#[test]
fn empty_lines_before_an_added_page_break_go() {
    let blank = || lines(&[1000], para(""));
    let mut text = lines(&[0], para("본문"));
    text.controls = vec![restart(1)];
    let (mut zip, _) = write(vec![lines(&[0], para("표지")), blank(), blank(), text]);
    // Cover, section break and text.
    assert_eq!(part(&mut zip, "word/document.xml").matches("<w:p>").count(), 3);
}

#[test]
fn a_table_below_its_heading_stays_below() {
    let page = |vertical_offset| {
        let mut table = Table {
            row_count: 1,
            col_count: 1,
            cells: vec![Cell {
                col_span: 1,
                row_span: 1,
                width: 5000,
                paragraphs: vec![para("cell")],
                ..Default::default()
            }],
            ..Default::default()
        };
        table.common.text_wrap = TextWrap::TopAndBottom;
        table.common.vert_rel_to = VertRelTo::Para;
        table.common.vertical_offset = vertical_offset;
        // The table's anchor comes before the text.
        let heading = Paragraph {
            controls: vec![Control::Table(Box::new(table))],
            char_offsets: (8..15).collect(),
            ..para("heading")
        };
        let xml = part(&mut write(vec![heading]).0, "word/document.xml");
        xml.find("heading").unwrap() < xml.find("cell").unwrap()
    };
    assert!(page(1784));
    assert!(!page(0));
}
