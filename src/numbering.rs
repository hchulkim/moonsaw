//! Bullets and automatic numbers: keeps HWP's counters and maps them to Word lists.
//!
//! HWP and Word count differently (HWP carries upper levels into a new list and resumes old
//! lists). So this tracks what HWP shows and what Word would show, and starts a new Word list
//! whenever the two would differ. Numbers Word has no format for are returned as plain text.

use rhwp::model::paragraph::NumberingRestart;
use rhwp::model::style::{Numbering, NUMBERING_LEVELS};
use rhwp::renderer::{format_number, NumberFormat};
use std::collections::HashMap;
use std::fmt::Write as _;

/// Word lists have nine levels, HWP has ten.
const WORD_LEVELS: usize = 9;

/// What stands in front of a paragraph.
#[derive(Debug, PartialEq)]
pub enum Marker {
    /// An item of a real Word list.
    List { num_id: usize, level: usize, text: String },
    /// Word cannot generate this number, so its text has to be written out.
    Plain(String),
    /// The level counts but shows nothing.
    Empty,
}

impl Marker {
    pub fn text(&self) -> &str {
        match self {
            Self::List { text, .. } | Self::Plain(text) => text,
            Self::Empty => "",
        }
    }
}

type Counts = [u32; NUMBERING_LEVELS];

#[derive(Clone, Copy, Default)]
struct Progress {
    /// Items seen at each level; 0 means none yet.
    counts: Counts,
    /// Start values set by the text itself; 0 means use the definition.
    starts: Counts,
}

/// HWP's counters for one text flow. The body is one flow; each text box and note is its own.
#[derive(Default)]
struct Flow {
    id: Option<u16>,
    now: Progress,
    left: HashMap<u16, Progress>,
}

impl Flow {
    /// Count one paragraph and return the value of every level.
    fn step(&mut self, id: u16, level: usize, restart: Option<NumberingRestart>, def: &Numbering) -> Counts {
        if self.id != Some(id) {
            if let Some(old) = self.id.replace(id) {
                self.left.insert(old, self.now);
            }
            match self.left.get(&id) {
                Some(saved) => self.now = *saved,
                // A list seen for the first time keeps the upper levels of the one before it.
                None => {
                    self.now.counts[level..].fill(0);
                    self.now.starts[level..].fill(0);
                }
            }
        }
        let Progress { counts, starts } = &mut self.now;
        if let Some(NumberingRestart::NewStart(n)) = restart {
            starts[level] = n.max(1);
            counts[level] = 0;
        }
        // Levels skipped on the way down count as their first item.
        if let Some(parent) = counts[..level].iter().rposition(|&n| n > 0) {
            counts[parent + 1..level].fill(1);
        }
        counts[level] += 1;
        counts[level + 1..].fill(0);
        starts[level + 1..].fill(0);
        std::array::from_fn(|i| {
            let start = if starts[i] > 0 {
                starts[i]
            } else {
                def.level_start_numbers[i]
            };
            if counts[i] > 0 {
                start.saturating_sub(1).saturating_add(counts[i])
            } else {
                start
            }
        })
    }
}

/// How far a Word list has counted at one level.
#[derive(Clone, Copy, PartialEq)]
enum Seen {
    No,
    /// Shown only as part of a deeper number. Whether the next item repeats the start value
    /// differs between programs, so such a level is never continued.
    AsParent,
    Item(u32),
}

struct WordList {
    num_id: usize,
    starts: Counts,
    seen: [Seen; WORD_LEVELS],
}

impl WordList {
    /// The values Word would show for a new item at `level`, if they are certain.
    fn next(&self, level: usize) -> Option<Counts> {
        let mut values = self.starts;
        for (value, seen) in values.iter_mut().zip(self.seen).take(level) {
            if let Seen::Item(n) = seen {
                *value = n;
            }
        }
        match self.seen[level] {
            Seen::No => {}
            Seen::AsParent => return None,
            Seen::Item(n) => values[level] = n + 1,
        }
        Some(values)
    }

    fn step(&mut self, level: usize, value: u32) {
        for seen in &mut self.seen[..level] {
            if *seen == Seen::No {
                *seen = Seen::AsParent;
            }
        }
        self.seen[level] = Seen::Item(value);
        self.seen[level + 1..].fill(Seen::No);
    }
}

