//! Headers, footers and page numbers.
//!
//! In HWP they are anchored in the text and hold from that page on. Word ties them to a section,
//! so a page break whose page changes them becomes a section break. A change behind a page turn
//! that only the layout makes has no fixed place in Word, and is reported.

use super::{breaks_page, escape, run_text, sect_pr, Writer, SPACER};
use crate::numbering;
use rhwp::model::{
    control::{AutoNumber, AutoNumberType, Control, PageNumberPos},
    document::{Document, Section},
    header_footer::HeaderFooterApply,
    paragraph::Paragraph,
    shape::ShapeObject,
    style::{BorderLineType, FillType},
};
use std::fmt::Write as _;

/// What the pages show: headers and footers for odd and even pages, and the page number.
#[derive(Clone, Copy, Default)]
struct Shown<'a> {
    header: [Option<&'a [Paragraph]>; 2],
    footer: [Option<&'a [Paragraph]>; 2],
    number: Option<&'a PageNumberPos>,
}

impl Shown<'_> {
    fn same(&self, other: &Self) -> bool {
        let same = |a: Option<&[Paragraph]>, b: Option<&[Paragraph]>| a.map(<[_]>::as_ptr) == b.map(<[_]>::as_ptr);
        let number = |n: Option<&PageNumberPos>| {
            n.map(|n| (n.format, n.position, n.user_symbol, n.prefix_char, n.suffix_char, n.dash_char))
        };
        (0..2).all(|i| same(self.header[i], other.header[i]) && same(self.footer[i], other.footer[i]))
            && number(self.number) == number(other.number)
    }
}

/// What is left out on the first page of a Word section.
#[derive(Clone, Copy, Default)]
struct Hidden {
    header: bool,
    footer: bool,
    number: bool,
}

impl Hidden {
    fn any(self) -> bool {
        self.header || self.footer || self.number
    }
}

/// The state while the document is written, and the finished header and footer parts.
#[derive(Default)]
pub(super) struct Pages<'a> {
    shown: Shown<'a>,
    /// Changes that wait for the next page break.
    next: Vec<&'a Control>,
    hidden: Hidden,
    start: Option<u16>,
    /// Whether odd and even pages differ anywhere in the document.
    pub facing: bool,
    /// Whether an earlier section had headers or footers that a later one would inherit.
    inherits: bool,
    rendered: Vec<(*const Paragraph, String)>,
    /// Kind (`header` or `footer`) and content.
    pub parts: Vec<(&'static str, String)>,
}

impl Pages<'_> {
    pub fn new(sections: &[Section]) -> Self {
        Self {
            facing: facing(sections),
            ..Default::default()
        }
    }
}

/// Paragraphs that begin one page of the original, with the controls that change the pages.
struct Page<'a> {
    paragraphs: &'a [Paragraph],
    kind: Start,
    changes: Vec<&'a Control>,
    /// Number of the page, if a restart on the next one has to begin here.
    start: Option<u16>,
}

#[derive(Clone, Copy, PartialEq)]
enum Start {
    /// Page break in the text.
    Break,
    /// The layout turned the page before the first paragraph.
    Turn,
    /// The layout turned the page inside a paragraph, where Word can take no break.
    Inside,
}

fn pages<'a>(doc: &Document, paragraphs: &'a [Paragraph]) -> Vec<Page<'a>> {
    let mut out: Vec<Page> = Vec::new();
    let (mut from, mut kind, mut last, mut columns) = (0, Start::Break, 0, false);
    let mut changes = vec![];
    for (i, p) in paragraphs.iter().enumerate() {
        for c in &p.controls {
            if let Control::ColumnDef(c) = c {
                columns = c.column_count > 1;
            }
        }
        // The stored lines know their height on the page: it falls when the page turns, or the column.
        let first = p.line_segs.first().map_or(last, |l| l.vertical_pos);
        let start = match () {
            () if breaks_page(doc, p) => Some(Start::Break),
            () if first < last => Some(if columns { Start::Inside } else { Start::Turn }),
            () => None,
        };
        if let Some(start) = start.filter(|_| i > 0) {
            out.push(Page {
                paragraphs: &paragraphs[from..i],
                kind,
                changes: std::mem::take(&mut changes),
                start: None,
            });
            (from, kind) = (i, start);
        }
        collect(p, &mut |c| changes.push(c));
        last = first;
        for (n, line) in p.line_segs.iter().enumerate() {
            // Two lines at the same height are parts of one line, unless they start at the same place.
            let level = n > 0 && line.vertical_pos == last && line.column_start == p.line_segs[n - 1].column_start;
            if line.vertical_pos < last || level {
                out.push(Page {
                    paragraphs: &paragraphs[from..=i],
                    kind,
                    changes: std::mem::take(&mut changes),
                    start: None,
                });
                (from, kind) = (i + 1, Start::Inside);
            }
            last = line.vertical_pos;
        }
    }
    out.push(Page {
        paragraphs: &paragraphs[from..],
        kind,
        changes,
        start: None,
    });
    out
}

