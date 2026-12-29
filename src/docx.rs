//! DOCX output: maps the rhwp document model to WordprocessingML.
//!
//! Units: HWP uses 1/7200 inch, Word uses twips (1/1440 inch), so twips = hwp / 5.
//! Paragraph margins and spacing are stored doubled in HWP, so those use / 10.

use crate::{Report, Result};
use rhwp::model::{
    control::Control,
    document::Document,
    image::{ImageEffect, Picture},
    paragraph::{ColumnBreakType, Paragraph},
    shape::{CommonObjAttr, HorzAlign, HorzRelTo, ShapeObject, TextWrap, VertAlign, VertRelTo},
    style::{Alignment, BorderLine, BorderLineType, CharShape, HeadType, LineSpacingType, UnderlineType},
    table::{Cell, Table, VerticalAlign},
};
use std::fmt::Write as _;
use std::io::{Cursor, Write as _};
use zip::{write::SimpleFileOptions, ZipWriter};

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
    };
    let mut body = String::new();
    let last = doc.sections.len().saturating_sub(1);
    for (i, section) in doc.sections.iter().enumerate() {
        for p in &section.paragraphs {
            w.paragraph(&mut body, p);
        }
        let sect = sect_pr(&section.section_def.page_def);
        if i == last {
            body.push_str(&sect);
        } else {
            let _ = write!(body, "<w:p><w:pPr>{sect}</w:pPr></w:p>");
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
}

impl Writer<'_> {
    /// Write one HWP paragraph. Tables and text boxes are blocks in Word, so
    /// they split the paragraph at the position where HWP anchored them.
    fn paragraph(&mut self, out: &mut String, p: &Paragraph) {
        let ppr = self.para_props(p);
        let positions = p.control_text_positions();
        let chars: Vec<char> = p.text.chars().collect();
        let mut runs = String::new();
        let mut wrote_block = false;
        let mut at = 0;

        if matches!(p.column_type, ColumnBreakType::Page) && !p.page_break_synthesized {
            runs.push_str(r#"<w:r><w:br w:type="page"/></w:r>"#);
        }
        let mut order: Vec<usize> = (0..p.controls.len()).collect();
        order.sort_by_key(|&i| positions.get(i).copied().unwrap_or(0));
        for i in order {
            let pos = positions.get(i).copied().unwrap_or(0).min(chars.len()).max(at);
            self.text(&mut runs, p, &chars, at, pos);
            at = pos;
            let mut block = String::new();
            self.control(&mut runs, &mut block, &p.controls[i]);
            if !block.is_empty() {
                if !runs.is_empty() {
                    let _ = write!(out, "<w:p>{ppr}{runs}</w:p>");
                    runs.clear();
                }
                // Word merges two tables that touch, so keep a tiny paragraph between them.
                if out.ends_with("</w:tbl>") && block.starts_with("<w:tbl>") {
                    out.push_str(SPACER);
                }
                out.push_str(&block);
                wrote_block = true;
            }
        }
        self.text(&mut runs, p, &chars, at, chars.len());
        if !runs.is_empty() || !wrote_block {
            let _ = write!(out, "<w:p>{ppr}{runs}</w:p>");
        }
    }

    fn text(&self, out: &mut String, p: &Paragraph, chars: &[char], from: usize, to: usize) {
        let shape_at = |i: usize| -> Option<u32> {
            let pos = p.char_offsets.get(i).copied().unwrap_or(i as u32);
            p.char_shapes
                .iter()
                .take_while(|s| s.start_pos <= pos)
                .last()
                .or(p.char_shapes.first())
                .map(|s| s.char_shape_id)
        };
        let mut i = from;
        while i < to {
            let id = shape_at(i);
            let mut end = i + 1;
            while end < to && shape_at(end) == id {
                end += 1;
            }
            let rpr = id
                .and_then(|id| self.doc.doc_info.char_shapes.get(id as usize))
                .map_or(String::new(), |c| self.run_props(c));
            let _ = write!(out, "<w:r>{rpr}{}</w:r>", run_text(&chars[i..end]));
            i = end;
        }
    }

    fn control(&mut self, runs: &mut String, block: &mut String, c: &Control) {
        match c {
            Control::Table(t) => self.table(block, t),
            Control::Picture(pic) => self.picture(runs, pic),
            Control::Shape(s) => self.shape(runs, block, s),
            Control::Footnote(n) => self.note(runs, &n.paragraphs),
            Control::Endnote(n) => {
                self.report.lost("endnote written as a footnote");
                self.note(runs, &n.paragraphs);
            }
            Control::Header(_) | Control::Footer(_) => self.report.lost("header or footer dropped"),
            Control::PageNumberPos(_) => self.report.lost("page number dropped"),
            Control::Equation(_) => self.report.lost("equation dropped"),
            Control::Hyperlink(_) | Control::Field(_) => self.report.lost("link or field kept as plain text"),
            Control::Form(_) => self.report.lost("form control dropped"),
            Control::HiddenComment(_) => self.report.lost("hidden comment dropped"),
            Control::AutoNumber(_) | Control::NewNumber(_) => self.report.lost("automatic number dropped"),
            Control::Ruby(_) | Control::CharOverlap(_) => self.report.lost("ruby or overlapped text dropped"),
            Control::Unknown(_) => self.report.lost("unknown object dropped"),
            Control::ColumnDef(c) if c.column_count > 1 => self.report.lost("multi-column layout flattened"),
            // Page setup is handled per section; the rest carries no visible content.
            _ => {}
        }
    }

    fn note(&mut self, runs: &mut String, paragraphs: &[Paragraph]) {
        if self.in_note {
            self.report.lost("note inside a note dropped");
            return;
        }
        self.in_note = true;
        let mut xml = String::new();
        for p in paragraphs {
            self.paragraph(&mut xml, p);
        }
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
            ShapeObject::Picture(pic) => self.picture(runs, pic),
            ShapeObject::Group(g) => {
                self.report.lost("grouped drawing flattened");
                for child in &g.children {
                    self.shape(runs, block, child);
                }
            }
            ShapeObject::Chart(_) | ShapeObject::Ole(_) => self.report.lost("chart or embedded object dropped"),
            _ => match s.drawing().and_then(|d| d.text_box.as_ref()) {
                Some(tb) => {
                    self.report.lost("text box moved into the body text");
                    for p in &tb.paragraphs {
                        self.paragraph(block, p);
                    }
                }
                None => self.report.lost("drawing dropped"),
            },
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
                "<w:r><w:drawing><wp:inline>{extent}{name}{graphic}</wp:inline></w:drawing></w:r>"
            )
        } else {
            let (open, position, wrap) = anchor(&pic.common, n);
            write!(runs, "<w:r><w:drawing>{open}{position}{extent}{wrap}{name}<wp:cNvGraphicFramePr/>{graphic}</wp:anchor></w:drawing></w:r>")
        };
    }

    fn table(&mut self, out: &mut String, t: &Table) {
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
            r#"<w:tbl><w:tblPr><w:tblW w:w="{}" w:type="dxa"/><w:tblLayout w:type="fixed"/></w:tblPr><w:tblGrid>"#,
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
            let header = t.repeat_header && t.cells.iter().any(|c| c.row as usize == r && c.is_header);
            let _ = write!(
                out,
                r#"<w:tr><w:trPr><w:trHeight w:val="{height}" w:hRule="atLeast"/>{}</w:trPr>"#,
                if header { "<w:tblHeader/>" } else { "" }
            );
            let mut c = 0;
            while c < cols {
                let Some(i) = row[c] else {
                    let _ = write!(
                        out,
                        r#"<w:tc><w:tcPr><w:tcW w:w="{}" w:type="dxa"/></w:tcPr><w:p/></w:tc>"#,
                        widths[c]
                    );
                    c += 1;
                    continue;
                };
                let end = (c..cols).find(|&k| row[k] != Some(i)).unwrap_or(cols);
                let cell = &t.cells[i];
                self.cell(out, t, cell, end - c, widths[c..end].iter().sum(), r == cell.row as usize);
                c = end;
            }
            out.push_str("</w:tr>");
        }
        out.push_str("</w:tbl>");
    }

    fn cell(&mut self, out: &mut String, t: &Table, cell: &Cell, span: usize, width: u32, first_row: bool) {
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
            if let Some(solid) = &bf.fill.solid {
                if solid.background_color <= 0xFF_FFFF {
                    let _ = write!(
                        out,
                        r#"<w:shd w:val="clear" w:color="auto" w:fill="{}"/>"#,
                        color(solid.background_color)
                    );
                }
            }
        }
        let pad = if cell.apply_inner_margin { &cell.padding } else { &t.padding };
        out.push_str("<w:tcMar>");
        for (name, v) in [
            ("top", pad.top),
            ("left", pad.left),
            ("bottom", pad.bottom),
            ("right", pad.right),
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
            for p in &cell.paragraphs {
                self.paragraph(&mut inner, p);
            }
        }
        // A Word cell must end with a paragraph.
        if inner.is_empty() || inner.ends_with("</w:tbl>") {
            inner.push_str("<w:p/>");
        }
        out.push_str(&inner);
        out.push_str("</w:tc>");
    }

    fn para_props(&mut self, p: &Paragraph) -> String {
        let mut s = String::from("<w:pPr>");
        if let Some(ps) = self.doc.doc_info.para_shapes.get(p.para_shape_id as usize) {
            match ps.head_type {
                HeadType::None => {}
                HeadType::Bullet => self.report.lost("bullet character dropped"),
                HeadType::Number | HeadType::Outline => self.report.lost("automatic paragraph number dropped"),
            }
            // HWP percentages are of the font size, Word's are of the font's own line height,
            // which is roughly 1.3 times larger in Korean fonts. Hence the 10 / 13.
            let line = match ps.line_spacing_type {
                LineSpacingType::Percent => format!(
                    r#"w:line="{}" w:lineRule="auto""#,
                    ps.line_spacing.max(0) * 240 / 100 * 10 / 13
                ),
                LineSpacingType::Fixed => format!(r#"w:line="{}" w:lineRule="exact""#, ps.line_spacing.max(0) / 10),
                LineSpacingType::Minimum => format!(r#"w:line="{}" w:lineRule="atLeast""#, ps.line_spacing.max(0) / 10),
                LineSpacingType::SpaceOnly => {
                    self.report.lost("line spacing simplified");
                    r#"w:line="240" w:lineRule="auto""#.into()
                }
            };
            let _ = write!(
                s,
                r#"<w:spacing w:before="{}" w:after="{}" {line}/>"#,
                ps.spacing_before.max(0) / 10,
                ps.spacing_after.max(0) / 10
            );
            // In HWP a hanging indent moves the later lines right; Word needs that added to `left`.
            let hang = (-ps.indent).max(0) / 10;
            let _ = write!(
                s,
                r#"<w:ind w:left="{}" w:right="{}" "#,
                ps.margin_left / 10 + hang,
                ps.margin_right / 10
            );
            let _ = if hang > 0 {
                write!(s, r#"w:hanging="{hang}"/>"#)
            } else {
                write!(s, r#"w:firstLine="{}"/>"#, ps.indent / 10)
            };
            let jc = match ps.alignment {
                Alignment::Justify => "both",
                Alignment::Left => "left",
                Alignment::Right => "right",
                Alignment::Center => "center",
                Alignment::Distribute | Alignment::Split => "distribute",
            };
            let _ = write!(s, r#"<w:jc w:val="{jc}"/>"#);
        }
        s.push_str("</w:pPr>");
        s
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
        let half_points = (c.base_size * c.relative_sizes[0].max(1) as i32 / 100 / 50).max(2);
        let _ = write!(s, r#"<w:sz w:val="{half_points}"/>"#);
        if matches!(c.underline_type, UnderlineType::Bottom) {
            s.push_str(r#"<w:u w:val="single"/>"#);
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
        put("[Content_Types].xml", format!(r#"{XML}<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Default Extension="png" ContentType="image/png"/><Default Extension="jpeg" ContentType="image/jpeg"/><Default Extension="gif" ContentType="image/gif"/><Default Extension="bmp" ContentType="image/bmp"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/word/footnotes.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.footnotes+xml"/></Types>"#).as_bytes())?;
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
            r#"{XML}<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rNotes" Type="{REL}/footnotes" Target="footnotes.xml"/>"#
        );
        for (i, img) in self.images.iter().enumerate() {
            let _ = write!(
                rels,
                r#"<Relationship Id="rImg{0}" Type="{REL}/image" Target="media/image{0}.{1}"/>"#,
                i + 1,
                img.ext
            );
            put(&format!("word/media/image{}.{}", i + 1, img.ext), &img.data)?;
        }
        rels.push_str("</Relationships>");
        put("word/_rels/document.xml.rels", rels.as_bytes())?;
        Ok(zip.finish()?.into_inner())
    }
}

const SPACER: &str = r#"<w:p><w:pPr><w:spacing w:before="0" w:after="0" w:line="20" w:lineRule="exact"/></w:pPr></w:p>"#;

/// Column widths in twips. Single-column cells give exact widths; columns known
/// only through merged cells share what is left of the merged width.
fn column_widths(t: &Table, cols: usize) -> Vec<u32> {
    let mut known: Vec<Option<u32>> = vec![None; cols];
    let mut cells: Vec<&Cell> = t.cells.iter().collect();
    cells.sort_by_key(|c| c.col_span);
    for cell in cells {
        let from = (cell.col as usize).min(cols);
        let to = (from + cell.col_span.max(1) as usize).min(cols);
        let missing = known[from..to].iter().filter(|w| w.is_none()).count() as u32;
        if missing == 0 {
            continue;
        }
        let used: u32 = known[from..to].iter().flatten().sum();
        let share = (cell.width / 5).saturating_sub(used) / missing;
        for w in known[from..to].iter_mut().filter(|w| w.is_none()) {
            *w = Some(share.max(1));
        }
    }
    known.into_iter().map(|w| w.unwrap_or(1000)).collect()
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

fn sect_pr(p: &rhwp::model::page::PageDef) -> String {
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
        r#"<w:sectPr><w:pgSz w:w="{w}" w:h="{h}"{orient}/><w:pgMar w:top="{}" w:right="{}" w:bottom="{}" w:left="{}" w:header="{}" w:footer="{}" w:gutter="{}"/></w:sectPr>"#,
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
    for &ch in chars {
        let tag = match ch {
            '\t' => "<w:tab/>",
            '\n' => "<w:br/>",
            c if (c as u32) < 0x20 || c == '\u{FFFE}' || c == '\u{FFFF}' => continue,
            c => {
                if !open {
                    s.push_str(r#"<w:t xml:space="preserve">"#);
                    open = true;
                }
                push_escaped(&mut s, c);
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

fn escape(s: &str) -> String {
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
