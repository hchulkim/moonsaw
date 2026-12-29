//! DOCX output: maps the rhwp document model to WordprocessingML.
//!
//! Units: HWP uses 1/7200 inch, Word uses twips (1/1440 inch), so twips = hwp / 5.
//! Paragraph margins and spacing are stored doubled in HWP, so those use / 10.

use crate::numbering::{self, Lists, Marker, AUTO_INDENT};
use crate::{Report, Result};
use rhwp::model::{
    control::{AutoNumber, AutoNumberType, Control},
    document::Document,
    image::{ImageEffect, Picture},
    paragraph::{ColumnBreakType, Paragraph},
    shape::{Caption, CaptionDirection, CommonObjAttr, HorzAlign, HorzRelTo, ShapeObject, TextWrap, VertAlign, VertRelTo},
    style::{
        Alignment, BorderLine, BorderLineType, CharShape, Fill, FillType, HeadType, LineSpacingType, ParaShape, UnderlineType,
    },
    table::{Cell, Table, VerticalAlign},
    Padding,
};
use rhwp::renderer::layout::map_pua_bullet_char;
use rhwp::renderer::pua_oldhangul::map_pua_old_hangul;
use rhwp::renderer::{format_number, NumberFormat};
use std::fmt::Write as _;
use std::io::{Cursor, Write as _};
use zip::{write::SimpleFileOptions, ZipWriter};

mod pages;
use pages::Pages;

const NS: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture""#;
const XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#;
const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

pub fn write(doc: &Document) -> Result<(Vec<u8>, Report)> {
    let mut w = Writer {
        doc,
        report: Report::default(),
        notes: vec![],
        images: vec![],
        in_note: false,
        in_band: false,
        trim: 0,
        new_page: false,
        pages: Pages::new(&doc.sections),
        lists: Lists::default(),
        outline_id: 0,
        body: 0,
        width: 0,
    };
    let mut body = String::new();
    let last = doc.sections.len().saturating_sub(1);
    for (i, section) in doc.sections.iter().enumerate() {
        w.body = body_width(&section.section_def.page_def);
        w.width = w.body;
        w.outline_id = section.section_def.outline_numbering_id;
        let sect = w.section(&mut body, section);
        if i == last {
            // Word would add a full line below a table at the very end.
            if body.ends_with("</w:tbl>") {
                body.push_str(SPACER);
            }
            body.push_str(&sect);
        } else {
            body.push_str(&pages::section_break(&sect));
        }
    }
    let bytes = w.package(&body)?;
    Ok((bytes, w.report))
}

struct Image {
    ext: &'static str,
    data: Vec<u8>,
}

struct Writer<'a> {
    doc: &'a Document,
    report: Report,
    notes: Vec<String>,
    images: Vec<Image>,
    in_note: bool,
    in_band: bool,
    /// Twips to take off the next paragraph's height.
    trim: i32,
    /// The next paragraph begins a page.
    new_page: bool,
    pages: Pages<'a>,
    lists: Lists,
    /// The section's numbering for outline paragraphs that name none.
    outline_id: u16,
    /// Text width between the page margins, and of the column or cell being written, in twips.
    body: i32,
    width: i32,
}

/// A paragraph's bullet or number and where it puts the text, in twips from the left margin.
struct Head {
    marker: Marker,
    /// Start of the marker.
    marker_at: i32,
    /// Start of the first line's text.
    text_at: i32,
    /// Start of the later lines.
    rest_at: i32,
    /// Estimated end of a marker too wide for its space.
    wide_to: Option<i32>,
}

