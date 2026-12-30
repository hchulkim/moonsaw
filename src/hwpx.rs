//! Word documents to HWPX: WordprocessingML into rhwp's model, which rhwp writes out.

mod table;
mod word;

use crate::numbering::{self, word_number_format, AUTO_INDENT};
use crate::{Report, Result};
use rhwp::model::control::Control;
use rhwp::model::document::{DocInfo, Document, Section};
use rhwp::model::paragraph::{CharShapeRef, ColumnBreakType, Paragraph};
use rhwp::model::style::*;
use roxmltree::Node;
use std::collections::HashMap;
use std::io::{Cursor, Read};
use word::{attr, child, length, val, ParaProps, RunProps, Styles, Theme, W};

/// Word's single spacing is a height each font sets for itself, about 1.3 times the size for
/// Korean fonts. HWP wants a percentage of the size.
const SINGLE: i32 = 130;

pub fn write(input: &[u8]) -> Result<(Vec<u8>, Report)> {
    let (doc, report) = read(input)?;
    let bytes = rhwp::serializer::hwpx::serialize_hwpx(&doc).map_err(|e| format!("cannot write HWPX: {e}"))?;
    Ok((bytes, report))
}

/// Writes an old HWP file as HWPX.
pub fn from_hwp(input: &[u8]) -> Result<(Vec<u8>, Report)> {
    use rhwp::serializer::content_loss::ContentLossCode;
    let doc = rhwp::parse_document(input).map_err(|e| format!("cannot read document: {e}"))?;
    let written = rhwp::serializer::hwpx::serialize_hwpx_with_report(&doc);
    let (bytes, losses) = written.map_err(|e| format!("cannot write HWPX: {e}"))?.into_parts();
    let mut report = Report::default();
    for loss in losses.losses() {
        report.lost(match loss.code {
            ContentLossCode::BinaryContentEmptied => "picture or embedded file could not be read, left empty",
            ContentLossCode::ControlOmitted => "object dropped",
            ContentLossCode::MetadataReduced => "settings of a field simplified",
        });
    }
    Ok((bytes, report))
}

/// The gap between a table and the text below it: Hancom's usual 1 mm.
const BELOW: i16 = 283;

/// Whether `block` is a paragraph that starts with text.
fn has_text(block: &Node) -> bool {
    let first = block
        .descendants()
        .find(|n| n.has_tag_name((W, "t")) || n.has_tag_name((W, "br")));
    block.tag_name().name() == "p" && first.is_some_and(|n| n.tag_name().name() == "t")
}

/// The document as rhwp's model.
pub fn read(input: &[u8]) -> Result<(Document, Report)> {
    let mut zip = zip::ZipArchive::new(Cursor::new(input)).map_err(|e| format!("not a DOCX file: {e}"))?;
    let mut part = |name: &str| -> Result<Option<String>> {
        let Ok(mut file) = zip.by_name(name) else {
            return Ok(None);
        };
        let mut text = String::new();
        file.read_to_string(&mut text).map_err(|e| format!("{name}: {e}"))?;
        Ok(Some(text))
    };
    // The parts are found by what they are for: some programs give them other names.
    let rels = part("_rels/.rels")?;
    let main = related(&rels, "", "officeDocument")?.unwrap_or("word/document.xml".into());
    let (folder, file) = main.rsplit_once('/').unwrap_or(("", &main));
    let rels = part(&format!("{folder}/_rels/{file}.rels"))?;
    let mut by_use = |name: &str| match related(&rels, folder, name)? {
        Some(path) => part(&path),
        None if name == "theme" => part(&format!("{folder}/theme/theme1.xml")),
        None => part(&format!("{folder}/{name}.xml")),
    };
    let (styles, lists) = (by_use("styles")?, by_use("numbering")?);
    let (theme, settings) = (by_use("theme")?, by_use("settings")?);
    let main = part(&main)?.ok_or("not a Word document: its text is missing")?;
    let main = roxmltree::Document::parse(&main)?;
    let styles = parse_part(&styles)?;
    let lists = parse_part(&lists)?;
    let theme = parse_part(&theme)?;
    let settings = parse_part(&settings)?;

    let body = child(main.root_element(), "body").ok_or("this kind of Word document is not supported yet")?;
    let theme = theme.map(|t| Theme::read(t.root_element())).unwrap_or_default();
    let lists = lists.map(|l| word::Lists::read(l.root_element(), &theme)).unwrap_or_default();
    let styles = Styles::read(styles.as_ref().map(|s| s.root_element()), theme, lists);
    let mut reader = Reader::new(&styles)?;
    reader.old_word = settings.is_none_or(|s| {
        let modes = s.descendants().filter(|n| attr(*n, "name") == Some("compatibilityMode"));
        let mode = modes.filter_map(|n| attr(n, "val")?.parse::<u32>().ok()).next();
        mode.unwrap_or(12) < 15
    });
    reader.body(body)
}

