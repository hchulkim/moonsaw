//! Edits HWPX and DOCX files as plain text, one line for each paragraph.
//!
//! The text is only a view. `patch` finds out which lines changed and rewrites just those
//! characters in the original file, so everything the view cannot show stays as it was.
//! Objects appear as `⟦picture 1⟧`: such a mark can stay in its line, but not move or go.
//! The text of a table follows its line: `⟦1:B2⟧` starts the cell in column B and row 2 of table
//! 1, and `⟦end 1⟧` ends the table. Headings and bold show as in Markdown.

mod looks;
mod markdown;

use crate::Result;
use looks::{is_on, Looks};
use markdown::Line;
use roxmltree::Node;
use std::collections::HashMap;
use std::io::{Cursor, Read, Write};
use std::ops::Range;

/// Shows a line break inside a paragraph.
const BREAK: char = '↵';

/// The text of a file, one line for each paragraph. That of an old HWP file is the text of the HWPX
/// file it converts to, so that edits of it fit there.
pub fn text(input: &[u8]) -> Result<String> {
    if !crate::is_zip(input) {
        return text(&crate::hwpx::from_hwp(input)?.0);
    }
    let parts = Parts::read(input)?.1;
    Ok(parts.view()?.iter().map(|(_, b)| b.line().render() + "\n").collect())
}

/// Whether two texts say the same, however their Markdown is written.
pub fn same_text(a: &str, b: &str) -> bool {
    a.lines().map(Line::parse).eq(b.lines().map(Line::parse))
}

/// The file `input` with its text changed to `new`.
pub fn patch(input: &[u8], new: &str) -> Result<Vec<u8>> {
    if !crate::is_zip(input) {
        return Err("old .hwp files cannot be changed; convert this one to .hwpx first".into());
    }
    let (mut zip, mut parts) = Parts::read(input)?;
    let new: Vec<Line> = new.lines().map(Line::parse).collect();
    // First the text, then the headings, then bold: each step reads what the one before wrote.
    let changes = parts.change_text(&new)?;
    parts.apply(changes);
    let blocks = parts.view()?;
    if !blocks.iter().map(|(_, b)| b.plain()).eq(new.iter().map(|l| l.plain.clone())) {
        return Err(UNREADABLE.into());
    }
    let mut changes = parts.no_changes();
    for ((part, block), line) in blocks.iter().zip(&new) {
        if block.level != line.level {
            block.change_level(line.level, &parts.looks, &mut changes[*part])?;
            block.forget_layout(&mut changes[*part]);
        }
    }
    parts.apply(changes);
    let mut looks = parts.read_looks()?;
    let mut changes = parts.no_changes();
    for ((part, block), line) in parts.view()?.iter().zip(&new) {
        if block.change_bold(&line.bold, &mut looks, &mut changes[*part])? {
            block.forget_layout(&mut changes[*part]);
        }
    }
    parts.apply(changes);
    let added = looks.edits();
    if let Some((_, xml, changed)) = parts.styles.as_mut().filter(|_| !added.is_empty()) {
        *xml = apply(xml, added);
        *changed = true;
    }
    parts.looks = parts.read_looks()?;

    // Whatever went wrong, a file that reads differently must not replace the original.
    let blocks = parts.view()?;
    let same = |((_, block), line): (&(usize, Block), &Line)| {
        let is = block.line();
        // Letters of a bold heading style are all bold, so there `**` says nothing.
        is.level == line.level && is.plain == line.plain && (is.bold == line.bold || block.bold_heading())
    };
    if blocks.len() != new.len() || !blocks.iter().zip(&new).all(same) {
        return Err(UNREADABLE.into());
    }

    let changed: Vec<_> = parts.texts.iter().chain(&parts.styles).filter(|p| p.2).collect();
    if changed.is_empty() {
        return Ok(input.to_vec());
    }
    let mut out = zip::ZipWriter::new(Cursor::new(vec![]));
    for i in 0..zip.len() {
        let file = zip.by_index_raw(i)?;
        match changed.iter().find(|(name, _, _)| *name == file.name()) {
            Some((name, xml, _)) => {
                out.start_file(name.as_str(), zip::write::SimpleFileOptions::default())?;
                out.write_all(xml.as_bytes())?;
            }
            None => out.raw_copy_file(file)?,
        }
    }
    Ok(out.finish()?.into_inner())
}

const UNREADABLE: &str = "the changed file does not read back as the text you wrote, so nothing was saved";

/// The name of a part, its XML, and whether that changed.
type Part = (String, String, bool);

struct Parts {
    texts: Vec<Part>,
    /// Where the styles are, if the document has some.
    styles: Option<Part>,
    looks: Looks,
}

impl Parts {
    fn no_changes(&self) -> Vec<Vec<Edit>> {
        self.texts.iter().map(|_| vec![]).collect()
    }

    fn apply(&mut self, changes: Vec<Vec<Edit>>) {
        for ((_, xml, changed), edits) in self.texts.iter_mut().zip(changes) {
            if !edits.is_empty() {
                *xml = apply(xml, edits);
                *changed = true;
            }
        }
    }

    /// The lines of all parts, each with the place of its part.
    fn view(&self) -> Result<Vec<(usize, Block)>> {
        let mut objects = 0;
        let mut out = vec![];
        for (i, (_, xml, _)) in self.texts.iter().enumerate() {
            out.extend(view(xml, &self.looks, &mut objects)?.into_iter().map(|b| (i, b)));
        }
        Ok(out)
    }

    fn read_looks(&self) -> Result<Looks> {
        match &self.styles {
            Some((name, xml, _)) if name.starts_with("word/") => Looks::word(xml),
            Some((_, xml, _)) => Looks::hwpx(xml),
            None => Ok(Looks::default()),
        }
    }

