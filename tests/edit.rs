//! Text edits in place. Everything the text view does not show must stay as it was.

use munseo::edit::{patch, text};
use std::io::{Cursor, Read, Write};

fn package(name: &str, xml: &str) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(vec![]));
    let options = zip::write::SimpleFileOptions::default();
    for (name, content) in [("mimetype", "x"), (name, xml), ("other/part.bin", "keep me")] {
        zip.start_file(name, options).unwrap();
        zip.write_all(content.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

const DOCX: &str = "word/document.xml";
const HWPX: &str = "Contents/section0.xml";

fn docx(body: &str) -> Vec<u8> {
    let ns = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
    package(
        DOCX,
        &format!(r#"<w:document xmlns:w="{ns}"><w:body>{body}<w:sectPr/></w:body></w:document>"#),
    )
}

fn hwpx(body: &str) -> Vec<u8> {
    let ns = "http://www.hancom.co.kr/hwpml/2011";
    package(
        HWPX,
        &format!(r#"<hs:sec xmlns:hs="{ns}/section" xmlns:hp="{ns}/paragraph">{body}</hs:sec>"#),
    )
}

fn part(file: &[u8], name: &str) -> String {
    let mut s = String::new();
    let mut zip = zip::ZipArchive::new(Cursor::new(file)).unwrap();
    zip.by_name(name).unwrap().read_to_string(&mut s).unwrap();
    s
}

/// Checks that changing `file` to `new` is the same as replacing `from` with `to` in its XML.
#[track_caller]
fn check(file: Vec<u8>, new: &str, from: &str, to: &str) {
    let name = if text(&file).is_ok() && zip_has(&file, DOCX) {
        DOCX
    } else {
        HWPX
    };
    let before = part(&file, name);
    assert!(before.contains(from));
    let after = patch(&file, new).unwrap();
    assert_eq!(part(&after, name), before.replacen(from, to, 1));
    assert_eq!(part(&after, "other/part.bin"), "keep me");
}

fn zip_has(file: &[u8], name: &str) -> bool {
    zip::ZipArchive::new(Cursor::new(file))
        .unwrap()
        .index_for_name(name)
        .is_some()
}

const RUNS: &str =
    "<w:p><w:pPr><w:jc/></w:pPr><w:r><w:t>가나</w:t></w:r><w:r><w:rPr><w:b/></w:rPr><w:t>다 &amp; 라</w:t><w:tab/></w:r></w:p>";

#[test]
fn an_unchanged_text_changes_no_byte() {
    for file in [
        docx(RUNS),
        hwpx(r#"<hp:p><hp:run charPrIDRef="1"><hp:t>글</hp:t></hp:run></hp:p>"#),
    ] {
        assert_eq!(patch(&file, &text(&file).unwrap()).unwrap(), file);
    }
}

#[test]
fn a_change_stays_in_its_run() {
    assert_eq!(text(&docx(RUNS)).unwrap(), "가나**다 & 라**\t\n");
    let bold = "<w:t>다 &amp; 라</w:t>";
    check(
        docx(RUNS),
        "가나**다 < 라**\t",
        bold,
        r#"<w:t xml:space="preserve">다 &lt; 라</w:t>"#,
    );
    check(docx(RUNS), "가나**다 & 라**", "<w:tab/>", "");
}

#[test]
fn word_gets_tabs_and_breaks_as_elements() {
    let file = docx("<w:p><w:r><w:t>ab</w:t></w:r></w:p>");
    let new =
        r#"<w:t xml:space="preserve">a</w:t><w:tab/><w:t xml:space="preserve"></w:t><w:br/><w:t xml:space="preserve">b</w:t>"#;
    check(file, "a\t↵b", "<w:t>ab</w:t>", new);
}

#[test]
fn empty_paragraphs_can_be_filled() {
    let filled = r#"<w:p><w:r><w:t xml:space="preserve">x</w:t></w:r></w:p>"#;
    check(docx("<w:p/>"), "x", "<w:p/>", filled);
    let run = r#"<hp:run charPrIDRef="7"/><hp:linesegarray/>"#;
    let filled = r#"<hp:run charPrIDRef="7"><hp:t>x</hp:t></hp:run>"#;
    check(hwpx(&format!("<hp:p>{run}</hp:p>")), "x", run, filled);
}

#[test]
fn new_lines_look_like_the_line_above() {
    let file = docx(RUNS);
    let new = r#"</w:p><w:p><w:pPr><w:jc/></w:pPr><w:r><w:rPr><w:b/></w:rPr><w:t xml:space="preserve">새 줄</w:t></w:r></w:p><w:sectPr/>"#;
    check(file, "가나**다 & 라**\t\n**새 줄**", "</w:p><w:sectPr/>", new);

    let first =
        r#"<hp:p id="5" paraPrIDRef="3" styleIDRef="2" pageBreak="1"><hp:run charPrIDRef="4"><hp:t>가</hp:t></hp:run></hp:p>"#;
    let added = r#"<hp:p id="0" paraPrIDRef="3" styleIDRef="2" pageBreak="0" columnBreak="0" merged="0"><hp:run charPrIDRef="4"><hp:t>나</hp:t></hp:run></hp:p>"#;
    check(hwpx(first), "가\n나", first, &format!("{first}{added}"));
}

#[test]
fn lines_can_be_deleted_and_changed_together() {
    let p = |t: &str| format!("<w:p><w:r><w:t>{t}</w:t></w:r></w:p>");
    let file = docx(&["one", "two", "three", "four"].map(p).concat());
    let after = patch(&file, "one\nthree!\nfour\nfive\n").unwrap();
    assert_eq!(text(&after).unwrap(), "one\nthree!\nfour\nfive\n");
    assert!(!part(&after, DOCX).contains("two"));
}

#[test]
fn stored_line_positions_go_only_where_text_changed() {
    let p = |t: &str| format!(r#"<hp:p><hp:run charPrIDRef="0"><hp:t>{t}</hp:t></hp:run><hp:linesegarray/></hp:p>"#);
    let file = hwpx(&(p("a") + &p("b")));
    check(
        file,
        "a!\nb",
        "<hp:t>a</hp:t></hp:run><hp:linesegarray/>",
        "<hp:t>a!</hp:t></hp:run>",
    );
}

#[test]
fn objects_stay_where_they_are() {
    let body = "<w:p><w:r><w:t>a</w:t><w:drawing/></w:r></w:p><w:tbl><w:tr/></w:tbl><w:p><w:r><w:t>z</w:t></w:r></w:p>";
    let file = docx(body);
    assert_eq!(text(&file).unwrap(), "a⟦picture 1⟧\n⟦table 2⟧\n⟦end 2⟧\nz\n");
    let added = r#"<w:drawing/><w:t xml:space="preserve">b</w:t>"#;
    check(file.clone(), "a⟦picture 1⟧b\n⟦table 2⟧\n⟦end 2⟧\nz", "<w:drawing/>", added);
    for bad in [
        "a\n⟦table 2⟧\n⟦end 2⟧\nz",
        "a⟦picture 1⟧\nz",
        "a⟦picture 1⟧\n⟦table 2⟧\nz",
        "⟦table 2⟧\n⟦end 2⟧\na⟦picture 1⟧\nz",
        "a⟦picture 1⟧\n⟦table 2⟧ x\n⟦end 2⟧\nz",
        "a⟦picture 1⟧\n⟦table 2⟧\nx\n⟦end 2⟧\nz",
        "a⟦picture 1⟧\n⟦table 2⟧\n⟦end 2⟧\nz⟦picture 3⟧",
    ] {
        assert!(patch(&file, bad).is_err(), "{bad}");
    }
}

#[test]
fn hidden_settings_cannot_be_deleted() {
    let p = r#"<hp:p><hp:run charPrIDRef="0"><hp:t>b</hp:t></hp:run></hp:p>"#;
    let file = hwpx(&format!(
        r#"<hp:p><hp:run charPrIDRef="0"><hp:secPr/><hp:t>a</hp:t></hp:run></hp:p>{p}"#
    ));
    assert!(patch(&file, "b").is_ok_and(|f| part(&f, HWPX).contains("secPr")) || patch(&file, "b").is_err());
    let file = docx("<w:p><w:pPr><w:sectPr/></w:pPr><w:r><w:t>end</w:t></w:r></w:p><w:p><w:r><w:t>next one</w:t></w:r></w:p>");
    assert!(patch(&file, "next one").is_err());
    // A new line after the end of a section does not end another one.
    let after = patch(&file, "end\nnew\nnext one").unwrap();
    assert_eq!(part(&after, DOCX).matches("<w:sectPr/>").count(), 2);
}

#[test]
fn wrong_input_is_refused() {
    assert!(text(b"plain").is_err());
    assert!(text(&package("a.txt", "")).is_err());
    let file = docx(RUNS);
    assert!(patch(&file, "bell \u{7}").is_err());
    assert!(patch(&file, "⟦mine⟧").is_err());
}

fn word_cell(props: &str, text: &str) -> String {
    format!("<w:tc><w:tcPr>{props}</w:tcPr><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:tc>")
}

#[test]
fn word_cells_have_addresses() {
    let lower = "<w:tc><w:tcPr><w:vMerge/></w:tcPr><w:p/></w:tc>";
    let rows = [
        word_cell(r#"<w:vMerge w:val="restart"/>"#, "a") + &word_cell(r#"<w:gridSpan w:val="2"/>"#, "b") + &word_cell("", "c"),
        lower.to_string() + &word_cell("", "d") + "<w:tc><w:p/></w:tc>",
    ];
    let file = docx(&format!(
        "<w:tbl><w:tr>{}</w:tr><w:tr>{}</w:tr></w:tbl><w:p/>",
        rows[0], rows[1]
    ));
    let view = "⟦table 1⟧\n⟦1:A1⟧a\n⟦1:B1⟧b\n⟦1:D1⟧c\n⟦1:B2⟧d\n⟦1:C2⟧\n⟦end 1⟧\n\n";
    assert_eq!(text(&file).unwrap(), view);
    let new = r#"<w:p><w:r><w:t xml:space="preserve">새 글</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"#;
    check(
        file.clone(),
        &view.replace("C2⟧", "C2⟧새 글"),
        "<w:p/></w:tc></w:tr></w:tbl>",
        new,
    );
    // A new line stays in the cell, and one after the end stays outside.
    let in_cell = r#"d</w:t></w:r></w:p><w:p><w:r><w:t xml:space="preserve">e</w:t></w:r></w:p></w:tc>"#;
    check(
        file.clone(),
        &view.replace("⟧d\n", "⟧d\ne\n"),
        "d</w:t></w:r></w:p></w:tc>",
        in_cell,
    );
    let below = r#"</w:tbl><w:p><w:r><w:t xml:space="preserve">e</w:t></w:r></w:p>"#;
    check(file.clone(), &view.replace("⟦end 1⟧\n", "⟦end 1⟧\ne\n"), "</w:tbl>", below);
    // Cells cannot be deleted or swapped.
    assert!(patch(&file, &view.replace("⟦1:B1⟧b\n", "")).is_err());
    assert!(patch(&file, &view.replace("⟦1:B1⟧b\n⟦1:D1⟧c", "⟦1:D1⟧c\n⟦1:B1⟧b")).is_err());
}

#[test]
fn hancom_cells_and_nested_tables_can_be_edited() {
    let p = |inner: &str| format!(r#"<hp:p><hp:run charPrIDRef="0">{inner}</hp:run><hp:linesegarray/></hp:p>"#);
    let cell = |column: u32, inner: &str| {
        format!(r#"<hp:tc><hp:subList>{inner}</hp:subList><hp:cellAddr colAddr="{column}" rowAddr="0"/></hp:tc>"#)
    };
    let inner = p(&format!(
        "<hp:tbl><hp:tr>{}</hp:tr></hp:tbl>",
        cell(0, &p("<hp:t>deep</hp:t>"))
    ));
    let cells = cell(0, &p("<hp:t>x</hp:t>")) + &cell(27, &inner);
    let table = format!("<hp:t>앞</hp:t><hp:tbl><hp:tr>{cells}</hp:tr></hp:tbl>");
    let file = hwpx(&(p(&table) + &p("<hp:t>뒤</hp:t>")));
    let view = "앞⟦table 1⟧\n⟦1:A1⟧x\n⟦1:AB1⟧⟦table 2⟧\n⟦2:A1⟧deep\n⟦end 2⟧\n⟦end 1⟧\n뒤\n";
    assert_eq!(text(&file).unwrap(), view);
    let after = patch(&file, &view.replace("deep", "deeper")).unwrap();
    let (before, after) = (part(&file, HWPX), part(&after, HWPX));
    // The stored lines go for the cell, the cell around it and the paragraph of the outer table.
    assert_eq!(before.matches("linesegarray").count(), 5);
    assert_eq!(after.matches("linesegarray").count(), 2);
    assert_eq!(
        after.replace("<hp:linesegarray/>", ""),
        before.replace("<hp:linesegarray/>", "").replace("deep", "deeper")
    );
}

#[test]
fn many_scattered_changes_find_their_lines() {
    let p = |i: usize| format!("<w:p><w:r><w:t>line {i}</w:t></w:r></w:p>");
    let file = docx(&(0..5000).map(p).collect::<String>());
    let mut lines: Vec<String> = (0..5000).map(|i| format!("line {i}")).collect();
    lines[4990].push('!');
    lines.insert(2500, "new".into());
    lines.remove(3);
    let new = lines.join("\n") + "\n";
    assert_eq!(text(&patch(&file, &new).unwrap()).unwrap(), new);
}

/// A package with a second part that holds the styles.
fn styled(name: &str, xml: &str, styles: &str, look: &str) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(vec![]));
    for (name, content) in [(name, xml), (styles, look), ("other/part.bin", "keep me")] {
        zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(content.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn styled_docx(body: &str) -> Vec<u8> {
    let look = r#"<w:styles xmlns:w="w"><w:style w:type="paragraph" w:default="1" w:styleId="N"/>
        <w:style w:type="paragraph" w:styleId="H1"><w:name w:val="heading 1"/><w:pPr><w:outlineLvl w:val="0"/></w:pPr><w:rPr><w:b/></w:rPr></w:style>
        <w:style w:type="paragraph" w:styleId="H2"><w:name w:val="heading 2"/></w:style></w:styles>"#;
    styled(DOCX, &part(&docx(body), DOCX), "word/styles.xml", look)
}

fn styled_hwpx(body: &str) -> Vec<u8> {
    let look = r##"<hh:head xmlns:hh="hh"><hh:charProperties itemCnt="2"><hh:charPr id="0" height="1000"><hh:offset/><hh:underline/></hh:charPr><hh:charPr id="1" height="1600"><hh:offset/><hh:bold/></hh:charPr></hh:charProperties><hh:styles><hh:style id="0" name="바탕글" paraPrIDRef="3" charPrIDRef="0"/><hh:style id="1" name="개요 1" paraPrIDRef="4" charPrIDRef="1"/></hh:styles></hh:head>"##;
    styled(HWPX, &part(&hwpx(body), HWPX), "Contents/header.xml", look)
}

#[test]
fn word_headings_are_styles() {
    let p = |setting: &str| format!("<w:p>{setting}<w:r><w:t>제목</w:t></w:r></w:p>");
    let one = r#"<w:pPr><w:pStyle w:val="H1"/><w:jc/></w:pPr>"#;
    let two = r#"<w:pPr><w:pStyle w:val="H2"/><w:jc/></w:pPr>"#;
    // The style is bold, so its letters need no sign.
    assert_eq!(text(&styled_docx(&p(one))).unwrap(), "# 제목\n");
    check(styled_docx(&p(one)), "## 제목", one, two);
    check(styled_docx(&p(one)), "제목", one, "<w:pPr><w:jc/></w:pPr>");
    check(
        styled_docx(&p("")),
        "## 제목",
        "<w:p>",
        r#"<w:p><w:pPr><w:pStyle w:val="H2"/></w:pPr>"#,
    );
    // Without a style for it, the paragraph itself gets the level.
    check(
        docx(&p("")),
        "### 제목",
        "<w:p>",
        r#"<w:p><w:pPr><w:outlineLvl w:val="2"/></w:pPr>"#,
    );
    check(
        docx("<w:p/>"),
        "#",
        "<w:p/>",
        r#"<w:p><w:pPr><w:outlineLvl w:val="0"/></w:pPr></w:p>"#,
    );
    // Text after a heading is text.
    let after = patch(&styled_docx(&p(one)), "# 제목\n본문").unwrap();
    assert_eq!(text(&after).unwrap(), "# 제목\n본문\n");
    assert_eq!(part(&after, DOCX).matches("H1").count(), 1);
}

#[test]
fn bold_splits_word_runs() {
    let p = |runs: &str| format!("<w:p>{runs}</w:p>");
    let red = "<w:r><w:rPr><w:rFonts/><w:color/></w:rPr><w:t>가나다</w:t></w:r>";
    let whole = "<w:r><w:rPr><w:rFonts/><w:b/><w:color/></w:rPr><w:t>가나다</w:t></w:r>";
    check(docx(&p(red)), "**가나다**", red, whole);
    check(docx(&p(whole)), "가나다", whole, red);
    let split = r#"<w:r><w:rPr><w:rFonts/><w:color/></w:rPr><w:t xml:space="preserve">가</w:t></w:r><w:r><w:rPr><w:rFonts/><w:b/><w:color/></w:rPr><w:t xml:space="preserve">나</w:t></w:r><w:r><w:rPr><w:rFonts/><w:color/></w:rPr><w:t xml:space="preserve">다</w:t></w:r>"#;
    check(docx(&p(red)), "가**나**다", red, split);
}

#[test]
fn hancom_headings_and_bold_use_the_header() {
    let p = |style, para, char| {
        format!(
            r#"<hp:p styleIDRef="{style}" paraPrIDRef="{para}"><hp:run charPrIDRef="{char}"><hp:t>가나</hp:t></hp:run></hp:p>"#
        )
    };
    assert_eq!(text(&styled_hwpx(&p(1, 4, 1))).unwrap(), "# 가나\n");
    check(styled_hwpx(&p(0, 3, 0)), "# 가나", &p(0, 3, 0), &p(1, 4, 1));
    check(styled_hwpx(&p(1, 4, 1)), "가나", &p(1, 4, 1), &p(0, 3, 0));
    assert!(patch(&styled_hwpx(&p(0, 3, 0)), "## 가나").is_err());
    // Letters that are larger than those of the heading style keep their size.
    let large = |style, para| p(style, para, 2);
    let large_file = |xml: &str| {
        let extra = r#"<hh:charPr id="2" height="2000"><hh:offset/><hh:bold/></hh:charPr></hh:charProperties>"#;
        let file = styled_hwpx(xml);
        let look = part(&file, "Contents/header.xml").replace("</hh:charProperties>", extra);
        styled(HWPX, &part(&file, HWPX), "Contents/header.xml", &look)
    };
    check(large_file(&large(0, 3)), "# 가나", &large(0, 3), &large(1, 4));
    check(large_file(&large(1, 4)), "**가나**", &large(1, 4), &large(0, 3));

    let file = styled_hwpx(&(p(0, 3, 0) + &p(0, 3, 0)));
    let after = patch(&file, "가**나**\n**가나**").unwrap();
    assert_eq!(text(&after).unwrap(), "가**나**\n**가나**\n");
    let header = part(&after, "Contents/header.xml");
    // Both lines share one new setting, with bold where Hancom expects it.
    assert!(header.contains(r#"itemCnt="3""#));
    assert_eq!(
        header
            .matches(r#"<hh:charPr id="2" height="1000"><hh:offset/><hh:bold/><hh:underline/></hh:charPr>"#)
            .count(),
        1
    );
    assert!(part(&after, HWPX).contains(r#"<hp:run charPrIDRef="2"><hp:t>나</hp:t>"#));
    // Taking bold away again finds the old setting and leaves the header alone.
    let back = patch(&after, "가나\n가나").unwrap();
    assert_eq!(part(&back, "Contents/header.xml"), header);
}

#[test]
fn signs_in_the_text_are_not_formatting() {
    let file = docx("<w:p><w:r><w:t># 1</w:t></w:r></w:p><w:p><w:r><w:t>**주의** 2*3</w:t></w:r></w:p>");
    let view = text(&file).unwrap();
    assert_eq!(view, "\\# 1\n\\*\\*주의\\*\\* 2*3\n");
    assert_eq!(patch(&file, &view).unwrap(), file);
}

#[test]
fn old_files_are_edited_as_hwpx() {
    let old = include_bytes!("fixtures/plain.hwp");
    let view = text(old).unwrap();
    assert_eq!(view, "제목\n본문 one\n끝\n");
    assert!(patch(old, &view).unwrap_err().to_string().contains(".hwpx"));
    let (new, report) = munseo::convert(old, munseo::Format::Hwpx).unwrap();
    assert!(report.is_empty(), "{report}");
    assert_eq!(text(&new).unwrap(), view);
    let changed = patch(&new, "# 제목\n본문 **one**\n끝").unwrap();
    assert_eq!(text(&changed).unwrap(), "# 제목\n본문 **one**\n끝\n");
    assert!(munseo::convert(&new, munseo::Format::Hwpx).is_err());
}