/// The path of the part that the relationships in `rels` list for `name`.
fn related(rels: &Option<String>, folder: &str, name: &str) -> Result<Option<String>> {
    let Some(rels) = parse_part(rels)? else {
        return Ok(None);
    };
    let is_it = |n: &Node| n.attribute("Type").is_some_and(|t| t.rsplit('/').next() == Some(name));
    let target = rels.descendants().find(is_it).and_then(|n| n.attribute("Target"));
    Ok(target.map(|t| match t.strip_prefix('/') {
        Some(from_root) => from_root.to_string(),
        None if folder.is_empty() => t.to_string(),
        None => format!("{folder}/{t}"),
    }))
}

fn parse_part(text: &Option<String>) -> std::result::Result<Option<roxmltree::Document<'_>>, roxmltree::Error> {
    text.as_deref().map(roxmltree::Document::parse).transpose()
}

struct Reader<'s, 'a, 'i> {
    styles: &'s Styles<'a, 'i>,
    doc: Document,
    /// An empty section with Hancom's settings.
    blank: Section,
    report: Report,
    /// Where each definition is, by its content.
    known: HashMap<String, usize>,
    /// The next paragraph starts a page.
    new_page: bool,
    /// The document has the layout rules of Word 2010 or older.
    old_word: bool,
    field: Field,
}

/// Where the reader is in a field: Word stores its code first and then the result.
#[derive(Default)]
struct Field {
    /// One entry for each open field: whether its result has begun.
    open: Vec<bool>,
}

/// A paragraph being put together. HWP counts positions in UTF-16 units, and eight for a tab or
/// an object.
#[derive(Default)]
struct Line {
    text: String,
    offsets: Vec<u32>,
    at: u32,
    shapes: Vec<CharShapeRef>,
    /// Paragraphs of text boxes, which follow this one.
    boxes: Vec<Paragraph>,
}

impl Line {
    fn push(&mut self, c: char, shape: u32) {
        if self.shapes.last().is_none_or(|s| s.char_shape_id != shape) {
            self.shapes.push(CharShapeRef {
                start_pos: self.at,
                char_shape_id: shape,
            });
        }
        self.text.push(c);
        self.offsets.push(self.at);
        self.at += if c == '\t' { 8 } else { c.len_utf16() as u32 };
    }
}