    /// What changes when only the text becomes that of `new`.
    fn change_text(&self, new: &[Line]) -> Result<Vec<Vec<Edit>>> {
        let blocks = self.view()?;
        let old: Vec<String> = blocks.iter().map(|(_, b)| b.plain()).collect();
        let plain: Vec<&str> = new.iter().map(|l| &*l.plain).collect();
        let mut edits = self.no_changes();
        // The paragraph that new lines follow.
        let mut last: Option<usize> = None;
        for step in align(&old, &plain) {
            match step {
                Step::Pair(o, n) => {
                    let (part, block) = &blocks[o];
                    if old[o] != plain[n] {
                        block.change(plain[n], &mut edits[*part])?;
                        block.forget_layout(&mut edits[*part]);
                    }
                    last = Some(o);
                }
                Step::Delete(o) => {
                    let (part, block) = &blocks[o];
                    if block.fixed {
                        let line: String = old[o].chars().take(40).collect();
                        return Err(format!(
                            "line {} holds an object or a setting, so it cannot be deleted or moved: {line}",
                            o + 1
                        )
                        .into());
                    }
                    edits[*part].push((block.range.clone(), String::new()));
                    last = Some(o);
                }
                Step::Insert(n) => {
                    let near = last.unwrap_or(0);
                    let Some((part, block)) = blocks.get(near) else {
                        return Err("this document has no paragraph to add text to".into());
                    };
                    // New lines look like the closest line of their kind, text or heading.
                    let close = || blocks[..=near].iter().rev().chain(&blocks[near..]).map(|(_, b)| b);
                    let looks = close()
                        .find(|b| b.empty_copy.is_some() && b.level == new[n].level)
                        .or_else(|| close().find(|b| b.empty_copy.is_some()))
                        .ok_or("this document has no paragraph to copy")?;
                    let at = if last.is_some() {
                        block.below
                    } else {
                        Some(block.range.start)
                    };
                    let at = at.ok_or("a line cannot be added between a table and its first cell")?;
                    edits[*part].push((at..at, looks.copy(plain[n])?));
                }
            }
        }
        Ok(edits)
    }
}

type Zip<'a> = zip::ZipArchive<Cursor<&'a [u8]>>;

impl Parts {
    /// The archive and its parts that matter for editing.
    fn read(input: &[u8]) -> Result<(Zip<'_>, Self)> {
        const OTHER: &str = "only .hwpx and .docx files can be edited; this is neither";
        let mut zip = zip::ZipArchive::new(Cursor::new(input)).map_err(|_| OTHER)?;
        let section = |n: &str| n.strip_prefix("Contents/section")?.strip_suffix(".xml")?.parse::<u32>().ok();
        let mut names: Vec<String> = zip.file_names().filter(|n| section(n).is_some()).map(String::from).collect();
        names.sort_by_key(|n| section(n));
        let mut styles = "Contents/header.xml";
        if names.is_empty() {
            names.push("word/document.xml".into());
            styles = "word/styles.xml";
        }
        let mut read = |name: &str| -> Result<Part> {
            let mut xml = String::new();
            let mut file = zip.by_name(name).map_err(|_| OTHER)?;
            file.read_to_string(&mut xml).map_err(|e| format!("{name}: {e}"))?;
            Ok((name.into(), xml, false))
        };
        let texts = names.iter().map(|n| read(n)).collect::<Result<_>>()?;
        let styles = read(styles).ok();
        let mut parts = Self {
            texts,
            styles,
            looks: Looks::default(),
        };
        parts.looks = parts.read_looks()?;
        Ok((zip, parts))
    }
}

type Edit = (Range<usize>, String);

fn apply(xml: &str, mut edits: Vec<Edit>) -> String {
    edits.sort_by_key(|(r, _)| (r.start, r.end));
    let mut out = String::with_capacity(xml.len());
    let mut at = 0;
    for (range, new) in edits {
        out.push_str(&xml[at..range.start.max(at)]);
        out.push_str(&new);
        at = range.end.max(at);
    }
    out + &xml[at..]
}

/// One line of the view: a paragraph, or a Word table.
struct Block {
    range: Range<usize>,
    /// Where a new line below this one goes.
    below: Option<usize>,
    atoms: Vec<Atom>,
    /// Holds something that must not disappear with the line.
    fixed: bool,
    /// The same paragraph without content: what stands before and after new text.
    empty_copy: Option<(String, String)>,
    /// Where text goes when there is none, and what to put around it.
    hole: Option<(Range<usize>, String, String)>,
    /// Hancom's stored line positions, also of the paragraphs around the table. They are wrong
    /// once the text changes.
    layout: Vec<Range<usize>>,
    dialect: Dialect,
    /// 0 for text, 1 for the highest heading.
    level: u8,
    /// Whether the style of the paragraph is bold.
    bold_style: bool,
    /// HWPX: the letters of that style.
    style_letters: String,
    setting: Setting,
    runs: Vec<Run>,
}

