//! Edits HWPX and DOCX files as plain text, one line for each paragraph.
//!
//! The text is only a view. `patch` finds out which lines changed and rewrites just those
//! characters in the original file, so everything the view cannot show stays as it was.
//! Objects appear as `⟦picture 1⟧`: such a mark can stay in its line, but not move or go.
//! The text of a table follows its line: `⟦1:B2⟧` starts the cell in column B and row 2 of table
//! 1, and `⟦end 1⟧` ends the table.

use crate::Result;
use roxmltree::Node;
use std::collections::HashMap;
use std::io::{Cursor, Read, Write};
use std::ops::Range;

/// Shows a line break inside a paragraph.
const BREAK: char = '↵';

/// The text of a file, one line for each paragraph.
pub fn text(input: &[u8]) -> Result<String> {
    let mut objects = 0;
    let mut out = String::new();
    for (_, xml) in parts(input)?.1 {
        for block in view(&xml, &mut objects)? {
            out.push_str(&block.line());
            out.push('\n');
        }
    }
    Ok(out)
}

/// The file `input` with its text changed to `new`.
pub fn patch(input: &[u8], new: &str) -> Result<Vec<u8>> {
    let (mut zip, parts) = parts(input)?;
    let new: Vec<&str> = new.lines().collect();
    let mut objects = 0;
    let mut blocks = vec![];
    for (part, (_, xml)) in parts.iter().enumerate() {
        blocks.extend(view(xml, &mut objects)?.into_iter().map(|b| (part, b)));
    }
    let old: Vec<String> = blocks.iter().map(|(_, b)| b.line()).collect();

    let mut edits: Vec<Vec<Edit>> = parts.iter().map(|_| vec![]).collect();
    // The paragraph that new lines follow and take their looks from.
    let mut last: Option<usize> = None;
    for step in align(&old, &new) {
        match step {
            Step::Pair(o, n) => {
                let (part, block) = &blocks[o];
                if old[o] != new[n] {
                    block.change(new[n], &mut edits[*part])?;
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
                let looks = blocks[..=near]
                    .iter()
                    .rev()
                    .chain(&blocks[near..])
                    .find(|(_, b)| b.empty_copy.is_some());
                let (_, looks) = looks.ok_or("this document has no paragraph to copy")?;
                let at = if last.is_some() {
                    block.below
                } else {
                    Some(block.range.start)
                };
                let at = at.ok_or("a line cannot be added between a table and its first cell")?;
                edits[*part].push((at..at, looks.copy(new[n])?));
            }
        }
    }

    let mut changed = vec![];
    for ((name, xml), edits) in parts.iter().zip(edits) {
        if !edits.is_empty() {
            changed.push((name.as_str(), apply(xml, edits)));
        }
    }
    if changed.is_empty() {
        return Ok(input.to_vec());
    }
    let mut out = zip::ZipWriter::new(Cursor::new(vec![]));
    for i in 0..zip.len() {
        let file = zip.by_index_raw(i)?;
        match changed.iter().find(|(name, _)| *name == file.name()) {
            Some((name, xml)) => {
                let options = zip::write::SimpleFileOptions::default().large_file(false);
                out.start_file(*name, options)?;
                out.write_all(xml.as_bytes())?;
            }
            None => out.raw_copy_file(file)?,
        }
    }
    let bytes = out.finish()?.into_inner();
    // Whatever went wrong, a file that reads differently must not replace the original.
    if text(&bytes)?.lines().ne(new.iter().copied()) {
        return Err("the changed file does not read back as the text you wrote, so nothing was saved".into());
    }
    Ok(bytes)
}

type Zip<'a> = zip::ZipArchive<Cursor<&'a [u8]>>;

/// The archive and its parts that hold the text: name and XML.
fn parts(input: &[u8]) -> Result<(Zip<'_>, Vec<(String, String)>)> {
    let mut zip =
        zip::ZipArchive::new(Cursor::new(input)).map_err(|_| "only .hwpx and .docx files can be edited; this is neither")?;
    let section = |n: &str| n.strip_prefix("Contents/section")?.strip_suffix(".xml")?.parse::<u32>().ok();
    let mut names: Vec<String> = zip.file_names().filter(|n| section(n).is_some()).map(String::from).collect();
    names.sort_by_key(|n| section(n));
    if names.is_empty() {
        names.push("word/document.xml".into());
    }
    let mut parts = vec![];
    for name in names {
        let mut xml = String::new();
        zip.by_name(&name)
            .map_err(|_| "only .hwpx and .docx files can be edited; this is neither")?
            .read_to_string(&mut xml)
            .map_err(|e| format!("{name}: {e}"))?;
        parts.push((name, xml));
    }
    Ok((zip, parts))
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
}

/// A character of the view, or the mark of an object.
struct Atom {
    shown: String,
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
    fn line(&self) -> String {
        self.atoms.iter().map(|a| &*a.shown).collect()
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
        for range in &self.layout {
            // Several cells share the paragraph around their table.
            let edit = (range.clone(), String::new());
            if !edits.contains(&edit) {
                edits.push(edit);
            }
        }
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
fn view(xml: &str, objects: &mut usize) -> Result<Vec<Block>> {
    let doc = roxmltree::Document::parse(xml)?;
    let root = doc.root_element();
    // Text is added with the usual prefixes, so they have to mean the usual things.
    let prefix = |p: &str, end: &str| root.lookup_namespace_uri(Some(p)).is_some_and(|u| u.ends_with(end));
    let mut out = vec![];
    let mut reader = View {
        xml,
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
        }
    }

    fn mark(&mut self, block: &mut Block, n: Node, name: &str) {
        *self.objects += 1;
        block.fixed = true;
        block.atoms.push(Atom {
            shown: format!("⟦{name} {}⟧", self.objects),
            range: n.range(),
            place: if n.parent().is_some_and(|p| is(p, "r") || is(p, "run")) {
                Place::Mark
            } else {
                Place::Alone
            },
        });
    }

    fn char(&self, block: &mut Block, n: Node, c: char, place: Place) {
        block.atoms.push(Atom {
            shown: c.into(),
            range: n.range(),
            place,
        });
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
            block.atoms.push(Atom {
                shown,
                range: range.start + at..range.start + at + len,
                place,
            });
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
        block.atoms.push(Atom {
            shown: format!("⟦end {number}⟧"),
            range: table.range(),
            place: Place::Alone,
        });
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
                    last.fixed |= before.line().starts_with("⟦end ");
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