impl<'s, 'a, 'i: 'a> Reader<'s, 'a, 'i> {
    fn new(styles: &'s Styles<'a, 'i>) -> Result<Self> {
        let mut core = rhwp::DocumentCore::new_empty();
        core.create_blank_document_native()
            .map_err(|e| format!("blank document: {e}"))?;
        let mut doc = core.document().clone();
        doc.doc_info.raw_stream = None;
        let mut blank = doc.sections.drain(..).next().ok_or("blank document: no section")?;
        blank.raw_stream = None;
        blank.raw_provenance = None;
        blank.paragraphs.truncate(1);
        doc.doc_info.numberings.truncate(1);
        Ok(Self {
            styles,
            doc,
            blank,
            report: Report::default(),
            known: HashMap::new(),
            new_page: false,
            old_word: false,
            field: Field::default(),
        })
    }

    fn body(mut self, body: Node<'_, '_>) -> Result<(Document, Report)> {
        let mut paragraphs = vec![];
        let blocks = self.flatten(body);
        for (i, &block) in blocks.iter().enumerate() {
            self.block(&mut paragraphs, &blocks, i, &[]);
            let ends = child(block, "pPr").and_then(|p| child(p, "sectPr"));
            if let Some(sect) = ends {
                // What decides about the page break is how the next section starts.
                let next = blocks[i + 1..].iter().find_map(|b| child(child(*b, "pPr")?, "sectPr"));
                let next = next.or_else(|| child(body, "sectPr"));
                if self.joins(sect, next) {
                    self.losses(sect);
                } else {
                    self.section(std::mem::take(&mut paragraphs), Some(sect));
                }
            }
        }
        self.section(paragraphs, child(body, "sectPr"));
        Ok((self.doc, self.report))
    }

    /// Whether the text of section `next` goes on below that of `sect`, on the same page.
    fn joins(&self, sect: Node, next: Option<Node>) -> bool {
        let Some(next) = next else { return true };
        let page = |s: Node| {
            let size = child(s, "pgSz").map(|p| (length(p, "w"), length(p, "h")));
            let margins = child(s, "pgMar").map(|m| ["top", "right", "bottom", "left"].map(|n| length(m, n)));
            (size, margins)
        };
        val(next, "type") == Some("continuous") && page(sect) == page(next)
    }

    /// What a section has that is not carried over.
    fn losses(&mut self, sect: Node) {
        for n in sect.children().filter(Node::is_element) {
            match n.tag_name().name() {
                "headerReference" => self.report.lost("header dropped"),
                "footerReference" => self.report.lost("footer dropped"),
                "pgBorders" => self.report.lost("page border dropped"),
                "lnNumType" => self.report.lost("line numbers dropped"),
                "pgNumType" if attr(n, "start").is_some() => self.report.lost("page number restart dropped"),
                "cols" if attr(n, "num").is_some_and(|c| c != "1") => {
                    self.report.lost("multi-column text flattened to one column")
                }
                _ => {}
            }
        }
    }

    fn section(&mut self, mut paragraphs: Vec<Paragraph>, sect: Option<Node>) {
        let mut section = self.blank.clone();
        if let Some(s) = sect {
            self.losses(s);
            let page = &mut section.section_def.page_def;
            if let Some(size) = child(s, "pgSz") {
                let (w, h) = (length(size, "w").unwrap_or(11906), length(size, "h").unwrap_or(16838));
                // HWP keeps the upright size and a flag.
                page.landscape = w > h;
                page.width = w.min(h).max(1) as u32 * 5;
                page.height = w.max(h).max(1) as u32 * 5;
            }
            if let Some(m) = child(s, "pgMar") {
                let at = |name: &str| length(m, name).unwrap_or(0).unsigned_abs() * 5;
                // Word measures from the edge of the page, HWP the text from the header.
                let (top, bottom) = (at("top"), at("bottom"));
                let (header, footer) = (at("header").min(top), at("footer").min(bottom));
                (page.margin_top, page.margin_header) = (header, top - header);
                (page.margin_bottom, page.margin_footer) = (footer, bottom - footer);
                (page.margin_left, page.margin_right) = (at("left"), at("right"));
                page.margin_gutter = at("gutter");
            }
            page.attr = page.attr & !1 | page.landscape as u32;
        }
        if paragraphs.is_empty() {
            paragraphs.push(self.finish(Line::default(), &ParaProps::default(), &RunProps::default(), true));
        }
        // The settings of a section are objects at the start of its first paragraph.
        let mut settings = std::mem::take(&mut section.paragraphs)
            .into_iter()
            .next()
            .map(|p| p.controls)
            .unwrap_or_default();
        for control in &mut settings {
            if let Control::SectionDef(def) = control {
                **def = section.section_def.clone();
            }
        }
        let first = &mut paragraphs[0];
        let shift = 8 * settings.len() as u32;
        first.char_offsets.iter_mut().for_each(|at| *at += shift);
        first.char_shapes.iter_mut().skip(1).for_each(|s| s.start_pos += shift);
        first.char_count += shift;
        first.control_mask |= 1 << 2;
        settings.append(&mut first.controls);
        first.controls = settings;
        // A new section starts a page by itself.
        first.column_type = ColumnBreakType::Section;
        section.paragraphs = paragraphs;
        self.doc.sections.push(section);
        self.doc.doc_properties.section_count = self.doc.sections.len() as u16;
        self.new_page = false;
    }

    /// The paragraphs and tables in `parent`, also those inside content controls.
    fn flatten<'n, 'm: 'n>(&mut self, parent: Node<'n, 'm>) -> Vec<Node<'n, 'm>> {
        let mut out = vec![];
        for n in parent.children().filter(Node::is_element) {
            match n.tag_name().name() {
                "p" | "tbl" => out.push(n),
                "sdt" => out.extend(child(n, "sdtContent").into_iter().flat_map(|c| self.flatten(c))),
                "customXml" | "ins" | "moveTo" => out.extend(self.flatten(n)),
                "oMathPara" | "oMath" => self.report.lost("equation dropped"),
                "altChunk" => self.report.lost("embedded document dropped"),
                "del" | "moveFrom" => self.report.lost("tracked deletion left out"),
                _ => {}
            }
        }
        out
    }

    /// Adds block `i` of `blocks` to `out`. `table` holds the styles of the table around it.
    fn block(&mut self, out: &mut Vec<Paragraph>, blocks: &[Node], i: usize, table: &[Node]) {
        let block = blocks[i];
        if block.tag_name().name() == "tbl" {
            let new_page = std::mem::take(&mut self.new_page);
            if let Some(mut t) = self.table(block) {
                // HWP has the free space of a line below the text and Word above it, so without a
                // gap the next line would touch the table.
                if blocks.get(i + 1).is_some_and(has_text) {
                    t.common.margin.bottom = BELOW;
                    t.outer_margin_bottom = BELOW;
                }
                let mut p = self.anchor(t);
                if new_page {
                    p.column_type = ColumnBreakType::Page;
                }
                out.push(p);
            }
            return;
        }
        let ppr = child(block, "pPr");
        let (mut props, run) = self.styles.paragraph(ppr, table);
        if props.contextual == Some(true) {
            // No space between paragraphs of the same style.
            let same = |other: Option<&Node>| {
                other.is_some_and(|o| {
                    let style = self.styles.style_id(child(*o, "pPr"));
                    o.tag_name().name() == "p" && style == self.styles.style_id(ppr)
                })
            };
            if same(i.checked_sub(1).and_then(|i| blocks.get(i))) {
                props.before = Some(0);
            }
            if same(blocks.get(i + 1)) {
                props.after = Some(0);
            }
        }
        if ppr.and_then(|p| child(p, "framePr")).is_some() {
            self.report.lost("text frame moved into the text");
        }
        self.new_page |= props.new_page == Some(true);
        let mut line = Line::default();
        let mut first = true;
        self.inline(out, &mut line, &mut first, block, &props, &run);
        let boxes = std::mem::take(&mut line.boxes);
        // The paragraph mark sets the size of an empty line and of the number.
        let mut mark = run;
        if let Some(r) = ppr.and_then(|p| child(p, "rPr")) {
            mark.apply(&self.styles.theme.run(r));
        }
        // After a page break at the end of the text, the next paragraph starts the page.
        if first || !line.text.is_empty() {
            let p = self.finish(line, &props, &mark, first);
            out.push(p);
        }
        out.extend(boxes);
    }

    /// Reads the runs in `parent`. A page break ends the paragraph and starts another in `out`.
    fn inline(
        &mut self,
        out: &mut Vec<Paragraph>,
        line: &mut Line,
        first: &mut bool,
        parent: Node,
        props: &ParaProps,
        base: &RunProps,
    ) {
        for n in parent.children().filter(Node::is_element) {
            match n.tag_name().name() {
                "r" => self.run(out, line, first, n, props, base),
                "hyperlink" => {
                    self.report.lost("link address dropped");
                    self.inline(out, line, first, n, props, base);
                }
                "fldSimple" => {
                    self.report.lost("field kept as plain text");
                    self.inline(out, line, first, n, props, base);
                }
                "ins" | "moveTo" => {
                    self.report.lost("tracked insertion kept as plain text");
                    self.inline(out, line, first, n, props, base);
                }
                "del" | "moveFrom" => self.report.lost("tracked deletion left out"),
                "sdt" => {
                    if let Some(content) = child(n, "sdtContent") {
                        self.inline(out, line, first, content, props, base);
                    }
                }
                "smartTag" | "customXml" | "dir" | "bdo" => self.inline(out, line, first, n, props, base),
                "oMath" | "oMathPara" => self.report.lost("equation dropped"),
                // Word makes the bookmarks that start with _ for itself.
                "bookmarkStart" if attr(n, "name").is_some_and(|b| !b.starts_with('_')) => self.report.lost("bookmark dropped"),
                _ => {}
            }
        }
    }

    fn run(&mut self, out: &mut Vec<Paragraph>, line: &mut Line, first: &mut bool, r: Node, props: &ParaProps, base: &RunProps) {
        let mut run = base.clone();
        if let Some(rpr) = child(r, "rPr") {
            for s in self.styles.chain(val(rpr, "rStyle")) {
                if let Some(n) = child(s, "rPr") {
                    run.apply(&self.styles.theme.run(n));
                }
            }
            run.apply(&self.styles.theme.run(rpr));
            for name in ["smallCaps", "emboss", "imprint", "outline", "shadow"] {
                if word::toggle(rpr, name) == Some(true) {
                    self.report.lost("text effect dropped");
                }
            }
        }
        let shape = self.char_shape(&run);
        for n in r.children().filter(Node::is_element) {
            let name = n.tag_name().name();
            if n.tag_name().namespace() != Some(W) {
                if name == "AlternateContent" {
                    let choice = n.children().find(|c| c.tag_name().name() == "Choice");
                    self.drawing(line, choice.unwrap_or(n));
                }
                continue;
            }
            // The code of a field is not text.
            let code = self.field.open.iter().any(|result| !result);
            let text = match name {
                "fldChar" => {
                    match attr(n, "fldCharType") {
                        Some("begin") => {
                            self.report.lost("field kept as plain text");
                            self.field.open.push(false);
                        }
                        Some("separate") => {
                            if let Some(result) = self.field.open.last_mut() {
                                *result = true;
                            }
                        }
                        _ => {
                            self.field.open.pop();
                        }
                    }
                    continue;
                }
                _ if code => continue,
                "t" => n.text().unwrap_or("").to_string(),
                "tab" | "ptab" => "\t".into(),
                "cr" => "\n".into(),
                "noBreakHyphen" => "-".into(),
                "softHyphen" => "\u{AD}".into(),
                "sym" => self.symbol(n),
                "br" => match attr(n, "type") {
                    Some("page") => {
                        if !(line.text.is_empty() && *first) {
                            let done = std::mem::take(line);
                            let p = self.finish(done, props, base, *first);
                            out.push(p);
                            *first = false;
                        }
                        self.new_page = true;
                        continue;
                    }
                    Some("column") => {
                        self.report.lost("column break dropped");
                        continue;
                    }
                    _ => "\n".into(),
                },
                "drawing" | "pict" | "object" => {
                    self.drawing(line, n);
                    continue;
                }
                "footnoteReference" => {
                    self.report.lost("footnote dropped");
                    continue;
                }
                "endnoteReference" => {
                    self.report.lost("endnote dropped");
                    continue;
                }
                "commentReference" => {
                    self.report.lost("comment dropped");
                    continue;
                }
                "ruby" => {
                    self.report.lost("ruby text dropped");
                    let base_text = child(n, "rubyBase").into_iter().flat_map(|b| b.descendants());
                    let runs = base_text.filter(|t| t.has_tag_name((W, "t")));
                    runs.filter_map(|t| t.text()).collect()
                }
                _ => continue,
            };
            if run.hidden == Some(true) {
                self.report.lost("hidden text left out");
                continue;
            }
            let text = if run.caps == Some(true) { text.to_uppercase() } else { text };
            text.chars().for_each(|c| line.push(c, shape));
        }
    }

    /// Pictures are not carried over yet; the text of a text box is.
    fn drawing(&mut self, line: &mut Line, n: Node) {
        let boxes: Vec<_> = n.descendants().filter(|d| d.has_tag_name((W, "txbxContent"))).collect();
        if boxes.is_empty() {
            self.report.lost("picture or drawing dropped");
        }
        for content in boxes {
            // A box inside a box is read with the outer one.
            if content
                .ancestors()
                .skip(1)
                .any(|a| a.has_tag_name((W, "txbxContent")) && a.range().start > n.range().start)
            {
                continue;
            }
            self.report.lost("text box moved below its paragraph");
            let new_page = std::mem::take(&mut self.new_page);
            let field = std::mem::take(&mut self.field);
            let blocks = self.flatten(content);
            for i in 0..blocks.len() {
                self.block(&mut line.boxes, &blocks, i, &[]);
            }
            self.new_page = new_page;
            self.field = field;
        }
    }

    /// A character of a symbol font, given by its place in the font.
    fn symbol(&mut self, n: Node) -> String {
        let code = attr(n, "char").and_then(|c| u32::from_str_radix(c, 16).ok()).unwrap_or(0);
        let c = char::from_u32(code).unwrap_or('□');
        self.known_symbol(c, attr(n, "font").unwrap_or("")).to_string()
    }

    fn known_symbol(&mut self, c: char, font: &str) -> char {
        let place = c as u32;
        if !(0xF000..=0xF0FF).contains(&place) {
            return c;
        }
        let wingdings = font.contains("Wingdings");
        match (place - 0xF000, wingdings) {
            (0xB7, _) => '•',
            (0xA7, true) => '▪',
            (0x6C, true) => '●',
            (0x6E, true) => '■',
            (0x6F, true) => '□',
            (0x75, true) => '◆',
            (0x76, true) => '❖',
            (0x77, true) => '⬥',
            (0xA8, true) => '◻',
            (0xD8, true) => '➢',
            (0xE0 | 0xE8, true) => '→',
            (0xFC, true) => '✓',
            (0xFE, true) => '☑',
            (0x20..=0x3F, false) => char::from(place as u8),
            _ => {
                self.report.lost("symbol of a special font replaced by □");
                '□'
            }
        }
    }

    fn finish(&mut self, line: Line, props: &ParaProps, mark: &RunProps, first: bool) -> Paragraph {
        let shape = self.char_shape(mark);
        let mut shapes = line.shapes;
        if shapes.is_empty() {
            shapes.push(CharShapeRef {
                start_pos: 0,
                char_shape_id: shape,
            });
        }
        let mask = |c: char, bit: u32| u32::from(line.text.contains(c)) << bit;
        let para_shape_id = self.para_shape(props, mark, first);
        Paragraph {
            char_count: line.at + 1,
            control_mask: mask('\t', 9) | mask('\n', 10),
            para_shape_id,
            column_type: match std::mem::take(&mut self.new_page) {
                true => ColumnBreakType::Page,
                false => ColumnBreakType::None,
            },
            text: line.text,
            char_offsets: line.offsets,
            char_shapes: shapes,
            ..Default::default()
        }
    }

    /// Adds `item` to a list of definitions unless an equal one is there. Returns its place.
    fn define<T: std::fmt::Debug>(&mut self, item: T, list: fn(&mut DocInfo) -> &mut Vec<T>) -> usize {
        let list = list(&mut self.doc.doc_info);
        *self.known.entry(format!("{item:?}")).or_insert_with(|| {
            list.push(item);
            list.len() - 1
        })
    }

    fn font(&mut self, name: &str, lang: usize) -> u16 {
        let faces = &mut self.doc.doc_info.font_faces[lang];
        let at = faces.iter().position(|f| f.name == name).unwrap_or_else(|| {
            faces.push(Font {
                name: name.into(),
                alt_type: 1, // TrueType
                ..Default::default()
            });
            faces.len() - 1
        });
        at as u16
    }

    fn char_shape(&mut self, r: &RunProps) -> u32 {
        let mut c = self.doc.doc_info.char_shapes[0].clone();
        c.raw_data = None;
        c.border_fill_id = 1;
        for (lang, id) in c.font_ids.iter_mut().enumerate() {
            // Hangul, Latin, Chinese, Japanese, other, symbols, user.
            let name = if [1, 4].contains(&lang) { &r.latin } else { &r.korean };
            if let Some(name) = name {
                *id = self.font(name, lang);
            }
        }
        // Word's own default is 10 points.
        c.base_size = r.half_points.unwrap_or(20).max(2) * 50;
        let spacing = r.spacing.unwrap_or(0) * 500;
        c.spacings = [(spacing as f64 / c.base_size as f64).round().clamp(-50.0, 50.0) as i8; 7];
        c.ratios = [r.scale.unwrap_or(100).clamp(50, 200) as u8; 7];
        c.bold = r.bold == Some(true);
        c.italic = r.italic == Some(true);
        c.attr = u32::from(c.italic) | u32::from(c.bold) << 1;
        c.strikethrough = r.strike == Some(true);
        if r.underline == Some(true) {
            c.underline_type = UnderlineType::Bottom;
        }
        c.text_color = r.color.flatten().unwrap_or(0);
        c.underline_color = c.text_color;
        c.strike_color = c.text_color;
        c.shade_color = r.shade.flatten().unwrap_or(u32::MAX);
        c.superscript = r.raised == Some(1);
        c.subscript = r.raised == Some(-1);
        self.define(c, |i| &mut i.char_shapes) as u32
    }

    /// `first` is false for what follows a page break inside a paragraph.
    fn para_shape(&mut self, p: &ParaProps, mark: &RunProps, first: bool) -> u16 {
        let mut s = ParaShape {
            // Lengths are stored doubled.
            margin_left: p.left.unwrap_or(0) * 10,
            margin_right: p.right.unwrap_or(0) * 10,
            spacing_before: if first { p.before.unwrap_or(0) * 10 } else { 0 },
            spacing_after: p.after.unwrap_or(0) * 10,
            alignment: match p.align.as_deref() {
                Some("center") => Alignment::Center,
                Some("right" | "end") => Alignment::Right,
                Some("both") => Alignment::Justify,
                Some("distribute") => Alignment::Distribute,
                _ => Alignment::Left,
            },
            border_fill_id: 1,
            ..Default::default()
        };
        // HWP moves the later lines of a hanging indent, Word the first one.
        let indent = p.first.unwrap_or(0) * 10;
        s.margin_left += indent.min(0);
        s.indent = if first { indent } else { 0 };
        let (line, rule) = p.line.clone().unwrap_or((240, "auto".into()));
        (s.line_spacing_type, s.line_spacing) = match rule.as_str() {
            "exact" => (LineSpacingType::Fixed, line * 10),
            "atLeast" => (LineSpacingType::Minimum, line * 10),
            _ => (LineSpacingType::Percent, line * SINGLE / 240),
        };
        for (bit, on) in [
            (7, p.word_wrap == Some(false)),
            (16, p.widow == Some(true)),
            (17, p.keep_next == Some(true)),
            (18, p.keep_lines == Some(true)),
        ] {
            s.attr1 |= u32::from(on) << bit;
        }
        let sides = [&p.start, &p.end, &p.top, &p.bottom];
        if sides.iter().any(|b| b.is_some()) || p.shade.flatten().is_some() {
            s.border_fill_id = self.border_fill(sides.map(|b| b.as_ref()), p.shade.flatten());
        }
        self.tabs(&mut s, p);
        if first {
            self.list(&mut s, p, mark);
        }
        self.define(s, |i| &mut i.para_shapes) as u16
    }

    fn tabs(&mut self, s: &mut ParaShape, p: &ParaProps) {
        let tabs: Vec<_> = p.tabs.iter().flatten().filter(|t| t.1 != "clear" && t.0 > 0).collect();
        if tabs.is_empty() {
            return;
        }
        let tabs = tabs.into_iter().filter_map(|(at, kind, leader)| {
            Some(TabItem {
                position: *at as u32 * 10,
                tab_type: match kind.as_str() {
                    "right" | "end" => 1,
                    "center" => 2,
                    "decimal" => 3,
                    "bar" => return None,
                    _ => 0,
                },
                fill_type: match leader.as_str() {
                    "underscore" | "heavy" => 1,
                    "hyphen" => 2,
                    "dot" | "middleDot" => 3,
                    _ => 0,
                },
            })
        });
        let mut tabs: Vec<_> = tabs.collect();
        tabs.sort_by_key(|t| t.position);
        let def = TabDef {
            tabs,
            ..Default::default()
        };
        s.tab_def_id = self.define(def, |i| &mut i.tab_defs) as u16;
    }

    /// Makes the paragraph an item of its Word list.
    fn list(&mut self, s: &mut ParaShape, p: &ParaProps, mark: &RunProps) {
        let styles = self.styles;
        let Some((id, level)) = p.list.as_ref().filter(|l| l.0 != "0") else {
            return;
        };
        let Some(levels) = styles.lists.nums.get(id) else {
            return;
        };
        let level = (*level).min(levels.len().saturating_sub(1));
        let Some(l) = levels.get(level) else { return };
        if l.format == "none" && l.text.is_empty() {
            return;
        }
        let em = mark.half_points.unwrap_or(20) * 50;
        // The marker stands where the first line starts; the text follows at the tab.
        let first = p.first.unwrap_or(0) * 5;
        let room = if l.tabbed && first < 0 { -first } else { 0 };
        s.para_level = level as u8;
        if l.format == "bullet" {
            let c = l.text.chars().next().unwrap_or('•');
            let font = l.run.latin.as_deref().unwrap_or("");
            let c = match (c, font) {
                ('o', "Courier New") => '○',
                _ => self.known_symbol(c, font),
            };
            let width = if c.is_ascii() { em / 2 } else { em };
            let bullet = Bullet {
                attr: AUTO_INDENT | 1 << 4,
                text_distance: distance(room, width, em),
                char_shape_id: u32::MAX,
                bullet_char: c,
                ..Default::default()
            };
            s.numbering_id = self.define(bullet, |i| &mut i.bullets) as u16 + 1;
            self.doc.doc_info.bullet_count = self.doc.doc_info.bullets.len() as u32;
            s.head_type = HeadType::Bullet;
        } else {
            s.numbering_id = self.numbering(id, em);
            s.head_type = HeadType::Number;
        }
        // The later lines line up with the text by themselves.
        s.indent = first.max(0) * 2;
    }

    /// The HWP numbering for Word list `id`, made on first use.
    fn numbering(&mut self, id: &str, em: i32) -> u16 {
        let lists = &self.styles.lists;
        let key = format!("list {}", lists.counters[id]);
        if let Some(&at) = self.known.get(&key) {
            return at as u16;
        }
        let mut def = Numbering {
            start_number: 1,
            level_start_numbers: [1; NUMBERING_LEVELS],
            ..Default::default()
        };
        for (i, l) in lists.nums[id].iter().enumerate() {
            let code = (0..=16).find(|&c| word_number_format(c).is_some_and(|(name, _)| name == l.format));
            if code.is_none() && !["none", "bullet", ""].contains(&l.format.as_str()) {
                self.report.lost("number format of a list replaced by 1, 2, 3");
            }
            // Word writes `%1.%2`, HWP `^1.^2`.
            def.level_formats[i] = l.text.replace('^', "").replace('%', "^");
            def.level_start_numbers[i] = l.start;
            let head = &mut def.heads[i];
            head.number_format = code.unwrap_or(0);
            head.char_shape_id = u32::MAX;
            head.attr = AUTO_INDENT | 1 << 4;
        }
        for (i, l) in lists.nums[id].iter().enumerate() {
            let text = numbering::reference_text(&def, i as u8);
            let width = text.chars().map(|c| if c.is_ascii() { em / 2 } else { em }).sum();
            let first = l.para.first.unwrap_or(0) * 5;
            let room = if l.tabbed && first < 0 { -first } else { 0 };
            def.heads[i].text_distance = distance(room, width, em);
        }
        let numberings = &mut self.doc.doc_info.numberings;
        numberings.push(def);
        let at = numberings.len();
        self.known.insert(key, at);
        at as u16
    }

    /// Borders in HWP's order: left, right, top, bottom. Returns the 1-based id.
    fn border_fill(&mut self, sides: [Option<&word::Line>; 4], fill: Option<u32>) -> u16 {
        let mut b = self.doc.doc_info.border_fills[0].clone();
        b.raw_data = None;
        b.borders = sides.map(|l| l.map_or(NO_LINE, border));
        if let Some(c) = fill {
            b.fill = Fill {
                fill_type: FillType::Solid,
                solid: Some(SolidFill {
                    background_color: c,
                    pattern_color: 0,
                    pattern_type: -1,
                }),
                ..Default::default()
            };
        }
        self.define(b, |i| &mut i.border_fills) as u16 + 1
    }
}