/// Visit the page controls of a paragraph, also inside tables and text boxes.
fn collect<'a>(p: &'a Paragraph, visit: &mut dyn FnMut(&'a Control)) {
    for c in &p.controls {
        match c {
            Control::Header(_) | Control::Footer(_) | Control::PageNumberPos(_) | Control::PageHide(_) => visit(c),
            Control::NewNumber(n) if n.number_type == AutoNumberType::Page => visit(c),
            Control::Table(t) => t.cells.iter().flat_map(|c| &c.paragraphs).for_each(|p| collect(p, visit)),
            Control::Shape(s) => collect_shape(s, visit),
            _ => {}
        }
    }
}

fn collect_shape<'a>(s: &'a ShapeObject, visit: &mut dyn FnMut(&'a Control)) {
    if let ShapeObject::Group(g) = s {
        g.children.iter().for_each(|s| collect_shape(s, visit));
    } else if let Some(b) = s.drawing().and_then(|d| d.text_box.as_ref()) {
        b.paragraphs.iter().for_each(|p| collect(p, visit));
    }
}

/// Whether any page setting tells odd pages from even ones.
fn facing(sections: &[Section]) -> bool {
    let mut found = false;
    for p in sections.iter().flat_map(|s| &s.paragraphs) {
        collect(p, &mut |c| {
            found |= match c {
                Control::Header(h) => h.apply_to != HeaderFooterApply::Both,
                Control::Footer(f) => f.apply_to != HeaderFooterApply::Both,
                Control::PageNumberPos(n) => n.position >= 7,
                _ => false,
            }
        });
    }
    found
}

impl<'a> Writer<'a> {
    /// Write a section's text. Ends with the `sectPr` of its last page setup, not yet placed.
    pub(super) fn section(&mut self, body: &mut String, section: &'a Section) -> String {
        let def = &section.section_def;
        if def.master_pages.iter().any(|m| {
            m.paragraphs
                .iter()
                .any(|p| !p.controls.is_empty() || !p.text.trim().is_empty())
        }) {
            self.report.lost("master page dropped");
        }
        let fill = (def.page_border_fill.border_fill_id as usize).wrapping_sub(1);
        if self
            .doc
            .doc_info
            .border_fills
            .get(fill)
            .is_some_and(|b| b.fill.fill_type != FillType::None || b.borders.iter().any(|b| b.line_type != BorderLineType::None))
        {
            self.report.lost("page border or background dropped");
        }
        if def.page_num == 0 && def.page_num_type != 0 {
            self.report.lost("page number restart dropped");
        }
        let mut pages = pages(self.doc, &section.paragraphs);
        for i in 1..pages.len() {
            // Word cannot restart inside a paragraph, but it can on the page before if that hides its number.
            let hides = |c: &&Control| matches!(c, Control::PageHide(h) if h.hide_page_num);
            if pages[i].kind == Start::Inside && pages[i - 1].kind != Start::Inside && pages[i - 1].changes.iter().any(hides) {
                let restart = |c: &&Control| matches!(c, Control::NewNumber(n) if n.number > 0);
                if let Some(at) = pages[i].changes.iter().position(restart) {
                    if let Control::NewNumber(n) = pages[i].changes.remove(at) {
                        pages[i - 1].start = Some(n.number - 1);
                    }
                }
            }
        }
        // Where the empty lines at the end of the page begin.
        let mut filler = None;
        for (i, page) in pages.into_iter().enumerate() {
            let mut shown = self.pages.shown;
            let mut hidden = Hidden::default();
            let mut start = page.start;
            if i == 0 {
                (hidden.header, hidden.footer) = (def.hide_header, def.hide_footer);
                start = start.or((def.page_num > 0).then_some(def.page_num));
            }
            for c in std::mem::take(&mut self.pages.next).into_iter().chain(page.changes) {
                match c {
                    Control::PageHide(h) => {
                        hidden.header |= h.hide_header;
                        hidden.footer |= h.hide_footer;
                        hidden.number |= h.hide_page_num;
                    }
                    Control::NewNumber(n) => start = Some(n.number),
                    c if page.kind == Start::Inside => {
                        let mut then = shown;
                        change(&mut then, c);
                        if !then.same(&shown) {
                            self.report.lost("header, footer or page number changes on a later page");
                            self.pages.next.push(c);
                        }
                    }
                    c => change(&mut shown, c),
                }
            }
            let mut begins = page.kind == Start::Break;
            if i == 0 {
                (self.pages.hidden, self.pages.start) = (hidden, start);
            } else if page.kind == Start::Inside {
                if hidden.any() {
                    self.report.lost("hidden header, footer or page number shown");
                }
                if start.is_some() {
                    self.report.lost("page number restart dropped");
                }
            } else if hidden.any() || start.is_some() || !shown.same(&self.pages.shown) {
                if page.kind == Start::Turn {
                    // Empty lines that pushed the text to the new page have done their work.
                    if let Some(at) = filler {
                        body.truncate(at);
                    }
                    self.report
                        .lost("page break added where headers, footers or page numbers change");
                }
                let sect = self.sect(section);
                body.push_str(&section_break(&sect));
                begins = false;
                (self.pages.hidden, self.pages.start) = (hidden, start);
            }
            self.pages.shown = shown;
            filler = None;
            for (n, p) in page.paragraphs.iter().enumerate() {
                let empty = p.controls.is_empty() && p.text.trim().is_empty();
                filler = filler.filter(|_| empty).or((empty && n > 0).then_some(body.len()));
                self.new_page = begins && i > 0 && n == 0;
                self.paragraph(body, p);
            }
        }
        self.sect(section)
    }