/// Where a paragraph says what style it has.
enum Setting {
    None,
    /// The place of the paragraph settings, what stands around new ones, and the settings without
    /// a heading: the style, what comes before the outline level, and what comes after it.
    Word(Range<usize>, [&'static str; 2], [String; 3]),
    /// The places of the numbers for style and paragraph settings.
    Hwpx(Range<usize>, Range<usize>),
}

/// A stretch of text with the same formatting.
struct Run {
    /// Where its formatting is: the settings in Word, their number in HWPX.
    place: Range<usize>,
    looks: String,
    /// The Word settings with bold switched.
    switched: String,
    bold: bool,
    pieces: usize,
}

/// A character of the view, or the mark of an object.
struct Atom {
    shown: String,
    bold: bool,
    /// The place of its run in the paragraph.
    run: usize,
    range: Range<usize>,
    place: Place,
}

#[derive(Clone, Copy, PartialEq)]
enum Place {
    /// A character in a text element. For Word also where the tag of the element can get
    /// `xml:space`, if it has none.
    Text(Option<usize>),
    /// An element among text, as HWPX has tabs.
    InText,
    /// An element beside text elements, as Word has tabs.
    Beside,
    /// The mark of an object, which stands beside text elements.
    Mark,
    /// The mark of an object with no room for text next to it.
    Alone,
    /// The address of a cell, which is not in the file.
    Label,
}

#[derive(Clone, Copy, PartialEq)]
enum Dialect {
    Word,
    Hwpx,
}

impl Dialect {
    /// `text` as XML inside a text element.
    fn escape(self, text: &str) -> Result<String> {
        let mut out = String::new();
        for c in text.chars() {
            match (c, self) {
                ('&', _) => out.push_str("&amp;"),
                ('<', _) => out.push_str("&lt;"),
                ('>', _) => out.push_str("&gt;"),
                ('\t', Self::Word) => out.push_str(r#"</w:t><w:tab/><w:t xml:space="preserve">"#),
                ('\t', Self::Hwpx) => out.push_str(r#"<hp:tab width="4000" leader="0" type="1"/>"#),
                (BREAK, Self::Word) => out.push_str(r#"</w:t><w:br/><w:t xml:space="preserve">"#),
                (BREAK, Self::Hwpx) => out.push_str("<hp:lineBreak/>"),
                ('⟦' | '⟧', _) => return Err("⟦ and ⟧ mark objects, so they cannot be typed or changed".into()),
                (c, _) if c.is_control() || c == '\u{FFFE}' || c == '\u{FFFF}' => {
                    return Err(format!("the text has a character that documents cannot hold: {c:?}").into())
                }
                (c, _) => out.push(c),
            }
        }
        Ok(out)
    }

    /// The same as an element of its own.
    fn element(self, text: &str) -> Result<String> {
        let text = self.escape(text)?;
        Ok(match self {
            Self::Word => format!(r#"<w:t xml:space="preserve">{text}</w:t>"#),
            Self::Hwpx => format!("<hp:t>{text}</hp:t>"),
        })
    }
}

impl Block {
    /// Adds a piece of text to the last run.
    fn add(&mut self, shown: String, range: Range<usize>, place: Place) {
        let inside = !matches!(place, Place::Alone) || self.dialect == Dialect::Hwpx;
        let run = self.runs.len().wrapping_sub(1);
        let mut bold = false;
        if let Some(run) = self.runs.last_mut().filter(|_| inside) {
            run.pieces += 1;
            bold = run.bold;
        }
        self.atoms.push(Atom {
            shown,
            bold,
            run,
            range,
            place,
        });
    }

    fn plain(&self) -> String {
        self.atoms.iter().map(|a| &*a.shown).collect()
    }

    fn line(&self) -> Line {
        let plain = self.plain();
        let mut bold: Vec<bool> = self.atoms.iter().map(|a| a.bold && !self.bold_heading()).collect();
        markdown::normalize(&plain, &mut bold);
        Line {
            level: self.level,
            plain,
            bold,
        }
    }

    fn bold_heading(&self) -> bool {
        self.level > 0 && self.bold_style
    }

    fn forget_layout(&self, edits: &mut Vec<Edit>) {
        for range in &self.layout {
            // Several cells share the paragraph around their table.
            let edit = (range.clone(), String::new());
            if !edits.contains(&edit) {
                edits.push(edit);
            }
        }
    }

    /// Makes the paragraph a heading of `level`, or text for 0.
    fn change_level(&self, level: u8, looks: &Looks, edits: &mut Vec<Edit>) -> Result<()> {
        let style = looks.heading(level);
        match &self.setting {
            Setting::None => return Err("this line cannot become a heading".into()),
            Setting::Word(range, [open, close], [old, before, after]) => {
                if level > 9 {
                    return Err("Word has only nine levels of headings".into());
                }
                let (style, outline) = match style {
                    Some(style) => (format!(r#"<w:pStyle w:val="{}"/>"#, escape_attr(style)), String::new()),
                    None if level > 0 => (old.clone(), format!(r#"<w:outlineLvl w:val="{}"/>"#, level - 1)),
                    None => (old.clone(), String::new()),
                };
                let new = format!("{open}<w:pPr>{style}{before}{outline}{after}</w:pPr>{close}");
                edits.push((range.clone(), new));
            }
            Setting::Hwpx(style_at, para_at) => {
                let id = if level == 0 { Some(&*looks.normal) } else { style };
                let id = id.ok_or_else(|| format!("this document has no style for headings of level {level}"))?;
                let style = looks.styles.get(id).ok_or("this document has no styles")?;
                edits.push((style_at.clone(), id.into()));
                edits.push((para_at.clone(), style.para.clone()));
                // Letters that look like the old style get the looks of the new one. Others were
                // chosen by somebody. They only change where a heading makes them larger, as the
                // heading styles of many documents are smaller than the text.
                let of_old = |run: &Run| self.level > 0 && run.looks == self.style_letters;
                let larger = |run: &Run| level > 0 && looks.height(&style.char) > looks.height(&run.looks);
                let runs = self.runs.iter().filter(|r| of_old(r) || larger(r));
                edits.extend(runs.map(|r| (r.place.clone(), style.char.clone())));
            }
        }
        Ok(())
    }

    /// Makes exactly the letters bold for which `wanted` is true. Returns whether that is a change.
    fn change_bold(&self, wanted: &[bool], looks: &mut Looks, edits: &mut Vec<Edit>) -> Result<bool> {
        let shown = self.line().bold;
        if self.bold_heading() || shown == wanted {
            return Ok(false);
        }
        // Spaces and objects look the same either way, so they go along with their neighbours.
        let weight = |i: usize| markdown::has_weight(&self.atoms[i].shown);
        let differs = |i: usize| weight(i) && self.atoms[i].bold != wanted[i];
        let mut i = 0;
        while i < self.atoms.len() {
            if !differs(i) {
                i += 1;
                continue;
            }
            let (start, run) = (i, self.atoms[i].run);
            let mut end = i;
            while i < self.atoms.len() && self.atoms[i].run == run && (differs(i) || !weight(i)) {
                if weight(i) {
                    end = i;
                }
                i += 1;
            }
            let whole = (0..self.atoms.len()).all(|k| self.atoms[k].run != run || !weight(k) || (start..=end).contains(&k));
            let (first, last, run) = (&self.atoms[start], &self.atoms[end], &self.runs[run]);
            let switched = match self.dialect {
                Dialect::Word => run.switched.clone(),
                Dialect::Hwpx => looks.switch(&run.looks)?,
            };
            if whole {
                edits.push((run.place.clone(), switched));
                continue;
            }
            // Part of a run gets a run of its own.
            let turn = |atom: &Atom, looks: &str| match (self.dialect, atom.place) {
                (Dialect::Word, Place::Text(_)) => {
                    format!(r#"</w:t></w:r><w:r>{looks}<w:t xml:space="preserve">"#)
                }
                (Dialect::Word, _) => format!("</w:r><w:r>{looks}"),
                _ => format!(r#"</hp:t></hp:run><hp:run charPrIDRef="{looks}"><hp:t>"#),
            };
            edits.push((first.range.start..first.range.start, turn(first, &switched)));
            edits.push((last.range.end..last.range.end, turn(last, &run.looks)));
            keep_spaces(first, edits);
        }
        Ok(true)
    }

    fn copy(&self, text: &str) -> Result<String> {
        let (before, after) = self.empty_copy.as_ref().ok_or("cannot add a line here")?;
        Ok(format!("{before}{}{after}", self.dialect.element(text)?))
    }

    /// Changes the text of the paragraph to `new`.
    fn change(&self, new: &str, edits: &mut Vec<Edit>) -> Result<()> {
        let mut rest = new;
        let mut start = 0;
        let marks = self.atoms.iter().enumerate().filter(|(_, a)| a.is_mark());
        for (i, mark) in marks {
            let at = rest.find(&mark.shown).ok_or_else(|| lost_mark(&mark.shown))?;
            self.change_between(start..i, &rest[..at], edits)?;
            rest = &rest[at + mark.shown.len()..];
            start = i + 1;
        }
        self.change_between(start..self.atoms.len(), rest, edits)?;
        Ok(())
    }

    /// Changes the characters `span`, which has no marks, to `new`.
    fn change_between(&self, span: Range<usize>, new: &str, edits: &mut Vec<Edit>) -> Result<()> {
        let old = &self.atoms[span.clone()];
        let new: Vec<char> = new.chars().collect();
        let same = |(a, c): &(&Atom, &char)| a.shown.chars().eq([**c]);
        let head = old.iter().zip(&new).take_while(same).count();
        let tail = old[head..]
            .iter()
            .rev()
            .zip(new[head..].iter().rev())
            .take_while(same)
            .count();
        let gone = &old[head..old.len() - tail];
        let added: String = new[head..new.len() - tail].iter().collect();
        for atom in gone {
            edits.push((atom.range.clone(), String::new()));
            keep_spaces(atom, edits);
        }
        if added.is_empty() {
            return Ok(());
        }

        let near = span.start + head;
        // New text joins what it replaces, or else the text before it, or else the text after it.
        let before = near.checked_sub(1).map(|i| (&self.atoms[i], true));
        let after = self.atoms.get(near).map(|a| (a, false));
        let replaced = after.filter(|_| !gone.is_empty());
        let choices = [replaced, before, after];
        let text = choices.iter().flatten().find(|(a, _)| !a.is_mark());
        let beside = choices
            .iter()
            .flatten()
            .find(|(a, _)| !matches!(a.place, Place::Alone | Place::Label));
        if let Some((atom, behind)) = text.or(beside) {
            let at = if *behind { atom.range.end } else { atom.range.start };
            let xml = match atom.place {
                Place::Text(_) | Place::InText => self.dialect.escape(&added)?,
                _ => self.dialect.element(&added)?,
            };
            edits.push((at..at, xml));
            keep_spaces(atom, edits);
        } else if let (Some((range, open, close)), true) = (&self.hole, self.atoms.iter().all(|a| a.place == Place::Label)) {
            edits.push((range.clone(), format!("{open}{}{close}", self.dialect.element(&added)?)));
        } else {
            return Err("text cannot be added next to this object".into());
        }
        Ok(())
    }
}

/// Spaces at the ends of a Word text count only with an attribute on the changed element.
fn keep_spaces(atom: &Atom, edits: &mut Vec<Edit>) {
    if let Place::Text(Some(tag)) = atom.place {
        let edit = (tag..tag, r#" xml:space="preserve""#.to_string());
        if !edits.contains(&edit) {
            edits.push(edit);
        }
    }
}

fn lost_mark(mark: &str) -> String {
    format!("{mark} stands for an object, so it has to stay in its line and in its order")
}

impl Atom {
    fn is_mark(&self) -> bool {
        matches!(self.place, Place::Mark | Place::Alone | Place::Label)
    }
}

fn is(n: Node, name: &str) -> bool {
    n.is_element() && n.tag_name().name() == name
}

/// The lines of one part.
fn view(xml: &str, looks: &Looks, objects: &mut usize) -> Result<Vec<Block>> {
    let doc = roxmltree::Document::parse(xml)?;
    let root = doc.root_element();
    // Text is added with the usual prefixes, so they have to mean the usual things.
    let prefix = |p: &str, end: &str| root.lookup_namespace_uri(Some(p)).is_some_and(|u| u.ends_with(end));
    let mut out = vec![];
    let mut reader = View {
        xml,
        looks,
        objects,
        dialect: Dialect::Hwpx,
    };
    if is(root, "sec") && prefix("hp", "/paragraph") {
        for p in root.children().filter(|n| is(*n, "p")) {
            reader.hwpx(p, &[], &mut out);
        }
    } else if is(root, "document") && prefix("w", "/main") {
        reader.dialect = Dialect::Word;
        let body = root.children().find(|n| is(*n, "body")).ok_or("this document has no text")?;
        reader.word_blocks(body, &mut out);
    } else {
        return Err("this kind of document cannot be edited yet".into());
    }
    Ok(out)
}

struct View<'x> {
    xml: &'x str,
    looks: &'x Looks,
    objects: &'x mut usize,
    dialect: Dialect,
}

impl View<'_> {
    fn block(&self, n: Node) -> Block {
        Block {
            range: n.range(),
            below: Some(n.range().end),
            atoms: vec![],
            fixed: false,
            empty_copy: None,
            hole: None,
            layout: vec![],
            dialect: self.dialect,
            level: 0,
            bold_style: false,
            style_letters: String::new(),
            setting: Setting::None,
            runs: vec![],
        }
    }

    fn mark(&mut self, block: &mut Block, n: Node, name: &str) {
        *self.objects += 1;
        block.fixed = true;
        let place = if n.parent().is_some_and(|p| is(p, "r") || is(p, "run")) {
            Place::Mark
        } else {
            Place::Alone
        };
        block.add(format!("⟦{name} {}⟧", self.objects), n.range(), place);
    }

    fn char(&self, block: &mut Block, n: Node, c: char, place: Place) {
        block.add(c.into(), n.range(), place);
    }

    /// The characters of a text node, each with its place in the file.
    fn text(&mut self, block: &mut Block, n: Node, tag: Option<usize>) {
        let range = n.range();
        let raw = &self.xml[range.clone()];
        if raw.starts_with("<!") {
            return self.mark(block, n, "text");
        }
        let mut at = 0;
        while at < raw.len() {
            let c = raw[at..].chars().next().unwrap_or(' ');
            let len = match c {
                '&' => raw[at..].find(';').map_or(1, |i| i + 1),
                c => c.len_utf8(),
            };
            let shown = match &raw[at..at + len] {
                "&amp;" => '&',
                "&lt;" => '<',
                "&gt;" => '>',
                "&quot;" => '"',
                "&apos;" => '\'',
                s if s.starts_with("&#") => {
                    let code = s[2..].trim_end_matches(';');
                    let code = match code.strip_prefix('x') {
                        Some(hex) => u32::from_str_radix(hex, 16),
                        None => code.parse(),
                    };
                    code.ok().and_then(char::from_u32).unwrap_or('\u{FFFD}')
                }
                _ => c,
            };
            // Line ends in the file are only spaces, and these characters mean something here.
            let (shown, place) = match shown {
                '\n' | '\r' | '\t' => (" ".to_string(), Place::Text(tag)),
                '⟦' | '⟧' | BREAK => {
                    *self.objects += 1;
                    block.fixed = true;
                    (format!("⟦character {}⟧", self.objects), Place::Alone)
                }
                c => (c.to_string(), Place::Text(tag)),
            };
            block.add(shown, range.start + at..range.start + at + len, place);
            at += len;
        }
    }

    /// Adds a paragraph and the tables in it. `around` holds the stored lines of the paragraphs
    /// that the paragraph is in.
    fn hwpx(&mut self, p: Node, around: &[Range<usize>], out: &mut Vec<Block>) {
        let mut block = self.block(p);
        block.layout = around.to_vec();
        let mut tables = vec![];
        let mut looks = None;
        for n in p.children().filter(Node::is_element) {
            if is(n, "linesegarray") {
                block.layout.push(n.range());
                continue;
            }
            if !is(n, "run") {
                block.fixed = true;
                continue;
            }
            looks = n.attribute("charPrIDRef").or(looks);
            if let Some(char) = n.attribute_node("charPrIDRef") {
                block.runs.push(Run {
                    place: char.range_value(),
                    looks: char.value().into(),
                    switched: String::new(),
                    bold: self.looks.is_bold(char.value()),
                    pieces: 0,
                });
            }
            for c in n.children().filter(Node::is_element) {
                match c.tag_name().name() {
                    "t" => self.hwpx_text(&mut block, c),
                    "tbl" => {
                        self.mark(&mut block, c, "table");
                        tables.push((*self.objects, c));
                    }
                    "pic" => self.mark(&mut block, c, "picture"),
                    "equation" => self.mark(&mut block, c, "equation"),
                    "ctrl" if c.children().any(|x| is(x, "footNote") || is(x, "endNote")) => self.mark(&mut block, c, "note"),
                    // Settings, fields and bookmarks do not show, but have to stay.
                    "ctrl" | "secPr" => block.fixed = true,
                    _ => self.mark(&mut block, c, "object"),
                }
            }
            // Text of an empty paragraph goes into its last run.
            let range = n.range();
            let source = &self.xml[range.clone()];
            block.hole = Some(match source.strip_suffix("/>") {
                Some(tag) => (range.end - 2..range.end, ">".into(), close(tag)),
                None => {
                    let end = range.start + source.rfind("</").unwrap_or(source.len());
                    (end..end, String::new(), String::new())
                }
            });
        }
        if let (Some(style), Some(para)) = (p.attribute_node("styleIDRef"), p.attribute_node("paraPrIDRef")) {
            block.setting = Setting::Hwpx(style.range_value(), para.range_value());
            if let Some(style) = self.looks.styles.get(style.value()) {
                block.level = style.level;
                block.style_letters = style.char.clone();
                block.bold_style = style.bold == Some(true);
            }
        }
        let attr = |name: &str| escape_attr(p.attribute(name).unwrap_or("0"));
        block.empty_copy = Some((
            format!(
                r#"<hp:p id="0" paraPrIDRef="{}" styleIDRef="{}" pageBreak="0" columnBreak="0" merged="0"><hp:run charPrIDRef="{}">"#,
                attr("paraPrIDRef"),
                attr("styleIDRef"),
                escape_attr(looks.unwrap_or("0"))
            ),
            "</hp:run></hp:p>".into(),
        ));
        let (layout, looks, below) = (block.layout.clone(), block.empty_copy.clone(), block.below);
        if !tables.is_empty() {
            block.below = None;
        }
        out.push(block);
        let count = tables.len();
        for (i, (number, table)) in tables.into_iter().enumerate() {
            for part in table.children().filter(|n| is(*n, "caption") || is(*n, "tr")) {
                let cells = part.children().filter(|n| is(*n, "tc"));
                let cells = cells.chain(Some(part).filter(|n| is(*n, "caption")));
                for cell in cells {
                    let address = cell.children().find(|n| is(*n, "cellAddr"));
                    let at = |name| address.and_then(|a| a.attribute(name)?.parse().ok());
                    let label = match (at("colAddr"), at("rowAddr")) {
                        (Some(column), Some(row)) => cell_name(column, row),
                        _ => "caption".into(),
                    };
                    let Some(list) = cell.children().find(|n| is(*n, "subList")) else {
                        continue;
                    };
                    let start = out.len();
                    for p in list.children().filter(|n| is(*n, "p")) {
                        self.hwpx(p, &layout, out);
                    }
                    self.label(&mut out[start..], number, &label);
                }
            }
            out.push(self.end(table, number, below.filter(|_| i + 1 == count), looks.clone()));
        }
    }

    /// Marks the start of a cell on the first of its lines.
    fn label(&self, lines: &mut [Block], table: usize, name: &str) {
        if let Some(first) = lines.first_mut() {
            first.fixed = true;
            let at = first.range.start;
            let label = Atom {
                shown: format!("⟦{table}:{name}⟧"),
                range: at..at,
                place: Place::Label,
                bold: false,
                run: usize::MAX,
            };
            first.atoms.insert(0, label);
        }
    }

    /// The line below the last cell of a table.
    fn end(&self, table: Node, number: usize, below: Option<usize>, looks: Option<(String, String)>) -> Block {
        let mut block = self.block(table);
        block.below = below;
        block.empty_copy = looks;
        block.fixed = true;
        block.add(format!("⟦end {number}⟧"), table.range(), Place::Alone);
        block
    }

    fn hwpx_text(&mut self, block: &mut Block, t: Node) {
        for n in t.children() {
            if n.is_text() {
                self.text(block, n, None);
                continue;
            }
            if !n.is_element() {
                continue;
            }
            match n.tag_name().name() {
                "tab" => self.char(block, n, '\t', Place::InText),
                "lineBreak" => self.char(block, n, BREAK, Place::InText),
                "nbSpace" => self.char(block, n, '\u{A0}', Place::InText),
                "fwSpace" => self.char(block, n, '\u{2007}', Place::InText),
                "hyphen" => self.char(block, n, '\u{2011}', Place::InText),
                _ => block.fixed = true,
            }
        }
    }

    fn word_blocks(&mut self, parent: Node, out: &mut Vec<Block>) {
        for n in parent.children().filter(Node::is_element) {
            match n.tag_name().name() {
                "p" => {
                    let block = self.word(n);
                    // Text below a table looks like the paragraph that follows the table.
                    if let Some(end) = out.last_mut().filter(|b| b.empty_copy.is_none()) {
                        end.empty_copy = block.empty_copy.clone();
                    }
                    out.push(block);
                }
                "tbl" => self.word_table(n, out),
                "sdt" | "sdtContent" | "customXml" | "ins" | "moveTo" => self.word_blocks(n, out),
                "sectPr" | "sdtPr" | "sdtEndPr" | "customXmlPr" | "bookmarkStart" | "bookmarkEnd" | "proofErr" | "tcPr" => {}
                _ => {
                    let mut block = self.block(n);
                    self.mark(&mut block, n, "object");
                    out.push(block);
                }
            }
        }
    }

    fn word_table(&mut self, table: Node, out: &mut Vec<Block>) {
        let mut block = self.block(table);
        self.mark(&mut block, table, "table");
        block.below = None;
        out.push(block);
        let number = *self.objects;
        for (row, tr) in inside(table, "tr").into_iter().enumerate() {
            let setting = |n: Node, group: &str, name: &str| -> Option<String> {
                let group = n.children().find(|c| is(*c, group))?;
                let n = group.children().find(|c| is(*c, name))?;
                Some(n.attributes().find(|a| a.name() == "val").map_or("", |a| a.value()).into())
            };
            let count = |s: Option<String>| s.and_then(|s| s.parse::<usize>().ok());
            let mut column = count(setting(tr, "trPr", "gridBefore")).unwrap_or(0);
            for cell in inside(tr, "tc") {
                let start = out.len();
                self.word_blocks(cell, out);
                // Word wants a paragraph after a table that ends a cell.
                if let [.., before, last] = &mut out[start..] {
                    last.fixed |= before.plain().starts_with("⟦end ");
                }
                // The lower cells of a merged one are empty and do not show.
                let lower = setting(cell, "tcPr", "vMerge").is_some_and(|v| v != "restart");
                if lower && out[start..].iter().all(|b| b.atoms.is_empty()) {
                    out.truncate(start);
                }
                self.label(&mut out[start..], number, &cell_name(column, row));
                column += count(setting(cell, "tcPr", "gridSpan")).unwrap_or(1);
            }
        }
        out.push(self.end(table, number, Some(table.range().end), None));
    }

    fn word(&mut self, p: Node) -> Block {
        let mut block = self.block(p);
        let source = &self.xml[p.range()];
        let looks = p.children().find(|n| is(*n, "pPr"));
        // A new paragraph has the same looks, but does not end a section too.
        let mut ppr = String::new();
        let mut rpr = String::new();
        if let Some(looks) = looks {
            let start = looks.range().start;
            let cut = |n: Node| (n.range().start - start..n.range().end - start, String::new());
            let gone = looks.children().filter(|n| is(*n, "sectPr") || is(*n, "pPrChange")).map(cut);
            ppr = apply(&self.xml[looks.range()], gone.collect());
            block.fixed = looks.children().any(|n| is(n, "sectPr"));
            if let Some(mark) = looks.children().find(|n| is(*n, "rPr")) {
                let start = mark.range().start;
                let cut = |n: Node| (n.range().start - start..n.range().end - start, String::new());
                let tracked = ["ins", "del", "moveFrom", "moveTo", "rPrChange"];
                let gone = mark.children().filter(|n| tracked.iter().any(|t| is(*n, t))).map(cut);
                rpr = apply(&self.xml[mark.range()], gone.collect());
            }
        }
        self.word_setting(&mut block, p, looks);
        let mut last = None;
        self.word_inline(&mut block, p, &mut last);
        let run = last.unwrap_or(rpr.clone());
        block.empty_copy = Some((format!("<w:p>{ppr}<w:r>{run}"), "</w:r></w:p>".into()));
        let (open, end) = (format!("<w:r>{rpr}"), p.range().end);
        block.hole = Some(match source.strip_suffix("/>") {
            Some(tag) => (end - 2..end, format!(">{open}"), format!("</w:r>{}", close(tag))),
            None => {
                let end = p.range().start + source.rfind("</").unwrap_or(source.len());
                (end..end, open, "</w:r>".into())
            }
        });
        block
    }

    /// Finds the style of a paragraph and what its settings are without a heading.
    fn word_setting(&self, block: &mut Block, p: Node, ppr: Option<Node>) {
        let find = |name: &str| ppr.and_then(|n| n.children().find(|c| is(*c, name)).map(|c| c.id()));
        let find = |name: &str| find(name).and_then(|id| p.document().get_node(id));
        let value = |n: Node| n.attributes().find(|a| a.name() == "val").map(|a| a.value().to_string());
        let id = find("pStyle").and_then(value).unwrap_or(self.looks.normal.clone());
        let style = self.looks.styles.get(&id).cloned().unwrap_or_default();
        let outline = find("outlineLvl").and_then(value).and_then(|v| v.parse::<u8>().ok());
        block.level = match outline {
            Some(o) if o < 9 => o + 1,
            Some(_) => 0,
            None => style.level,
        };
        block.bold_style = style.bold == Some(true);

        let mut settings = [String::new(), String::new(), String::new()];
        for n in ppr.iter().flat_map(|n| n.children()).filter(Node::is_element) {
            let place = match n.tag_name().name() {
                "outlineLvl" => continue,
                "pStyle" if style.level > 0 => continue,
                "pStyle" => 0,
                "divId" | "cnfStyle" | "rPr" | "sectPr" | "pPrChange" => 2,
                _ => 1,
            };
            settings[place].push_str(&self.xml[n.range()]);
        }
        let range = p.range();
        let (range, around) = match (ppr, p.first_child()) {
            (Some(ppr), _) => (ppr.range(), ["", ""]),
            (None, Some(first)) => (first.range().start..first.range().start, ["", ""]),
            (None, None) if self.xml[range.clone()].ends_with("/>") => (range.end - 2..range.end, [">", "</w:p>"]),
            (None, None) => {
                let end = range.start + self.xml[range.clone()].rfind("</").unwrap_or(0);
                (end..end, ["", ""])
            }
        };
        block.setting = Setting::Word(range, around, settings);
    }

    /// The formatting of a run: whether it is bold, and its settings with that switched.
    fn word_looks(&self, block: &Block, r: Node, rpr: Option<Node>) -> Run {
        let value = |n: Node| {
            n.attributes()
                .find(|a| a.name() == "val")
                .map_or("", |a| a.value())
                .to_string()
        };
        let find = |name: &str| rpr.and_then(|n| n.children().find(|c| is(*c, name)).map(value));
        let style = find("rStyle").and_then(|id| self.looks.styles.get(&id)?.bold);
        let base = style.unwrap_or(block.bold_style);
        let bold = find("b").map_or(base, |b| is_on(&b));
        // The order of the settings matters to Word: bold comes after the style and the fonts.
        let (mut before, mut after) = (String::new(), String::new());
        for n in rpr
            .iter()
            .flat_map(|n| n.children())
            .filter(|n| n.is_element() && !is(*n, "b"))
        {
            let early = is(n, "rStyle") || is(n, "rFonts");
            let to = if early { &mut before } else { &mut after };
            to.push_str(&self.xml[n.range()]);
        }
        let sign = match (!bold, base) {
            (on, base) if on == base => "",
            (true, _) => "<w:b/>",
            (false, _) => r#"<w:b w:val="0"/>"#,
        };
        let start = r.first_child().map_or(r.range().start, |c| c.range().start);
        Run {
            place: rpr.map_or(start..start, |n| n.range()),
            looks: rpr.map_or(String::new(), |n| self.xml[n.range()].to_string()),
            switched: format!("<w:rPr>{before}{sign}{after}</w:rPr>"),
            bold,
            pieces: 0,
        }
    }

    /// `last` becomes the formatting of the last run.
    fn word_inline(&mut self, block: &mut Block, parent: Node, last: &mut Option<String>) {
        for n in parent.children().filter(Node::is_element) {
            match n.tag_name().name() {
                "r" => self.word_run(block, n, last),
                "hyperlink" | "ins" | "moveTo" | "smartTag" | "customXml" | "sdtContent" | "fldSimple" | "dir" | "bdo" => {
                    block.fixed |= !is(n, "ins");
                    self.word_inline(block, n, last);
                }
                "sdt" => {
                    block.fixed = true;
                    self.word_inline(block, n, last);
                }
                "oMath" | "oMathPara" => self.mark(block, n, "equation"),
                "pPr" | "proofErr" | "sdtPr" | "sdtEndPr" => {}
                // Bookmarks, comments and tracked deletions do not show, but have to stay.
                _ => block.fixed = true,
            }
        }
    }

    fn word_run(&mut self, block: &mut Block, r: Node, last: &mut Option<String>) {
        let rpr = r.children().find(|n| is(*n, "rPr"));
        *last = Some(rpr.map_or(String::new(), |n| self.xml[n.range()].to_string()));
        let run = self.word_looks(block, r, rpr);
        block.runs.push(run);
        for n in r.children().filter(Node::is_element) {
            match n.tag_name().name() {
                "t" => {
                    let preserved = n.attributes().any(|a| a.name() == "space");
                    let tag = &self.xml[n.range()];
                    let name = tag.find(|c: char| c.is_whitespace() || c == '>' || c == '/').unwrap_or(0);
                    let tag = (!preserved).then_some(n.range().start + name);
                    n.children().filter(Node::is_text).for_each(|t| self.text(block, t, tag));
                }
                "tab" => self.char(block, n, '\t', Place::Beside),
                "br" if n.attributes().any(|a| a.name() == "type" && a.value() != "textWrapping") => self.mark(block, n, "break"),
                "br" | "cr" => self.char(block, n, BREAK, Place::Beside),
                "noBreakHyphen" => self.char(block, n, '\u{2011}', Place::Beside),
                "sym" => self.mark(block, n, "symbol"),
                "footnoteReference" | "endnoteReference" => self.mark(block, n, "note"),
                "drawing" | "pict" => self.mark(block, n, "picture"),
                "object" | "AlternateContent" | "ruby" | "ptab" => self.mark(block, n, "object"),
                "rPr" | "lastRenderedPageBreak" => {}
                _ => block.fixed = true,
            }
        }
    }
}

/// The elements `name` in `parent`, also those in content controls.
fn inside<'a, 'i>(parent: Node<'a, 'i>, name: &str) -> Vec<Node<'a, 'i>> {
    let mut out = vec![];
    for n in parent.children().filter(Node::is_element) {
        if is(n, name) {
            out.push(n);
        } else if ["sdt", "sdtContent", "customXml"].iter().any(|w| is(n, w)) {
            out.extend(inside(n, name));
        }
    }
    out
}

/// The name of a cell as in a spreadsheet: B3 for the second column and third row.
fn cell_name(column: usize, row: usize) -> String {
    let mut name = String::new();
    let mut rest = column + 1;
    while rest > 0 {
        name.insert(0, (b'A' + ((rest - 1) % 26) as u8) as char);
        rest = (rest - 1) / 26;
    }
    format!("{name}{}", row + 1)
}

/// The end tag for the element that starts with `tag`.
fn close(tag: &str) -> String {
    let name = tag.trim_start_matches('<').split(|c: char| c.is_whitespace()).next();
    format!("</{}>", name.unwrap_or(""))
}

fn escape_attr(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('"', "&quot;")
}

#[derive(Debug, PartialEq)]
enum Step {
    Pair(usize, usize),
    Delete(usize),
    Insert(usize),
}

/// Pairs the old lines with the new ones, so that few lines change and none much.
fn align(old: &[String], new: &[&str]) -> Vec<Step> {
    // Lines that occur once are paired first, by their marks if they have some. This keeps the
    // work small for long documents, and no cell can be taken for another.
    let key = |line: &str| {
        if line.contains('⟦') {
            marks(line).join("⟦") + "⟦"
        } else {
            line.to_string()
        }
    };
    let mut places: HashMap<String, (Vec<usize>, Vec<usize>)> = HashMap::new();
    for (i, line) in old.iter().enumerate() {
        places.entry(key(line)).or_default().0.push(i);
    }
    for (i, line) in new.iter().enumerate() {
        places.entry(key(line)).or_default().1.push(i);
    }
    let once = |(a, b): &(Vec<usize>, Vec<usize>)| (a.len() == 1 && b.len() == 1).then(|| (a[0], b[0]));
    let mut pairs: Vec<(usize, usize)> = places.values().filter_map(once).collect();
    pairs.sort();
    let mut steps = vec![];
    let (mut i, mut j) = (0, 0);
    for (o, n) in in_order(&pairs).into_iter().chain([(old.len(), new.len())]) {
        let part = align_part(&old[i..o], &new[j..n]);
        steps.extend(part.into_iter().map(|s| match s {
            Step::Pair(a, b) => Step::Pair(a + i, b + j),
            Step::Delete(a) => Step::Delete(a + i),
            Step::Insert(b) => Step::Insert(b + j),
        }));
        if o < old.len() {
            steps.push(Step::Pair(o, n));
        }
        (i, j) = (o + 1, n + 1);
    }
    steps
}

/// The most of `pairs`, sorted by their first number, whose second numbers rise too.
fn in_order(pairs: &[(usize, usize)]) -> Vec<(usize, usize)> {
    // The best end of a chain of each length, and what comes before each pair in its chain.
    let mut ends: Vec<usize> = vec![];
    let mut before = vec![None; pairs.len()];
    for (i, pair) in pairs.iter().enumerate() {
        let length = ends.partition_point(|&e| pairs[e].1 < pair.1);
        before[i] = length.checked_sub(1).map(|l| ends[l]);
        match ends.get_mut(length) {
            Some(end) => *end = i,
            None => ends.push(i),
        }
    }
    let mut chain = vec![];
    let mut at = ends.last().copied();
    while let Some(i) = at {
        chain.push(pairs[i]);
        at = before[i];
    }
    chain.reverse();
    chain
}

fn marks(line: &str) -> Vec<&str> {
    line.split('⟦').skip(1).map(|m| m.split('⟧').next().unwrap_or("")).collect()
}

fn align_part(old: &[String], new: &[&str]) -> Vec<Step> {
    let head = old.iter().zip(new).take_while(|(o, n)| o == *n).count();
    let tail = old[head..]
        .iter()
        .rev()
        .zip(new[head..].iter().rev())
        .take_while(|(o, n)| o == *n)
        .count();
    let (o, n) = (&old[head..old.len() - tail], &new[head..new.len() - tail]);
    let mut steps: Vec<Step> = (0..head).map(|i| Step::Pair(i, i)).collect();

    // Where the change is too large to compare every pair, lines are paired in order.
    if o.len().saturating_mul(n.len()) > 4_000_000 {
        let both = o.len().min(n.len());
        steps.extend((0..both).map(|i| Step::Pair(head + i, head + i)));
        steps.extend((both..o.len()).map(|i| Step::Delete(head + i)));
        steps.extend((both..n.len()).map(|i| Step::Insert(head + i)));
    } else {
        const GAP: u32 = 60;
        let width = n.len() + 1;
        // The least cost from each pair of positions to the end.
        let mut cost = vec![0u32; (o.len() + 1) * width];
        let mut pair = vec![0u32; o.len() * n.len()];
        for i in (0..=o.len()).rev() {
            for j in (0..=n.len()).rev() {
                let mut best = u32::MAX;
                if i < o.len() {
                    best = GAP + cost[(i + 1) * width + j];
                }
                if j < n.len() {
                    best = best.min(GAP + cost[i * width + j + 1]);
                }
                if i < o.len() && j < n.len() {
                    let change = difference(&o[i], n[j]);
                    pair[i * n.len() + j] = change;
                    best = best.min(change + cost[(i + 1) * width + j + 1]);
                }
                cost[i * width + j] = if best == u32::MAX { 0 } else { best };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < o.len() || j < n.len() {
            let here = cost[i * width + j];
            if i < o.len() && j < n.len() && here == pair[i * n.len() + j] + cost[(i + 1) * width + j + 1] {
                steps.push(Step::Pair(head + i, head + j));
                (i, j) = (i + 1, j + 1);
            } else if i < o.len() && here == GAP + cost[(i + 1) * width + j] {
                steps.push(Step::Delete(head + i));
                i += 1;
            } else {
                steps.push(Step::Insert(head + j));
                j += 1;
            }
        }
    }
    steps.extend((0..tail).map(|i| Step::Pair(old.len() - tail + i, new.len() - tail + i)));
    steps
}

/// How much of a line changed, from 0 to 100. Lines with different objects never pair.
fn difference(old: &str, new: &str) -> u32 {
    if old == new {
        return 0;
    }
    if (old.contains('⟦') || new.contains('⟦')) && marks(old) != marks(new) {
        return 1000;
    }
    let (a, b): (Vec<char>, Vec<char>) = (old.chars().collect(), new.chars().collect());
    let head = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let tail = a[head..]
        .iter()
        .rev()
        .zip(b[head..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let longest = a.len().max(b.len()) as u32;
    // At least 1, so that an unchanged line is always the better partner.
    (100 - (head + tail) as u32 * 100 / longest).max(1)
}