/// What is left of `room` after a marker of `width`, at least a small gap.
fn distance(room: i32, width: i32, em: i32) -> i16 {
    (room - width).clamp(em / 4, i16::MAX as i32) as i16
}

const NO_LINE: BorderLine = BorderLine {
    line_type: BorderLineType::None,
    width: 0,
    color: 0,
};

fn border(l: &word::Line) -> BorderLine {
    let line_type = match l.style.as_str() {
        "nil" | "none" => return NO_LINE,
        "dashed" | "dashSmallGap" => BorderLineType::Dash,
        "dotted" => BorderLineType::Dot,
        "dotDash" => BorderLineType::DashDot,
        "dotDotDash" => BorderLineType::DashDotDot,
        "double" => BorderLineType::Double,
        "triple" => BorderLineType::ThinThickThinTriple,
        "wave" => BorderLineType::Wave,
        "doubleWave" => BorderLineType::DoubleWave,
        s if s.starts_with("thinThick") => BorderLineType::ThinThickDouble,
        s if s.starts_with("thickThin") => BorderLineType::ThickThinDouble,
        _ => BorderLineType::Solid,
    };
    BorderLine {
        line_type,
        width: border_width_index(l.eighths as f64 / 8.0 * 25.4 / 72.0),
        color: l.color,
    }
}