    /// The `sectPr` for the pages written so far.
    fn sect(&mut self, section: &Section) -> String {
        let Pages {
            shown,
            hidden,
            start,
            facing,
            ..
        } = self.pages;
        let mut refs = String::new();
        let any = shown.number.is_some_and(|n| n.position != 0) || shown.header.iter().chain(&shown.footer).any(Option::is_some);
        let mut title = "";
        if any || self.pages.inherits {
            self.pages.inherits = true;
            for kind in ["header", "footer"] {
                self.reference(&mut refs, kind, "default", 0, shown, Hidden::default());
                if facing {
                    self.reference(&mut refs, kind, "even", 1, shown, Hidden::default());
                }
                if hidden.any() {
                    if facing && start.is_none() {
                        self.report.lost("first page of a section treated as an odd page");
                    }
                    let side = start.map_or(0, |n| (n % 2 == 0) as usize);
                    self.reference(&mut refs, kind, "first", side, shown, hidden);
                    title = "<w:titlePg/>";
                }
            }
        }
        let mut number = String::new();
        if let Some(n) = shown.number.filter(|n| n.position != 0 && n.format != 0) {
            match numbering::word_number_format(n.format) {
                Some((name, _)) => _ = write!(number, r#" w:fmt="{name}""#),
                None => self.report.lost("page number format simplified"),
            }
        }
        if let Some(n) = start {
            let _ = write!(number, r#" w:start="{n}""#);
        }
        if !number.is_empty() {
            number = format!("<w:pgNumType{number}/>");
        }
        sect_pr(&section.section_def.page_def, &refs, &format!("{number}{title}"))
    }

    fn reference(&mut self, refs: &mut String, kind: &'static str, page: &str, side: usize, shown: Shown, hidden: Hidden) {
        let (paragraphs, hide, top) = match kind {
            "header" => (shown.header[side], hidden.header, true),
            _ => (shown.footer[side], hidden.footer, false),
        };
        let mut xml = match paragraphs {
            Some(ps) if !hide => self.band(ps),
            _ => String::new(),
        };
        if let Some(n) = shown.number.filter(|n| n.position != 0 && !hidden.number) {
            if matches!(n.position, 1..=3 | 7 | 9) == top {
                // An empty band only made room for the number.
                if !xml.contains("<w:t") && !xml.contains("<w:drawing") && !xml.contains("<w:fld") {
                    xml.clear();
                }
                xml.push_str(&self.page_number(n, side));
            }
        }
        if xml.is_empty() {
            xml.push_str("<w:p/>");
        } else if xml.ends_with("</w:tbl>") {
            xml.push_str(SPACER);
        }
        let parts = &mut self.pages.parts;
        let id = match parts.iter().position(|p| p.0 == kind && p.1 == xml) {
            Some(i) => i,
            None => {
                parts.push((kind, xml));
                parts.len() - 1
            }
        };
        let _ = write!(refs, r#"<w:{kind}Reference w:type="{page}" r:id="rPart{}"/>"#, id + 1);
    }

    /// The content of a header or footer, written once even if several sections use it.
    fn band(&mut self, paragraphs: &[Paragraph]) -> String {
        let key = paragraphs.as_ptr();
        if let Some((_, xml)) = self.pages.rendered.iter().find(|r| r.0 == key) {
            return xml.clone();
        }
        let width = std::mem::replace(&mut self.width, self.body);
        let mut xml = String::new();
        self.in_band = true;
        self.lists.enter();
        for p in paragraphs {
            self.paragraph(&mut xml, p);
        }
        self.lists.leave();
        self.in_band = false;
        self.width = width;
        self.pages.rendered.push((key, xml.clone()));
        xml
    }

    fn page_number(&self, n: &PageNumberPos, side: usize) -> String {
        let jc = match (n.position, side) {
            (1 | 4, _) | (7 | 8, 1) | (9 | 10, 0) => "left",
            (3 | 6, _) | (7 | 8, _) | (9 | 10, _) => "right",
            _ => "center",
        };
        // HWP uses the style named "쪽 번호" if there is one, else 10 pt 바탕.
        let info = &self.doc.doc_info;
        let style = info.styles.iter().find(|s| s.local_name.replace(' ', "") == "쪽번호");
        let rpr = style.and_then(|s| self.char_shape(s.char_shape_id as u32)).map_or_else(
            || r#"<w:rPr><w:rFonts w:ascii="바탕" w:hAnsi="바탕" w:eastAsia="바탕"/><w:sz w:val="20"/></w:rPr>"#.into(),
            |c| self.run_props(c),
        );
        let given = |c: char| (c != '\0').then_some(c);
        let (mut before, mut after) = (vec![], vec![]);
        if let Some(dash) = given(n.dash_char) {
            before.extend([dash, ' ']);
            after.extend([' ', dash]);
        }
        before.extend(given(n.prefix_char));
        after.splice(0..0, given(n.suffix_char));
        let run = |text: &[char]| match text {
            [] => String::new(),
            _ => format!("<w:r>{rpr}{}</w:r>", run_text(text)),
        };
        format!(
            r#"<w:p><w:pPr><w:spacing w:before="0" w:after="0"/><w:jc w:val="{jc}"/></w:pPr>{}{}{}</w:p>"#,
            run(&before),
            field("PAGE", &rpr),
            run(&after)
        )
    }

    /// A page number or page count that stands inside the text.
    pub(super) fn page_field(&mut self, runs: &mut String, rpr: &str, n: &AutoNumber) {
        let name = match n.number_type {
            AutoNumberType::TotalPage => "NUMPAGES",
            _ => "PAGE",
        };
        let format = match numbering::word_number_format(n.format).map(|f| f.0) {
            Some("decimal") => "Arabic",
            Some("upperRoman") => "ROMAN",
            Some("lowerRoman") => "roman",
            Some("upperLetter") => "ALPHABETIC",
            Some("lowerLetter") => "alphabetic",
            Some("ganada") => "GANADA",
            Some("chosung") => "CHOSUNG",
            Some("decimalEnclosedCircle") => "CIRCLENUM",
            _ => {
                self.report.lost("page number format simplified");
                "Arabic"
            }
        };
        for (c, field) in [
            (n.prefix_char, None),
            ('\0', Some(field(&format!(r"{name} \* {format}"), rpr))),
            (n.suffix_char, None),
        ] {
            match field {
                Some(f) => runs.push_str(&f),
                None if c != '\0' => _ = write!(runs, "<w:r>{rpr}{}</w:r>", run_text(&[c])),
                None => {}
            }
        }
    }
}

/// Apply a header, footer or page number.
fn change<'a>(shown: &mut Shown<'a>, c: &'a Control) {
    let sides = |apply| match apply {
        HeaderFooterApply::Both => 0..2,
        HeaderFooterApply::Odd => 0..1,
        HeaderFooterApply::Even => 1..2,
    };
    match c {
        Control::Header(h) => shown.header[sides(h.apply_to)].fill(Some(&h.paragraphs)),
        Control::Footer(f) => shown.footer[sides(f.apply_to)].fill(Some(&f.paragraphs)),
        Control::PageNumberPos(n) => shown.number = Some(n),
        _ => {}
    }
}

/// A paragraph too small to see that ends a section.
pub(super) fn section_break(sect: &str) -> String {
    format!(r#"<w:p><w:pPr><w:spacing w:before="0" w:after="0" w:line="20" w:lineRule="exact"/>{sect}</w:pPr></w:p>"#)
}

fn field(code: &str, rpr: &str) -> String {
    format!(
        r#"<w:fldSimple w:instr=" {} "><w:r>{rpr}<w:t>1</w:t></w:r></w:fldSimple>"#,
        escape(code)
    )
}