impl Writer<'_> {
    /// Write one HWP paragraph. Tables and text boxes are blocks in Word, so
    /// they split the paragraph at the position where HWP anchored them.
    fn paragraph(&mut self, out: &mut String, p: &Paragraph) {
        for c in &p.controls {
            if let Control::ColumnDef(c) = c {
                self.width = column_width(c, self.body);
            }
        }
        let head = self.head(p);
        let mut ppr = self.para_props(p, head.as_ref(), true);
        let mut positions = p.control_text_positions();
        let chars: Vec<char> = p.text.chars().collect();
        let size = Self::shape_id_at(p, 0)
            .and_then(|id| self.char_shape(id))
            .map_or(1000, |c| c.base_size);
        for (pos, c) in positions.iter_mut().zip(&p.controls) {
            // A table placed lower than the first line stands below the text.
            if matches!(c, Control::Table(t) if between_lines(&t.common) && t.common.vertical_offset as i32 >= size / 2) {
                *pos = chars.len();
            }
        }
        let mut runs = String::new();
        let mut wrote_block = false;
        let mut at = 0;
        // Spaces that only set tables apart would become lines of their own.
        let mut has_ink = false;

        // Before a number the break has to be a paragraph property, or the number stays behind.
        if head.is_none() && self.new_page {
            runs.push_str(r#"<w:r><w:br w:type="page"/></w:r>"#);
            has_ink = true;
        }
        self.new_page = false;
        if let Some(Marker::Plain(text)) = head.as_ref().map(|h| &h.marker) {
            self.report.lost("automatic number written as plain text");
            has_ink = true;
            let gap = if tabbed(self.shape_of(p)) { "\t" } else { " " };
            let text: Vec<char> = text.chars().chain(gap.chars()).collect();
            let _ = write!(runs, "<w:r>{}{}</w:r>", self.run_props_at(p, 0), run_text(&text));
        }
        let mut numbered = head.as_ref().is_some_and(|h| h.marker != Marker::Empty);
        let mut order: Vec<usize> = (0..p.controls.len()).collect();
        order.sort_by_key(|&i| positions.get(i).copied().unwrap_or(0));
        let mut k = 0;
        while k < order.len() {
            let i = order[k];
            let pos = positions.get(i).copied().unwrap_or(0).min(chars.len()).max(at);
            self.text(&mut runs, p, &chars, at, pos);
            has_ink |= !is_blank(&chars[at..pos]);
            at = pos;
            let row = self.tables_in_line(p, &chars, &positions, &order[k..]);
            k += row.len().max(1);
            let before = runs.len();
            let mut block = String::new();
            match &p.controls[i] {
                Control::Table(_) if row.len() > 1 => {
                    self.table_row(&mut block, &row, table_jc(self.shape_of(p)));
                    at = positions[order[k - 1]].min(chars.len());
                }
                Control::Table(t) if t.common.treat_as_char => self.table(&mut block, t, table_jc(self.shape_of(p))),
                Control::AutoNumber(n) => {
                    if self.auto_number(&mut runs, p, pos, n) && chars.get(pos) == Some(&' ') {
                        at = pos + 1; // rhwp keeps a space where the number belongs
                    }
                }
                c => self.control(&mut runs, &mut block, c),
            }
            has_ink |= runs.len() > before;
            if !block.is_empty() {
                if !has_ink {
                    runs.clear();
                }
                if !runs.is_empty() || numbered {
                    let _ = write!(out, "<w:p>{ppr}{runs}</w:p>");
                    runs.clear();
                    // Only the first piece of a split paragraph carries the number.
                    if head.is_some() {
                        ppr = self.para_props(p, head.as_ref(), false);
                    }
                    numbered = false;
                }
                // Word merges two tables that touch, so keep a tiny paragraph between them.
                if out.ends_with("</w:tbl>") && block.starts_with("<w:tbl>") {
                    out.push_str(SPACER);
                }
                out.push_str(&block);
                wrote_block = true;
                has_ink = false;
            }
        }
        self.text(&mut runs, p, &chars, at, chars.len());
        has_ink |= !is_blank(&chars[at..]);
        if has_ink || !wrote_block {
            let _ = write!(out, "<w:p>{ppr}{runs}</w:p>");
        }
    }

    /// The tables that stand next to each other in one line, starting with the first control.
    fn tables_in_line<'p>(
        &self,
        p: &'p Paragraph,
        chars: &[char],
        positions: &[usize],
        order: &[usize],
    ) -> Vec<(&'p Table, i32)> {
        let mut row: Vec<(&Table, i32)> = vec![];
        let (mut total, mut end) = (0, 0);
        for &i in order {
            let Control::Table(t) = &p.controls[i] else { break };
            let pos = positions.get(i).copied().unwrap_or(0).min(chars.len()).max(end);
            if !t.common.treat_as_char || t.caption.is_some() || !row.is_empty() && !is_blank(&chars[end..pos]) {
                break;
            }
            let size = Self::shape_id_at(p, pos)
                .and_then(|id| self.char_shape(id))
                .map_or(1000, |c| c.base_size);
            let gap = if row.is_empty() { 0 } else { (pos - end) as i32 * size / 10 };
            let width = t.common.width as i32 / 5;
            // Allow a little over the line, as HWP squeezes spaces to fit.
            if total + gap + width > self.width * 102 / 100 {
                break;
            }
            total += gap + width;
            end = pos;
            row.push((t, gap));
        }
        row
    }

    /// Word stacks tables, so tables in one line go into an invisible one-row table.
    fn table_row(&mut self, out: &mut String, row: &[(&Table, i32)], jc: &str) {
        let widths: Vec<i32> = (0..row.len())
            .map(|i| row[i].0.common.width as i32 / 5 + row.get(i + 1).map_or(0, |next| next.1))
            .collect();
        let _ = write!(
            out,
            r#"<w:tbl><w:tblPr><w:tblW w:w="{}" w:type="dxa"/><w:jc w:val="{jc}"/><w:tblLayout w:type="fixed"/><w:tblCellMar><w:left w:w="0" w:type="dxa"/><w:right w:w="0" w:type="dxa"/></w:tblCellMar></w:tblPr><w:tblGrid>"#,
            widths.iter().sum::<i32>()
        );
        for w in &widths {
            let _ = write!(out, r#"<w:gridCol w:w="{w}"/>"#);
        }
        out.push_str("</w:tblGrid><w:tr>");
        for ((t, _), w) in row.iter().zip(&widths) {
            let _ = write!(out, r#"<w:tc><w:tcPr><w:tcW w:w="{w}" w:type="dxa"/></w:tcPr>"#);
            self.table(out, t, "left");
            let _ = write!(out, "{SPACER}</w:tc>");
        }
        out.push_str("</w:tr></w:tbl>");
    }

    /// The one colour that stands for a fill, as Word cells and paragraphs only take one.
    fn fill_color(&mut self, fill: &Fill, text: Option<&Paragraph>) -> Option<String> {
        if let Some(g) = &fill.gradient {
            self.report.lost("gradient background written as one colour");
            // Light text needs the dark end of the gradient to stay readable.
            let sum = |c: u32| (c & 0xFF) + (c >> 8 & 0xFF) + (c >> 16 & 0xFF);
            let shape = text.and_then(|p| Self::shape_id_at(p, 0)).and_then(|id| self.char_shape(id));
            if shape.is_some_and(|c| c.text_color <= 0xFF_FFFF && sum(c.text_color) > 3 * 0x80) {
                return g.colors.iter().min_by_key(|&&c| sum(c)).map(|&c| color(c));
            }
            let n = g.colors.len().max(1) as u32;
            let mean = |shift: u32| g.colors.iter().map(|c| c >> shift & 0xFF).sum::<u32>() / n;
            return Some(color(mean(0) | mean(8) << 8 | mean(16) << 16));
        }
        if fill.image.is_some() {
            self.report.lost("background picture dropped");
        }
        let solid = fill.solid.as_ref()?;
        if (0..=5).contains(&solid.pattern_type) {
            self.report.lost("background pattern dropped");
        }
        (solid.background_color <= 0xFF_FFFF).then(|| color(solid.background_color))
    }

    /// Tab stops of the paragraph in twips from the margin: position, kind, leader.
    fn tab_stops(&self, p: &Paragraph, ps: &ParaShape) -> Vec<(i32, &'static str, &'static str)> {
        let Some(def) = self.doc.doc_info.tab_defs.get(ps.tab_def_id as usize) else {
            return vec![];
        };
        if !p.text.contains('\t') {
            return vec![];
        }
        let leader = |fill: u8| match fill {
            0 => "none",
            1 => "underscore",
            2 => "hyphen",
            _ => "dot",
        };
        // Stored doubled, like margins.
        let mut stops: Vec<_> = def
            .tabs
            .iter()
            .map(|t| {
                let kind = match t.tab_type {
                    1 => "right",
                    2 => "center",
                    3 => "decimal",
                    _ => "left",
                };
                // HWP pulls a right stop beyond the line back to its end.
                let last = if kind == "right" {
                    self.width - ps.margin_right / 10
                } else {
                    self.width
                };
                ((t.position as i32 / 10).min(last), kind, leader(t.fill_type))
            })
            .collect();
        if def.auto_tab_right {
            // The definition has no leader for this stop; the tab character itself does.
            let fill = p.tab_extended.last().map_or(0, |t| t[2] as u8);
            stops.push((self.width - ps.margin_right / 10, "right", leader(fill)));
        }
        stops
    }

    fn caption(&mut self, block: &mut String, caption: &Option<Caption>) {
        if let Some(c) = caption {
            if c.direction != CaptionDirection::Bottom {
                self.report.lost("caption moved below its picture or drawing");
            }
            for p in &c.paragraphs {
                self.paragraph(block, p);
            }
        }
    }

    fn shape_of(&self, p: &Paragraph) -> Option<&ParaShape> {
        self.doc.doc_info.para_shapes.get(p.para_shape_id as usize)
    }

    fn char_shape(&self, id: u32) -> Option<&CharShape> {
        self.doc.doc_info.char_shapes.get(id as usize)
    }

    /// Count this paragraph if it has a bullet or number, and work out its indents.
    fn head(&mut self, p: &Paragraph) -> Option<Head> {
        let doc = self.doc;
        let ps = doc.doc_info.para_shapes.get(p.para_shape_id as usize)?;
        let tabbed = tabbed(Some(ps));
        // HWP sizes a marker like the end of the paragraph unless it names a character shape.
        let end = p.char_shapes.last();
        let end = end.and_then(|s| doc.doc_info.char_shapes.get(s.char_shape_id as usize));
        let (marker, attr, adjust, distance, shape, reserved) = match ps.head_type {
            HeadType::None => return None,
            HeadType::Bullet => {
                let def = doc.doc_info.bullets.get((ps.numbering_id as usize).wrapping_sub(1));
                let (symbol, attr, adjust, distance, shape) = match def {
                    Some(b) => (b.bullet_char, b.attr, b.width_adjust, b.text_distance, b.char_shape_id),
                    None if ps.numbering_id == 0 => ('●', AUTO_INDENT, 0, 50, u32::MAX),
                    None => {
                        self.report.lost("bullet character dropped");
                        return None;
                    }
                };
                let symbol = if def.is_some_and(|b| b.image_bullet > 0) {
                    self.report.lost("picture bullet replaced by ●");
                    '●'
                } else {
                    match map_pua_bullet_char(symbol) {
                        '\u{FFFF}' | '\0' => {
                            self.report.lost("bullet character dropped");
                            return None;
                        }
                        '\u{AD}' => '-', // HWP draws a soft hyphen here
                        c => c,
                    }
                };
                if needs_font(symbol) {
                    self.report.lost("bullet symbol needs its original font");
                }
                // A bullet without its own shape takes the paragraph's, but never its bold.
                let rpr = match self.char_shape(shape) {
                    Some(c) => self.run_props(c),
                    None => r#"<w:rPr><w:b w:val="0"/></w:rPr>"#.into(),
                };
                let marker = self.lists.bullet(ps.numbering_id, ps.para_level, symbol, tabbed, &rpr);
                (marker, attr, adjust, distance, shape, symbol.to_string())
            }
            HeadType::Number | HeadType::Outline => {
                if only_anchors_table(p) {
                    return None; // HWP does not count these
                }
                let outline = ps.head_type == HeadType::Outline;
                let id = if outline && ps.numbering_id == 0 {
                    self.outline_id
                } else {
                    ps.numbering_id
                };
                let default;
                let def = match doc.doc_info.numberings.get((id as usize).wrapping_sub(1)) {
                    Some(def) => def,
                    None if outline => {
                        default = numbering::default_outline();
                        &default
                    }
                    None => {
                        self.report.lost("automatic paragraph number dropped");
                        return None;
                    }
                };
                let mut lists = std::mem::take(&mut self.lists);
                let marker = lists.number(def, id, ps.para_level, p.numbering_restart, tabbed, |shape| {
                    self.char_shape(shape).map_or(String::new(), |c| self.run_props(c))
                });
                self.lists = lists;
                let h = &def.heads[(ps.para_level as usize).min(def.heads.len() - 1)];
                let reserved = numbering::reference_text(def, ps.para_level);
                (marker, h.attr, h.width_adjust, h.text_distance, h.char_shape_id, reserved)
            }
        };
        let size = |c: Option<&CharShape>| c.map(|c| c.base_size).filter(|&s| s > 0);
        let em = size(self.char_shape(shape)).or(size(end)).unwrap_or(1000);
        // Attribute bit 2: use the marker's real width instead of a fixed cell per character.
        let width = if attr & (1 << 2) != 0 {
            natural_width(marker.text(), em)
        } else {
            reserved.chars().map(|c| if c.is_ascii() { em / 2 } else { em }).sum()
        };
        // Attribute bit 4: the distance is a length, not a percentage of the size.
        let distance = if attr & (1 << 4) != 0 {
            distance as i32
        } else {
            em * distance as i32 / 100
        };
        let room = (width + adjust as i32 + distance).max(0) / 5;
        let indent = ps.indent / 10;
        let (text_at, rest_at) = if attr & AUTO_INDENT != 0 {
            let text_at = room.max(indent);
            (text_at, text_at - indent)
        } else {
            (indent.max(0) + room, (-indent).max(0))
        };
        let marker_at = text_at - room;
        let needs = (natural_width(marker.text(), em) + em / 20) / 5;
        Some(Head {
            marker,
            marker_at,
            text_at,
            rest_at,
            wide_to: (needs > room).then_some(marker_at + needs + em / 50),
        })
    }

    /// Write a number that stands inside the text, as in "표 1". Returns whether it was handled.
    fn auto_number(&mut self, runs: &mut String, p: &Paragraph, pos: usize, n: &AutoNumber) -> bool {
        match n.number_type {
            AutoNumberType::Page | AutoNumberType::TotalPage => {
                let rpr = self.run_props_at(p, pos);
                self.page_field(runs, &rpr, n);
                return true;
            }
            // Word writes the number of a note itself.
            AutoNumberType::Footnote | AutoNumberType::Endnote if self.in_note => return true,
            _ => {}
        }
        self.report.lost("caption number written as plain text");
        let number = if n.format == 0x81 {
            n.user_symbol.to_string().repeat(n.assigned_number as usize)
        } else {
            format_number(n.assigned_number, NumberFormat::from_hwp_format(n.format))
        };
        // Unused decorations are NUL, which run_text leaves out.
        let text: Vec<char> = [n.prefix_char]
            .into_iter()
            .chain(number.chars())
            .chain([n.suffix_char])
            .collect();
        let _ = write!(runs, "<w:r>{}{}</w:r>", self.run_props_at(p, pos), run_text(&text));
        true
    }

    fn shape_id_at(p: &Paragraph, i: usize) -> Option<u32> {
        let pos = p.char_offsets.get(i).copied().unwrap_or(i as u32);
        p.char_shapes
            .iter()
            .take_while(|s| s.start_pos <= pos)
            .last()
            .or(p.char_shapes.first())
            .map(|s| s.char_shape_id)
    }

    fn run_props_at(&self, p: &Paragraph, i: usize) -> String {
        Self::shape_id_at(p, i)
            .and_then(|id| self.char_shape(id))
            .map_or(String::new(), |c| self.run_props(c))
    }

    fn text(&mut self, out: &mut String, p: &Paragraph, chars: &[char], from: usize, to: usize) {
        let mut i = from;
        while i < to {
            let id = Self::shape_id_at(p, i);
            let mut end = i + 1;
            while end < to && Self::shape_id_at(p, end) == id {
                end += 1;
            }
            let rpr = self.run_props_at(p, i);
            if chars[i..end].iter().any(|&c| old_hangul(c)) {
                self.report.lost(OLD_HANGUL);
            }
            if chars[i..end].iter().any(|&c| needs_font(shown(c))) {
                self.report.lost("symbol needs its original font");
            }
            let _ = write!(out, "<w:r>{rpr}{}</w:r>", run_text(&chars[i..end]));
            i = end;
        }
    }

    fn control(&mut self, runs: &mut String, block: &mut String, c: &Control) {
        match c {
            Control::Table(t) => {
                if !matches!(t.common.text_wrap, TextWrap::TopAndBottom) {
                    self.report.lost("floating table placed in the text flow");
                }
                self.table(block, t, "left")
            }
            Control::Picture(pic) => {
                self.picture(runs, pic);
                self.caption(block, &pic.caption);
            }
            Control::Shape(s) => self.shape(runs, block, s),
            Control::Footnote(n) => self.note(runs, &n.paragraphs),
            Control::Endnote(n) => {
                self.report.lost("endnote written as a footnote");
                self.note(runs, &n.paragraphs);
            }
            // The section writer places these, unless they hide where HWP shows nothing sensible.
            Control::Header(_) | Control::Footer(_) | Control::PageNumberPos(_) if self.in_note || self.in_band => {
                self.report.lost("header or footer inside a note, header or footer dropped");
            }
            Control::Equation(_) => self.report.lost("equation dropped"),
            Control::Hyperlink(_) | Control::Field(_) => self.report.lost("link or field kept as plain text"),
            Control::Form(_) => self.report.lost("form control dropped"),
            Control::HiddenComment(_) => self.report.lost("hidden comment dropped"),
            // rhwp has already applied restarts to the numbers of captions.
            Control::NewNumber(n) if n.number_type == AutoNumberType::Page && (self.in_note || self.in_band) => {
                self.report.lost("page number restart dropped")
            }
            Control::Ruby(_) | Control::CharOverlap(_) => self.report.lost("ruby or overlapped text dropped"),
            Control::Unknown(_) => self.report.lost("unknown object dropped"),
            Control::ColumnDef(c) if c.column_count > 1 => self.report.lost("multi-column layout flattened"),
            // Page setup is handled per section; the rest carries no visible content.
            _ => {}
        }
    }

    fn note(&mut self, runs: &mut String, paragraphs: &[Paragraph]) {
        if self.in_note || self.in_band {
            self.report.lost("note inside a note, header or footer dropped");
            return;
        }
        self.in_note = true;
        self.lists.enter();
        let mut xml = String::new();
        for p in paragraphs {
            self.paragraph(&mut xml, p);
        }
        self.lists.leave();
        self.in_note = false;
        let mark = r#"<w:r><w:rPr><w:vertAlign w:val="superscript"/></w:rPr><w:footnoteRef/></w:r><w:r><w:t xml:space="preserve"> </w:t></w:r>"#;
        let xml = match xml.find("</w:pPr>") {
            Some(i) if xml.starts_with("<w:p>") => format!("{}{mark}{}", &xml[..i + 8], &xml[i + 8..]),
            _ => format!("<w:p>{mark}</w:p>{xml}"),
        };
        self.notes.push(xml);
        let _ = write!(
            runs,
            r#"<w:r><w:rPr><w:vertAlign w:val="superscript"/></w:rPr><w:footnoteReference w:id="{}"/></w:r>"#,
            self.notes.len()
        );
    }

    fn shape(&mut self, runs: &mut String, block: &mut String, s: &ShapeObject) {
        match s {
            ShapeObject::Picture(pic) => {
                self.picture(runs, pic);
                self.caption(block, &pic.caption);
            }
            ShapeObject::Group(g) => {
                self.report.lost("grouped drawing flattened");
                for child in &g.children {
                    self.shape(runs, block, child);
                }
            }
            ShapeObject::Chart(_) | ShapeObject::Ole(_) => self.report.lost("chart or embedded object dropped"),
            _ => {
                self.text_box(block, s);
                if let Some(d) = s.drawing() {
                    self.caption(block, &d.caption);
                }
            }
        }
    }

    fn text_box(&mut self, block: &mut String, s: &ShapeObject) {
        match s.drawing().and_then(|d| d.text_box.as_ref()) {
            Some(tb) => {
                self.report.lost("text box moved into the body text");
                self.lists.enter();
                for p in &tb.paragraphs {
                    self.paragraph(block, p);
                }
                self.lists.leave();
            }
            None => self.report.lost("drawing dropped"),
        }
    }

    fn picture(&mut self, runs: &mut String, pic: &Picture) {
        let id = pic.image_attr.bin_data_id;
        // Pictures point at a 1-based entry in the list, which names the stored stream.
        let stored = self
            .doc
            .doc_info
            .bin_data_list
            .get((id as usize).wrapping_sub(1))
            .map_or(id, |b| b.storage_id);
        let content = &self.doc.bin_data_content;
        let Some(bin) = content
            .iter()
            .find(|b| b.id == stored)
            .or_else(|| content.iter().find(|b| b.id == id))
        else {
            return self.report.lost("picture data missing");
        };
        let data = bin.data.load();
        let ext = match data[..] {
            [0x89, b'P', b'N', b'G', ..] => "png",
            [0xFF, 0xD8, ..] => "jpeg",
            [b'G', b'I', b'F', ..] => "gif",
            [b'B', b'M', ..] => "bmp",
            _ => return self.report.lost("picture in an unsupported format dropped"),
        };
        if self.in_note {
            return self.report.lost("picture inside a note dropped");
        }
        self.images.push(Image { ext, data });
        let n = self.images.len();
        // 914400 EMU per inch / 7200 HWP units per inch = 127.
        let (cx, cy) = (pic.common.width.max(1) as u64 * 127, pic.common.height.max(1) as u64 * 127);
        let mut effects = String::new();
        if pic.image_attr.effect == ImageEffect::GrayScale {
            effects.push_str("<a:grayscl/>");
        }
        let (bright, contrast) = (pic.image_attr.brightness as i32, pic.image_attr.contrast as i32);
        if bright != 0 || contrast != 0 {
            let _ = write!(
                effects,
                r#"<a:lum bright="{}" contrast="{}"/>"#,
                bright * 1000,
                contrast * 1000
            );
        }
        let graphic = format!(
            r#"<a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic><pic:nvPicPr><pic:cNvPr id="{n}" name="image{n}.{ext}"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="rImg{n}">{effects}</a:blip><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic>"#
        );
        let extent = format!(r#"<wp:extent cx="{cx}" cy="{cy}"/>"#);
        let name = format!(r#"<wp:docPr id="{n}" name="Picture {n}"/>"#);
        let _ = if pic.common.treat_as_char {
            write!(
                runs,
                "<w:r><w:drawing><wp:inline distT=\"0\" distB=\"0\" distL=\"0\" distR=\"0\">{extent}{name}{graphic}</wp:inline></w:drawing></w:r>"
            )
        } else {
            let (open, position, wrap) = anchor(&pic.common, n);
            write!(runs, "<w:r><w:drawing>{open}{position}{extent}{wrap}{name}<wp:cNvGraphicFramePr/>{graphic}</wp:anchor></w:drawing></w:r>")
        };
    }

    fn table(&mut self, out: &mut String, t: &Table, jc: &str) {
        let (rows, cols) = (t.row_count as usize, t.col_count as usize);
        // grid[r][c] = index of the cell covering that slot, including merged areas.
        let mut grid = vec![vec![None; cols]; rows];
        for (i, cell) in t.cells.iter().enumerate() {
            for row in grid.iter_mut().skip(cell.row as usize).take(cell.row_span.max(1) as usize) {
                for slot in row.iter_mut().skip(cell.col as usize).take(cell.col_span.max(1) as usize) {
                    *slot = Some(i);
                }
            }
        }
        let widths = column_widths(t, cols);
        if t.caption.is_some() {
            self.report.lost("table caption moved above the table");
        }
        if let Some(caption) = &t.caption {
            for p in &caption.paragraphs {
                self.paragraph(out, p);
            }
        }
        let _ = write!(
            out,
            r#"<w:tbl><w:tblPr><w:tblW w:w="{}" w:type="dxa"/><w:jc w:val="{jc}"/><w:tblLayout w:type="fixed"/>{NO_MARGIN}</w:tblPr><w:tblGrid>"#,
            widths.iter().sum::<u32>()
        );
        for w in &widths {
            let _ = write!(out, r#"<w:gridCol w:w="{w}"/>"#);
        }
        out.push_str("</w:tblGrid>");
        for (r, row) in grid.iter().enumerate() {
            let height = t
                .cells
                .iter()
                .filter(|c| c.row as usize == r && c.row_span <= 1)
                .map(|c| c.height / 5)
                .max()
                .unwrap_or(0);
            // Word adds the largest margins of a row to its height, HWP counts them in.
            let mut margins = (0, 0);
            for &i in row.iter().flatten() {
                let pad = padding(t, &t.cells[i]);
                margins.0 = margins.0.max(pad.top.max(0) as i32 / 5);
                margins.1 = margins.1.max(bottom_margin(&t.cells[i], pad) / 5);
            }
            let inside = height.saturating_sub((margins.0 + margins.1) as u32);
            let header = t.repeat_header && t.cells.iter().any(|c| c.row as usize == r && c.is_header);
            let _ = write!(
                out,
                r#"<w:tr><w:trPr><w:trHeight w:val="{inside}" w:hRule="atLeast"/>{}</w:trPr>"#,
                if header { "<w:tblHeader/>" } else { "" }
            );
            let mut c = 0;
            while c < cols {
                let Some(i) = row[c] else {
                    let _ = write!(
                        out,
                        r#"<w:tc><w:tcPr><w:tcW w:w="{}" w:type="dxa"/></w:tcPr>{SPACER}</w:tc>"#,
                        widths[c]
                    );
                    c += 1;
                    continue;
                };
                let end = (c..cols).find(|&k| row[k] != Some(i)).unwrap_or(cols);
                let cell = &t.cells[i];
                let height = if cell.row_span > 1 { cell.height } else { height * 5 };
                self.cell(
                    out,
                    t,
                    cell,
                    end - c,
                    (widths[c..end].iter().sum(), height),
                    r == cell.row as usize,
                );
                c = end;
            }
            out.push_str("</w:tr>");
        }
        out.push_str("</w:tbl>");
    }

    fn cell(&mut self, out: &mut String, t: &Table, cell: &Cell, span: usize, (width, height): (u32, u32), first_row: bool) {
        let _ = write!(out, r#"<w:tc><w:tcPr><w:tcW w:w="{width}" w:type="dxa"/>"#);
        if span > 1 {
            let _ = write!(out, r#"<w:gridSpan w:val="{span}"/>"#);
        }
        if cell.row_span > 1 {
            let _ = write!(
                out,
                r#"<w:vMerge w:val="{}"/>"#,
                if first_row { "restart" } else { "continue" }
            );
        }
        if let Some(bf) = self
            .doc
            .doc_info
            .border_fills
            .get((cell.border_fill_id as usize).wrapping_sub(1))
        {
            // HWP stores left, right, top, bottom. The Word schema wants top, left, bottom, right.
            out.push_str("<w:tcBorders>");
            for (name, i) in [("top", 2), ("left", 0), ("bottom", 3), ("right", 1)] {
                border(out, name, &bf.borders[i]);
            }
            out.push_str("</w:tcBorders>");
        }
        let fills = [cell.border_fill_id, t.border_fill_id];
        let fill = fills.iter().find_map(|&id| {
            let bf = self.doc.doc_info.border_fills.get((id as usize).wrapping_sub(1))?;
            (bf.fill.fill_type != FillType::None).then_some(&bf.fill)
        });
        if let Some(fill) = fill {
            if let Some(c) = self.fill_color(fill, cell.paragraphs.first()) {
                let _ = write!(out, r#"<w:shd w:val="clear" w:color="auto" w:fill="{c}"/>"#);
            }
        }
        let pad = padding(t, cell);
        let bottom = bottom_margin(cell, pad);
        let end = cell.paragraphs.last().and_then(|p| p.line_segs.last());
        let below = end.map_or(0, |l| l.line_spacing.max(0));
        // What still does not fit the row comes off the last paragraph.
        let needs = end.map_or(0, |l| l.vertical_pos + l.line_height + below + pad.top.max(0) as i32 + bottom);
        let trim = (needs - height as i32).clamp(0, below) / 5;
        out.push_str("<w:tcMar>");
        for (name, v) in [
            ("top", pad.top as i32),
            ("left", pad.left as i32),
            ("bottom", bottom),
            ("right", pad.right as i32),
        ] {
            let _ = write!(out, r#"<w:{name} w:w="{}" w:type="dxa"/>"#, v.max(0) / 5);
        }
        out.push_str("</w:tcMar>");
        let v = match cell.vertical_align {
            VerticalAlign::Top => "top",
            VerticalAlign::Center => "center",
            VerticalAlign::Bottom => "bottom",
        };
        let _ = write!(out, r#"<w:vAlign w:val="{v}"/></w:tcPr>"#);
        let mut inner = String::new();
        if first_row {
            let outer = self.width;
            self.width = width as i32 - (pad.left.max(0) + pad.right.max(0)) as i32 / 5;
            for (i, p) in cell.paragraphs.iter().enumerate() {
                self.trim = if i + 1 == cell.paragraphs.len() { trim } else { 0 };
                self.paragraph(&mut inner, p);
            }
            self.width = outer;
        }
        // A Word cell must end with a paragraph.
        if inner.is_empty() || inner.ends_with("</w:tbl>") {
            inner.push_str(SPACER);
        }
        out.push_str(&inner);
        out.push_str("</w:tc>");
    }

    /// `first` is false for the later pieces of a paragraph that a table splits.
    fn para_props(&mut self, p: &Paragraph, head: Option<&Head>, first: bool) -> String {
        let trim = std::mem::take(&mut self.trim);
        let mut s = String::from("<w:pPr>");
        if let Some(ps) = self.doc.doc_info.para_shapes.get(p.para_shape_id as usize) {
            if head.is_some() && first && self.new_page {
                s.push_str("<w:pageBreakBefore/>");
            }
            let mut stops = self.tab_stops(p, ps);
            if let Some(h) = head.filter(|_| first) {
                if let Marker::List { num_id, level, .. } = h.marker {
                    let _ = write!(
                        s,
                        r#"<w:numPr><w:ilvl w:val="{level}"/><w:numId w:val="{num_id}"/></w:numPr>"#
                    );
                }
                // The gap after the marker is a tab. Word stops by itself at the later lines' indent.
                if h.marker != Marker::Empty && tabbed(Some(ps)) {
                    let stop = (h.text_at != h.rest_at).then_some(h.text_at);
                    for at in stop.into_iter().chain(h.wide_to) {
                        stops.push((ps.margin_left / 10 + at, "left", "none"));
                    }
                }
            }
            if let Some(bf) = self
                .doc
                .doc_info
                .border_fills
                .get((ps.border_fill_id as usize).wrapping_sub(1))
            {
                if bf.borders.iter().any(|b| b.line_type != BorderLineType::None) {
                    s.push_str("<w:pBdr>");
                    for (name, i) in [("top", 2), ("left", 0), ("bottom", 3), ("right", 1)] {
                        border(&mut s, name, &bf.borders[i]);
                    }
                    s.push_str("</w:pBdr>");
                }
                if let Some(c) = self.fill_color(&bf.fill, Some(p)) {
                    let _ = write!(s, r#"<w:shd w:val="clear" w:color="auto" w:fill="{c}"/>"#);
                }
            }
            if !stops.is_empty() {
                stops.sort_unstable();
                stops.dedup_by_key(|stop| stop.0);
                s.push_str("<w:tabs>");
                for (at, kind, leader) in stops {
                    let _ = write!(s, r#"<w:tab w:val="{kind}" w:leader="{leader}" w:pos="{at}"/>"#);
                }
                s.push_str("</w:tabs>");
            }
            // Bit 7: lines may end inside a Korean word, HWP's usual setting. Word keeps words whole
            // unless told otherwise, and applies this to the Korean text only.
            if ps.attr1 >> 7 & 1 == 1 {
                s.push_str(r#"<w:wordWrap w:val="0"/>"#);
            }
            if ps.attr1 >> 5 & 3 != 0 && p.text.contains(|c: char| c.is_ascii_alphabetic()) {
                self.report.lost("Latin words kept whole at line ends");
            }
            let line = self.line_pitch(p, ps, trim);
            let _ = write!(
                s,
                r#"<w:spacing w:before="{}" w:after="{}" {line}/>"#,
                ps.spacing_before.max(0) / 10,
                (ps.spacing_after.max(0) / 10 - trim).max(0)
            );
            // In HWP a hanging indent moves the later lines right; Word needs that added to `left`.
            let indent = ps.indent / 10;
            let (start, rest) = match head {
                Some(h) if !first => (h.rest_at, h.rest_at),
                Some(h) if h.marker == Marker::Empty => (h.text_at, h.rest_at),
                Some(h) => (h.marker_at, h.rest_at),
                None => (indent.max(0), (-indent).max(0)),
            };
            let _ = write!(
                s,
                r#"<w:ind w:left="{}" w:right="{}" "#,
                ps.margin_left / 10 + rest,
                ps.margin_right / 10
            );
            let _ = if rest > start {
                write!(s, r#"w:hanging="{}"/>"#, rest - start)
            } else {
                write!(s, r#"w:firstLine="{}"/>"#, start - rest)
            };
            let jc = jc(Some(ps));
            let _ = write!(s, r#"<w:jc w:val="{jc}"/>"#);
            // Word formats a number like the paragraph mark, HWP like the end of the paragraph.
            if head.is_some() {
                s.push_str(&self.run_props_at(p, usize::MAX));
            }
        }
        s.push_str("</w:pPr>");
        s
    }

    /// The line spacing. HWP percentages are of the font size, Word's are of a height that each font
    /// defines for itself. A length gives the same lines whichever font Word ends up using.
    /// `trim` twips are taken off the whole paragraph.
    fn line_pitch(&self, p: &Paragraph, ps: &ParaShape, trim: i32) -> String {
        let shapes = p.char_shapes.iter().filter_map(|c| self.char_shape(c.char_shape_id));
        let size = shapes.map(|c| c.base_size).max().filter(|&s| s > 0).unwrap_or(1000) / 5;
        let spacing = ps.line_spacing.max(0);
        // A length cuts off what is higher than the line. Symbols about as high as the text fit.
        let tall = |o: &CommonObjAttr| o.treat_as_char && o.height as i32 / 5 > size * 11 / 10;
        let has_object = p.controls.iter().any(|c| match c {
            Control::Picture(pic) => tall(&pic.common),
            Control::Shape(s) => tall(s.common()),
            _ => false,
        });
        let pitch = match ps.line_spacing_type {
            LineSpacingType::Percent => size * spacing / 100,
            LineSpacingType::SpaceOnly => size + spacing / 10,
            LineSpacingType::Fixed => return format!(r#"w:line="{}" w:lineRule="exact""#, spacing / 10),
            LineSpacingType::Minimum => return format!(r#"w:line="{}" w:lineRule="atLeast""#, spacing / 10),
        };
        if has_object {
            return format!(r#"w:line="{pitch}" w:lineRule="atLeast""#);
        }
        // Lines in a smaller font are lower in HWP; the stored lines give the average.
        let lines = p.line_segs.len() as i32;
        let average = match lines {
            0 => pitch,
            n => p.line_segs.iter().map(|l| (l.line_height + l.line_spacing) / 5).sum::<i32>() / n,
        };
        let pitch = pitch.min(average) - trim / lines.max(1);
        format!(r#"w:line="{}" w:lineRule="exact""#, pitch.max(size.min(average)).max(20))
    }

    fn run_props(&self, c: &CharShape) -> String {
        let font = |lang: usize| {
            let faces = self.doc.doc_info.font_faces.get(lang)?;
            faces.get(c.font_ids[lang] as usize).map(|f| escape(&f.name))
        };
        let mut s = String::from("<w:rPr>");
        // Language slots: 0 = Hangul, 1 = Latin.
        if let (Some(ko), Some(en)) = (font(0), font(1)) {
            let _ = write!(s, r#"<w:rFonts w:ascii="{en}" w:hAnsi="{en}" w:eastAsia="{ko}"/>"#);
        }
        if c.bold {
            s.push_str("<w:b/>");
        }
        if c.italic {
            s.push_str("<w:i/>");
        }
        if c.strikethrough {
            s.push_str("<w:strike/>");
        }
        if c.text_color != 0 && c.text_color <= 0xFF_FFFF {
            let _ = write!(s, r#"<w:color w:val="{}"/>"#, color(c.text_color));
        }
        // Letter spacing is a percentage of the font size (1/100 pt); Word wants twips.
        if c.spacings[0] != 0 {
            let _ = write!(s, r#"<w:spacing w:val="{}"/>"#, c.base_size * c.spacings[0] as i32 / 500);
        }
        if c.ratios[0] != 100 && c.ratios[0] != 0 {
            let _ = write!(s, r#"<w:w w:val="{}"/>"#, c.ratios[0]);
        }
        // A size of 0 means "as the text around it".
        if c.base_size > 0 {
            let half_points = (c.base_size * c.relative_sizes[0].max(1) as i32 / 100 / 50).max(2);
            let _ = write!(s, r#"<w:sz w:val="{half_points}"/>"#);
        }
        if matches!(c.underline_type, UnderlineType::Bottom) {
            s.push_str(r#"<w:u w:val="single"/>"#);
        }
        if c.shade_color < 0xFF_FFFF {
            let _ = write!(
                s,
                r#"<w:shd w:val="clear" w:color="auto" w:fill="{}"/>"#,
                color(c.shade_color)
            );
        }
        if c.superscript || c.subscript {
            let _ = write!(
                s,
                r#"<w:vertAlign w:val="{}"/>"#,
                if c.superscript { "superscript" } else { "subscript" }
            );
        }
        s.push_str("</w:rPr>");
        s
    }

    fn package(&self, body: &str) -> Result<Vec<u8>> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let mut put = |name: &str, data: &[u8]| -> Result<()> {
            zip.start_file(name, SimpleFileOptions::default())?;
            zip.write_all(data)?;
            Ok(())
        };
        let lists = self.lists.xml();
        let list_type = match lists {
            Some(_) => {
                r#"<Override PartName="/word/numbering.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml"/>"#
            }
            None => "",
        };
        let mut part_types = String::new();
        for (i, (kind, _)) in self.pages.parts.iter().enumerate() {
            let _ = write!(
                part_types,
                r#"<Override PartName="/word/{kind}{}.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.{kind}+xml"/>"#,
                i + 1
            );
        }
        put("[Content_Types].xml", format!(r#"{XML}<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Default Extension="png" ContentType="image/png"/><Default Extension="jpeg" ContentType="image/jpeg"/><Default Extension="gif" ContentType="image/gif"/><Default Extension="bmp" ContentType="image/bmp"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/word/footnotes.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.footnotes+xml"/><Override PartName="/word/settings.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.settings+xml"/>{list_type}{part_types}</Types>"#).as_bytes())?;
        put("_rels/.rels", format!(r#"{XML}<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{REL}/officeDocument" Target="word/document.xml"/></Relationships>"#).as_bytes())?;
        put(
            "word/document.xml",
            format!("{XML}<w:document {NS}><w:body>{body}</w:body></w:document>").as_bytes(),
        )?;
        let mut notes = format!(
            r#"{XML}<w:footnotes {NS}><w:footnote w:type="separator" w:id="-1"><w:p><w:r><w:separator/></w:r></w:p></w:footnote><w:footnote w:type="continuationSeparator" w:id="0"><w:p><w:r><w:continuationSeparator/></w:r></w:p></w:footnote>"#
        );
        for (i, n) in self.notes.iter().enumerate() {
            let _ = write!(notes, r#"<w:footnote w:id="{}">{n}</w:footnote>"#, i + 1);
        }
        notes.push_str("</w:footnotes>");
        put("word/footnotes.xml", notes.as_bytes())?;
        let mut rels = format!(
            r#"{XML}<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rNotes" Type="{REL}/footnotes" Target="footnotes.xml"/><Relationship Id="rSettings" Type="{REL}/settings" Target="settings.xml"/>"#
        );
        let facing = if self.pages.facing { "<w:evenAndOddHeaders/>" } else { "" };
        // HWP puts default tab stops 40 pt apart.
        put(
            "word/settings.xml",
            format!(r#"{XML}<w:settings {NS}><w:defaultTabStop w:val="800"/>{facing}</w:settings>"#).as_bytes(),
        )?;
        if let Some(lists) = lists {
            let _ = write!(
                rels,
                r#"<Relationship Id="rLists" Type="{REL}/numbering" Target="numbering.xml"/>"#
            );
            let xml = format!("{XML}<w:numbering {NS}>{lists}</w:numbering>");
            put("word/numbering.xml", xml.as_bytes())?;
        }
        let image = |i: usize| {
            format!(
                r#"<Relationship Id="rImg{0}" Type="{REL}/image" Target="media/image{0}.{1}"/>"#,
                i + 1,
                self.images[i].ext
            )
        };
        for (i, (kind, xml)) in self.pages.parts.iter().enumerate() {
            let n = i + 1;
            let _ = write!(
                rels,
                r#"<Relationship Id="rPart{n}" Type="{REL}/{kind}" Target="{kind}{n}.xml"/>"#
            );
            let tag = if *kind == "header" { "hdr" } else { "ftr" };
            put(
                &format!("word/{kind}{n}.xml"),
                format!("{XML}<w:{tag} {NS}>{xml}</w:{tag}>").as_bytes(),
            )?;
            // A part finds its pictures through relationships of its own.
            let images: String = (0..self.images.len())
                .filter(|i| xml.contains(&format!(r#""rImg{}""#, i + 1)))
                .map(image)
                .collect();
            if !images.is_empty() {
                let xml = format!(
                    r#"{XML}<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{images}</Relationships>"#
                );
                put(&format!("word/_rels/{kind}{n}.xml.rels"), xml.as_bytes())?;
            }
        }
        for (i, img) in self.images.iter().enumerate() {
            rels.push_str(&image(i));
            put(&format!("word/media/image{}.{}", i + 1, img.ext), &img.data)?;
        }
        rels.push_str("</Relationships>");
        put("word/_rels/document.xml.rels", rels.as_bytes())?;
        Ok(zip.finish()?.into_inner())
    }
}

fn padding<'t>(t: &'t Table, cell: &'t Cell) -> &'t Padding {
    if cell.apply_inner_margin {
        &cell.padding
    } else {
        &t.padding
    }
}

/// HWP leaves out the space below a cell's last line, Word does not: let it use the margin.
fn bottom_margin(cell: &Cell, pad: &Padding) -> i32 {
    let end = cell.paragraphs.last().and_then(|p| p.line_segs.last());
    (pad.bottom.max(0) as i32 - end.map_or(0, |l| l.line_spacing.max(0))).max(0)
}

/// Word shifts a table left by its default cell margin; the cells name their own.
const NO_MARGIN: &str = r#"<w:tblCellMar><w:left w:w="0" w:type="dxa"/><w:right w:w="0" w:type="dxa"/></w:tblCellMar>"#;

const SPACER: &str = r#"<w:p><w:pPr><w:spacing w:before="0" w:after="0" w:line="20" w:lineRule="exact"/></w:pPr></w:p>"#;

/// Paragraph alignment in Word's terms.
fn jc(ps: Option<&ParaShape>) -> &'static str {
    match ps.map(|ps| ps.alignment) {
        Some(Alignment::Justify) => "both",
        Some(Alignment::Right) => "right",
        Some(Alignment::Center) => "center",
        Some(Alignment::Distribute | Alignment::Split) => "distribute",
        Some(Alignment::Left) | None => "left",
    }
}

/// Table alignment knows no justified text.
fn table_jc(ps: Option<&ParaShape>) -> &'static str {
    match jc(ps) {
        jc @ ("right" | "center") => jc,
        _ => "left",
    }
}

fn is_blank(chars: &[char]) -> bool {
    chars.iter().all(|c| c.is_whitespace() || c.is_control())
}

/// Hancom keeps many symbols at private code points; use the public one where there is one.
fn shown(c: char) -> char {
    map_pua_bullet_char(c)
}

/// Private code points show as boxes without the font they were made for.
/// Whether `c` belongs to an old Hangul syllable, which only some fonts can put together.
pub(crate) fn old_hangul(c: char) -> bool {
    matches!(c, '\u{1100}'..='\u{11FF}' | '\u{A960}'..='\u{A97F}' | '\u{D7B0}'..='\u{D7FF}') || map_pua_old_hangul(c).is_some()
}

pub(crate) const OLD_HANGUL: &str = "old Hangul comes apart without a font that supports it";

fn needs_font(c: char) -> bool {
    matches!(c as u32, 0xE000..=0xF8FF | 0xF0000..) && map_pua_old_hangul(c).is_none()
}

fn body_width(p: &rhwp::model::page::PageDef) -> i32 {
    let page = if p.landscape { p.width.max(p.height) } else { p.width };
    match page {
        0 => 9026,
        w => (w as i32 - (p.margin_left + p.margin_right + p.margin_gutter) as i32) / 5,
    }
}

/// Width of the first column in twips.
fn column_width(c: &rhwp::model::page::ColumnDef, body: i32) -> i32 {
    let n = c.column_count.max(1) as i32;
    match c.widths.first() {
        _ if n == 1 => body,
        Some(&w) if !c.same_width && c.proportional_widths => (body as i64 * w as u16 as i64 / 32768) as i32,
        Some(&w) if !c.same_width => w as i32 / 5,
        _ => (body - c.spacing as i32 / 5 * (n - 1)) / n,
    }
}

/// Whether a paragraph of the body text always begins a page, by a break or by its shape.
fn breaks_page(doc: &Document, p: &Paragraph) -> bool {
    let shape = doc.doc_info.para_shapes.get(p.para_shape_id as usize);
    matches!(p.column_type, ColumnBreakType::Page) && !p.page_break_synthesized || shape.is_some_and(|ps| ps.attr1 >> 19 & 1 == 1)
}

/// Tabs misbehave in centred text, so there a space separates marker and text.
fn tabbed(ps: Option<&ParaShape>) -> bool {
    ps.is_some_and(|ps| matches!(ps.alignment, Alignment::Justify | Alignment::Left))
}

/// An empty paragraph that only holds the anchor of a table standing between the lines.
fn only_anchors_table(p: &Paragraph) -> bool {
    p.text.trim().is_empty()
        && p.controls.iter().any(|c| match c {
            Control::Table(t) => between_lines(&t.common),
            _ => false,
        })
}

/// Whether an object stands between the lines, at a distance from its paragraph.
fn between_lines(o: &CommonObjAttr) -> bool {
    !o.treat_as_char && o.text_wrap == TextWrap::TopAndBottom && o.vert_rel_to == VertRelTo::Para
}

/// Rough width of a marker in a proportional font of size `em`.
fn natural_width(text: &str, em: i32) -> i32 {
    text.chars()
        .map(|c| match c {
            c if c.is_ascii_alphanumeric() => em * 55 / 100,
            c if c.is_ascii() => em * 35 / 100,
            _ => em,
        })
        .sum()
}

/// Column widths in twips. Single-column cells give exact widths; columns known
/// only through merged cells share what is left of the merged width.
fn column_widths(t: &Table, cols: usize) -> Vec<u32> {
    // Each cell tells how far apart two column edges are. Follow them from edge to edge.
    let mut edges: Vec<Option<i32>> = vec![None; cols + 1];
    edges[0] = Some(0);
    let span = |c: &Cell| (c.col as usize, c.col as usize + c.col_span.max(1) as usize);
    let mut cells: Vec<&Cell> = t.cells.iter().filter(|c| span(c).1 <= cols).collect();
    cells.sort_by_key(|c| c.col_span);
    loop {
        let known = edges.iter().flatten().count();
        for cell in &cells {
            let (from, to) = span(cell);
            match (edges[from], edges[to]) {
                (Some(x), None) => edges[to] = Some(x + cell.width as i32 / 5),
                (None, Some(x)) => edges[from] = Some(x - cell.width as i32 / 5),
                _ => {}
            }
        }
        if edges.iter().flatten().count() == known {
            break;
        }
    }
    // Edges that no cell fixes lie evenly between their neighbours.
    let mut last = (0, 0);
    let mut out = vec![1000; cols];
    for (i, edge) in edges.iter().enumerate().skip(1) {
        let Some(x) = *edge else { continue };
        let n = i - last.0;
        out[last.0..i].fill(((x - last.1) / n as i32).max(1) as u32);
        last = (i, x);
    }
    out
}

/// Opening tag, position and wrapping of a floating object.
fn anchor(o: &CommonObjAttr, z: usize) -> (String, String, &'static str) {
    let behind = u8::from(o.text_wrap == TextWrap::BehindText);
    let open = format!(
        r#"<wp:anchor distT="0" distB="0" distL="0" distR="0" simplePos="0" relativeHeight="{z}" behindDoc="{behind}" locked="0" layoutInCell="1" allowOverlap="1"><wp:simplePos x="0" y="0"/>"#
    );
    // Offsets are signed values kept in an unsigned field. HWP "Page" is the area inside the margins.
    let offset = |v: u32| format!("<wp:posOffset>{}</wp:posOffset>", v as i32 as i64 * 127);
    let h_from = match o.horz_rel_to {
        HorzRelTo::Paper => "page",
        HorzRelTo::Page => "margin",
        HorzRelTo::Column | HorzRelTo::Para => "column",
    };
    let h = match o.horz_align {
        HorzAlign::Center => "<wp:align>center</wp:align>".into(),
        HorzAlign::Right => "<wp:align>right</wp:align>".into(),
        _ => offset(o.horizontal_offset),
    };
    let v_from = match o.vert_rel_to {
        VertRelTo::Paper => "page",
        VertRelTo::Page => "margin",
        VertRelTo::Para => "paragraph",
    };
    let v = match o.vert_align {
        VertAlign::Center if v_from != "paragraph" => "<wp:align>center</wp:align>".into(),
        VertAlign::Bottom if v_from != "paragraph" => "<wp:align>bottom</wp:align>".into(),
        _ => offset(o.vertical_offset),
    };
    let wrap = match o.text_wrap {
        TextWrap::BehindText | TextWrap::InFrontOfText => "<wp:wrapNone/>",
        TextWrap::TopAndBottom => "<wp:wrapTopAndBottom/>",
        _ => r#"<wp:wrapSquare wrapText="bothSides"/>"#,
    };
    let position = format!(
        r#"<wp:positionH relativeFrom="{h_from}">{h}</wp:positionH><wp:positionV relativeFrom="{v_from}">{v}</wp:positionV>"#
    );
    (open, position, wrap)
}

fn border(out: &mut String, name: &str, b: &BorderLine) {
    let style = match b.line_type {
        BorderLineType::None => "nil",
        BorderLineType::Solid => "single",
        BorderLineType::Dash | BorderLineType::LongDash => "dashed",
        BorderLineType::Dot | BorderLineType::Circle => "dotted",
        BorderLineType::DashDot => "dotDash",
        BorderLineType::DashDotDot => "dotDotDash",
        _ => "double",
    };
    // HWP width codes 0..=15 stand for 0.1 mm to 5.0 mm. Word uses 1/8 pt.
    const MM: [f32; 16] = [
        0.1, 0.12, 0.15, 0.2, 0.25, 0.3, 0.4, 0.5, 0.6, 0.7, 1.0, 1.5, 2.0, 3.0, 4.0, 5.0,
    ];
    let eighths = (MM[(b.width as usize).min(15)] * 72.0 / 25.4 * 8.0).round().max(2.0) as u32;
    let _ = write!(
        out,
        r#"<w:{name} w:val="{style}" w:sz="{eighths}" w:space="0" w:color="{}"/>"#,
        color(b.color)
    );
}

/// `refs` names the headers and footers; `rest` holds what follows the margins.
fn sect_pr(p: &rhwp::model::page::PageDef, refs: &str, rest: &str) -> String {
    let (mut w, mut h) = (p.width / 5, p.height / 5);
    if w == 0 || h == 0 {
        (w, h) = (11906, 16838);
    }
    // HWP keeps the portrait size and a flag; Word wants the real size and a flag.
    let orient = if p.landscape {
        if w < h {
            std::mem::swap(&mut w, &mut h);
        }
        r#" w:orient="landscape""#
    } else {
        ""
    };
    // HWP measures the body from the header/footer band, Word from the page edge.
    format!(
        r#"<w:sectPr>{refs}<w:pgSz w:w="{w}" w:h="{h}"{orient}/><w:pgMar w:top="{}" w:right="{}" w:bottom="{}" w:left="{}" w:header="{}" w:footer="{}" w:gutter="{}"/>{rest}</w:sectPr>"#,
        (p.margin_top + p.margin_header) / 5,
        p.margin_right / 5,
        (p.margin_bottom + p.margin_footer) / 5,
        p.margin_left / 5,
        p.margin_top / 5,
        p.margin_bottom / 5,
        p.margin_gutter / 5
    )
}

fn run_text(chars: &[char]) -> String {
    let mut s = String::new();
    let mut open = false;
    for (i, &ch) in chars.iter().enumerate() {
        // HWP draws a soft hyphen that stands alone, as in a list typed by hand; Word hides it.
        let alone = ch == '\u{AD}' && chars.get(i + 1).is_some_and(|c| c.is_whitespace());
        let ch = if alone { '-' } else { ch };
        let tag = match ch {
            '\t' => "<w:tab/>",
            '\n' => "<w:br/>",
            c if (c as u32) < 0x20 || c == '\u{FFFE}' || c == '\u{FFFF}' => continue,
            c => {
                if !open {
                    s.push_str(r#"<w:t xml:space="preserve">"#);
                    open = true;
                }
                // Old Hangul syllables become the letters that Unicode composes them from.
                match map_pua_old_hangul(c) {
                    Some(letters) => s.extend(letters),
                    None => push_escaped(&mut s, shown(c)),
                }
                continue;
            }
        };
        if open {
            s.push_str("</w:t>");
            open = false;
        }
        s.push_str(tag);
    }
    if open {
        s.push_str("</w:t>");
    }
    s
}

/// HWP colors are 0x00BBGGRR; Word wants RRGGBB.
fn color(c: u32) -> String {
    format!("{:02X}{:02X}{:02X}", c & 0xFF, (c >> 8) & 0xFF, (c >> 16) & 0xFF)
}

pub(crate) fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    s.chars()
        .filter(|c| *c as u32 >= 0x20)
        .for_each(|c| push_escaped(&mut out, c));
    out
}

fn push_escaped(out: &mut String, c: char) {
    match c {
        '&' => out.push_str("&amp;"),
        '<' => out.push_str("&lt;"),
        '>' => out.push_str("&gt;"),
        '"' => out.push_str("&quot;"),
        c => out.push(c),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_swaps_red_and_blue() {
        assert_eq!(color(0x0000FF), "FF0000");
    }

    #[test]
    fn text_is_escaped_and_tabs_become_elements() {
        let chars: Vec<char> = "a<b\t가\u{1}".chars().collect();
        assert_eq!(
            run_text(&chars),
            r#"<w:t xml:space="preserve">a&lt;b</w:t><w:tab/><w:t xml:space="preserve">가</w:t>"#
        );
    }

    #[test]
    fn merged_columns_share_the_remaining_width() {
        let cell = |col, col_span, width| Cell {
            col,
            col_span,
            row_span: 1,
            width,
            ..Default::default()
        };
        let t = Table {
            col_count: 3,
            row_count: 2,
            cells: vec![cell(0, 1, 5000), cell(0, 3, 25000)],
            ..Default::default()
        };
        assert_eq!(column_widths(&t, 3), vec![1000, 2000, 2000]);
    }
}