/// All lists of a document, collected while its text is written.
#[derive(Default)]
pub struct Lists {
    flow: Flow,
    outer: Vec<Flow>,
    /// The Word list in use for an HWP definition. The flag is `tabbed`.
    numbers: HashMap<(u16, bool), WordList>,
    bullets: HashMap<(u16, bool), usize>,
    definitions: Vec<String>,
}

impl Lists {
    /// Text boxes and notes count on their own; `leave` returns to the text around them.
    pub fn enter(&mut self) {
        self.outer.push(std::mem::take(&mut self.flow));
    }

    pub fn leave(&mut self) {
        self.flow = self.outer.pop().unwrap_or_default();
    }

    /// Count a numbered paragraph. `rpr` gives the run properties of a character shape.
    pub fn number(
        &mut self,
        def: &Numbering,
        id: u16,
        level: u8,
        restart: Option<NumberingRestart>,
        tabbed: bool,
        rpr: impl Fn(u32) -> String,
    ) -> Marker {
        let level = (level as usize).min(NUMBERING_LEVELS - 1);
        let values = self.flow.step(id, level, restart, def);
        let text = expand(def, level, &values);
        if text.is_empty() {
            return Marker::Empty;
        }
        if !word_can_show(def, level, &values) {
            return Marker::Plain(text);
        }
        let shown = shown_levels(def, level);
        let same = |word: Counts| shown.iter().all(|&i| word[i] == values[i]);
        let key = (id, tabbed);
        if !self.numbers.get(&key).and_then(|l| l.next(level)).is_some_and(same) {
            let mut starts = def.level_start_numbers;
            starts[..=level].copy_from_slice(&values[..=level]);
            let num_id = self.define(tabbed, |i| {
                let format = word_format(def, i).map_or("decimal", |(name, _)| name);
                let text = word_text(def, i).unwrap_or_default();
                (starts[i], format, text, rpr(def.heads[i].char_shape_id))
            });
            let seen = [Seen::No; WORD_LEVELS];
            self.numbers.insert(key, WordList { num_id, starts, seen });
        }
        let list = self.numbers.get_mut(&key).expect("inserted above");
        // A level that is not shown may differ from HWP; keep Word's own count for it.
        let value = list.next(level).map_or(values[level], |v| v[level]);
        list.step(level, value);
        Marker::List {
            num_id: list.num_id,
            level,
            text,
        }
    }

    pub fn bullet(&mut self, id: u16, level: u8, symbol: char, tabbed: bool, rpr: &str) -> Marker {
        let text = symbol.to_string();
        let num_id = match self.bullets.get(&(id, tabbed)) {
            Some(&n) => n,
            None => {
                let n = self.define(tabbed, |_| (1, "bullet", text.clone(), rpr.to_string()));
                self.bullets.insert((id, tabbed), n);
                n
            }
        };
        Marker::List {
            num_id,
            level: (level as usize).min(WORD_LEVELS - 1),
            text,
        }
    }

    /// Add a Word list; `level` gives start value, number format, text and run properties.
    fn define(&mut self, tabbed: bool, level: impl Fn(usize) -> (u32, &'static str, String, String)) -> usize {
        let suffix = if tabbed { "tab" } else { "space" };
        let mut xml = String::new();
        for i in 0..WORD_LEVELS {
            let (start, format, text, rpr) = level(i);
            let _ = write!(
                xml,
                r#"<w:lvl w:ilvl="{i}"><w:start w:val="{start}"/><w:numFmt w:val="{format}"/><w:suff w:val="{suffix}"/><w:lvlText w:val="{}"/><w:lvlJc w:val="left"/>{rpr}</w:lvl>"#,
                crate::docx::escape(&text)
            );
        }
        self.definitions.push(xml);
        self.definitions.len()
    }

    /// The body of numbering.xml, or `None` if the document has no lists.
    pub fn xml(&self) -> Option<String> {
        if self.definitions.is_empty() {
            return None;
        }
        // One definition per list: Word lets lists that share a definition count together.
        let mut out = String::new();
        for (i, levels) in self.definitions.iter().enumerate() {
            let n = i + 1;
            let _ = write!(
                out,
                r#"<w:abstractNum w:abstractNumId="{n}"><w:nsid w:val="{:08X}"/><w:multiLevelType w:val="multilevel"/>{levels}</w:abstractNum>"#,
                0x4D53_0000 + n
            );
        }
        for n in 1..=self.definitions.len() {
            let _ = write!(out, r#"<w:num w:numId="{n}"><w:abstractNumId w:val="{n}"/></w:num>"#);
        }
        Some(out)
    }
}

/// The outline HWP uses when the document defines none: `1.`, `1.1.`, `1.1.1.`
pub fn default_outline() -> Numbering {
    let mut def = Numbering {
        level_start_numbers: [1; NUMBERING_LEVELS],
        ..Default::default()
    };
    def.level_formats.fill("^N".into());
    for head in &mut def.heads {
        head.attr = AUTO_INDENT;
        head.text_distance = 50;
        head.char_shape_id = u32::MAX;
    }
    def
}

/// Paragraph head attributes: later lines align with the text of the first line.
pub const AUTO_INDENT: u32 = 1 << 3;

enum Piece {
    Text(char),
    Level(usize),
}

/// HWP formats: `^1`..`^9` and `^:` are levels 1 to 10, `^n` is the path `1.2.3`, `^N` adds a dot.
fn pieces(format: &str, level: usize) -> Vec<Piece> {
    let mut out = vec![];
    let mut chars = format.chars();
    while let Some(ch) = chars.next() {
        if ch != '^' {
            out.push(Piece::Text(ch));
            continue;
        }
        match chars.next() {
            Some(d @ '1'..=':') => out.push(Piece::Level(d as usize - '1' as usize)),
            Some(n @ ('n' | 'N')) => {
                for i in 0..=level {
                    if i > 0 {
                        out.push(Piece::Text('.'));
                    }
                    out.push(Piece::Level(i));
                }
                if n == 'N' {
                    out.push(Piece::Text('.'));
                }
            }
            Some(other) => out.push(Piece::Text(other)),
            None => {}
        }
    }
    out
}

fn expand(def: &Numbering, level: usize, values: &Counts) -> String {
    let mut out = String::new();
    for piece in pieces(&def.level_formats[level], level) {
        match piece {
            Piece::Text(c) => out.push(c),
            Piece::Level(i) => {
                let format = NumberFormat::from_hwp_format(def.heads[i].number_format);
                // HWP itself counts in 16 bits.
                out.push_str(&format_number(values[i] as u16, format));
            }
        }
    }
    out
}

/// The number with 1 at every level. HWP reserves this much room whatever the number is.
pub fn reference_text(def: &Numbering, level: u8) -> String {
    expand(def, (level as usize).min(NUMBERING_LEVELS - 1), &[1; NUMBERING_LEVELS])
}

fn shown_levels(def: &Numbering, level: usize) -> Vec<usize> {
    pieces(&def.level_formats[level], level)
        .iter()
        .filter_map(|p| match p {
            Piece::Level(i) => Some(*i),
            Piece::Text(_) => None,
        })
        .collect()
}

/// Word's name for a level's number format, and the last value both programs write alike.
fn word_format(def: &Numbering, level: usize) -> Option<(&'static str, u32)> {
    word_number_format(def.heads[level].number_format)
}

/// The same for an HWP number format code.
pub fn word_number_format(code: u8) -> Option<(&'static str, u32)> {
    Some(match NumberFormat::from_hwp_format(code) {
        NumberFormat::Digit => ("decimal", u16::MAX as u32),
        NumberFormat::CircledDigit => ("decimalEnclosedCircle", 20),
        NumberFormat::RomanUpper => ("upperRoman", 3999),
        NumberFormat::RomanLower => ("lowerRoman", 3999),
        NumberFormat::LatinUpper => ("upperLetter", 26),
        NumberFormat::LatinLower => ("lowerLetter", 26),
        NumberFormat::HangulGaNaDa => ("ganada", 14),
        NumberFormat::HangulJamo => ("chosung", 14),
        NumberFormat::HangulNumber => ("koreanDigital", 9),
        NumberFormat::HanjaNumber => ("japaneseCounting", 99),
        NumberFormat::CircledHanjaNumber => ("ideographEnclosedCircle", 10),
        NumberFormat::HanjaGapEul => ("ideographTraditional", 10),
        _ => return None,
    })
}

/// A level's text in Word's syntax, `%1.%2`, if Word can express it.
fn word_text(def: &Numbering, level: usize) -> Option<String> {
    let mut out = String::new();
    for piece in pieces(&def.level_formats[level], level) {
        match piece {
            // Word has no escape for a literal percent sign.
            Piece::Text('%') => return None,
            Piece::Text(c) => out.push(c),
            Piece::Level(i) if i <= level && i < WORD_LEVELS => {
                word_format(def, i)?;
                let _ = write!(out, "%{}", i + 1);
            }
            Piece::Level(_) => return None,
        }
    }
    Some(out)
}

fn word_can_show(def: &Numbering, level: usize, values: &Counts) -> bool {
    level < WORD_LEVELS
        && word_text(def, level).is_some()
        && shown_levels(def, level)
            .iter()
            .all(|&i| word_format(def, i).is_some_and(|(_, last)| (1..=last).contains(&values[i])))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn def(formats: &[(&str, u8)]) -> Numbering {
        let mut d = Numbering {
            level_start_numbers: [1; NUMBERING_LEVELS],
            ..Default::default()
        };
        for (i, (text, code)) in formats.iter().enumerate() {
            d.level_formats[i] = (*text).into();
            d.heads[i].number_format = *code;
        }
        d
    }

    fn add(l: &mut Lists, d: &Numbering, id: u16, level: u8) -> Marker {
        l.number(d, id, level, None, true, |_| String::new())
    }

    fn list(m: &Marker) -> usize {
        match m {
            Marker::List { num_id, .. } => *num_id,
            other => panic!("not a list: {other:?}"),
        }
    }

    #[test]
    fn deeper_levels_restart_within_one_word_list() {
        let d = def(&[("^1.", 0), ("^2.", 8), ("(^1-^3)", 0)]);
        let mut l = Lists::default();
        let got: Vec<Marker> = [0, 1, 1, 0, 1, 2].iter().map(|&n| add(&mut l, &d, 1, n)).collect();
        let text: Vec<&str> = got.iter().map(Marker::text).collect();
        assert_eq!(text, ["1.", "가.", "나.", "2.", "가.", "(2-1)"]);
        assert!(got.iter().all(|m| list(m) == 1));
        assert!(l.xml().unwrap().contains(r#"<w:lvlText w:val="(%1-%3)"/>"#));
    }

    #[test]
    fn restart_starts_a_new_word_list_and_old_lists_resume() {
        let d = def(&[("^1)", 0)]);
        let mut l = Lists::default();
        assert_eq!(list(&add(&mut l, &d, 1, 0)), 1);
        let m = l.number(&d, 1, 0, Some(NumberingRestart::NewStart(5)), true, |_| String::new());
        assert_eq!((m.text(), list(&m)), ("5)", 2));
        assert!(l.xml().unwrap().contains(r#"<w:start w:val="5"/>"#));
        assert_eq!(add(&mut l, &d, 2, 0).text(), "1)");
        let m = add(&mut l, &d, 1, 0);
        assert_eq!((m.text(), list(&m)), ("6)", 2));
    }

    #[test]
    fn numbers_word_cannot_show_become_text() {
        let d = def(&[("^1", 9), ("^2.", 8)]);
        let mut l = Lists::default();
        assert_eq!(add(&mut l, &d, 1, 0), Marker::Plain("㉮".into()));
        for _ in 0..14 {
            assert!(matches!(add(&mut l, &d, 1, 1), Marker::List { .. }));
        }
        // HWP continues with 거 after 하; Word does not.
        assert_eq!(add(&mut l, &d, 1, 1), Marker::Plain("거.".into()));
    }

    #[test]
    fn text_boxes_do_not_disturb_the_body() {
        let d = def(&[("^1.", 0)]);
        let mut l = Lists::default();
        add(&mut l, &d, 1, 0);
        l.enter();
        assert_eq!(add(&mut l, &d, 1, 0).text(), "1.");
        l.leave();
        assert_eq!(add(&mut l, &d, 1, 0).text(), "2.");
    }

    #[test]
    fn a_level_only_seen_as_parent_is_not_continued() {
        let d = def(&[("^1.", 0), ("^1.^2", 0)]);
        let mut l = Lists::default();
        let first = add(&mut l, &d, 1, 1);
        let second = add(&mut l, &d, 1, 0);
        assert_eq!((first.text(), second.text()), ("1.1", "1."));
        assert_ne!(list(&first), list(&second));
    }
}
