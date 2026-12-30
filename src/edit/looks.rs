//! What the styles of a document say about headings and bold.

use super::{is, Edit};
use crate::Result;
use roxmltree::Node;
use std::collections::HashMap;

#[derive(Clone, Default)]
pub struct Style {
    pub level: u8,
    pub bold: Option<bool>,
    /// HWPX: the paragraph and character settings that belong to the style.
    pub para: String,
    pub char: String,
}

#[derive(Default)]
pub struct Looks {
    pub styles: HashMap<String, Style>,
    /// The style of paragraphs that name none.
    pub normal: String,
    /// The style for each heading level.
    headings: HashMap<u8, String>,
    /// HWPX character settings: whether they are bold, and their XML without the number.
    chars: HashMap<String, (bool, String)>,
    /// The size of the letters with these settings.
    heights: HashMap<String, u32>,
    /// The same settings with bold switched.
    switched: HashMap<String, String>,
    last: u32,
    count: usize,
    added: String,
    /// Where new character settings and their count go.
    end: usize,
    counter: Option<std::ops::Range<usize>>,
}

fn attr<'a>(n: Node<'a, '_>, name: &str) -> Option<&'a str> {
    n.attributes().find(|a| a.name() == name).map(|a| a.value())
}

/// The level in a name such as `heading 2` or `개요 2`.
fn named(name: &str) -> u8 {
    let name = name.to_lowercase();
    let number = ["heading ", "개요 ", "outline "].iter().find_map(|p| name.strip_prefix(p));
    number
        .and_then(|n| n.parse().ok())
        .filter(|n| (1..=10).contains(n))
        .unwrap_or(0)
}

impl Looks {
    pub fn word(xml: &str) -> Result<Self> {
        let mut out = Self::default();
        let doc = roxmltree::Document::parse(xml)?;
        let styles: Vec<_> = doc.root_element().children().filter(|n| is(*n, "style")).collect();
        let by_id: HashMap<_, _> = styles.iter().filter_map(|s| Some((attr(*s, "styleId")?, *s))).collect();
        let find = |s: Node<'_, '_>, name: &str| s.children().find(|n| is(*n, name)).map(|n| n.id());
        let setting = |s: Node, group: &str, name: &str| -> Option<String> {
            let group = doc.get_node(find(s, group)?)?;
            let n = doc.get_node(find(group, name)?)?;
            Some(attr(n, "val").unwrap_or("").to_string())
        };
        let value = |s: Node, name: &str| find(s, name).and_then(|id| attr(doc.get_node(id)?, "val"));
        for (id, style) in &by_id {
            let mut chain = vec![*style];
            while let Some(next) = value(chain[chain.len() - 1], "basedOn").and_then(|b| by_id.get(b)) {
                if chain.len() > 20 {
                    break;
                }
                chain.push(*next);
            }
            let outline = chain.iter().find_map(|s| setting(*s, "pPr", "outlineLvl"));
            let bold = chain.iter().find_map(|s| setting(*s, "rPr", "b"));
            let level = match outline.and_then(|o| o.parse::<u8>().ok()) {
                Some(o) => {
                    if o < 9 {
                        o + 1
                    } else {
                        0
                    }
                }
                None => named(value(*style, "name").unwrap_or("")),
            };
            let paragraph = attr(*style, "type") == Some("paragraph");
            if paragraph && matches!(attr(*style, "default"), Some("1" | "true" | "on")) {
                out.normal = id.to_string();
            }
            let level = if paragraph { level } else { 0 };
            // The built-in heading is a better choice than another style of its level.
            if level > 0 && (named(value(*style, "name").unwrap_or("")) == level || !out.headings.contains_key(&level)) {
                out.headings.insert(level, id.to_string());
            }
            let bold = bold.map(|b| is_on(&b));
            out.styles.insert(
                id.to_string(),
                Style {
                    level,
                    bold,
                    ..Default::default()
                },
            );
        }
        Ok(out)
    }

    pub fn hwpx(xml: &str) -> Result<Self> {
        let mut out = Self::default();
        let doc = roxmltree::Document::parse(xml)?;
        for n in doc.descendants().filter(|n| is(*n, "charPr")) {
            let Some(id) = n.attribute_node("id") else { continue };
            let start = n.range().start;
            let mut raw = xml[n.range()].to_string();
            let bold = n.children().find(|c| is(*c, "bold"));
            let before = ["fontRef", "ratio", "spacing", "relSz", "offset", "italic"];
            let at = n
                .children()
                .filter(|c| before.iter().any(|b| is(*c, b)))
                .map(|c| c.range().end)
                .max();
            let mut other = raw.clone();
            match (bold, at) {
                (Some(b), _) => other.replace_range(b.range().start - start..b.range().end - start, ""),
                (None, Some(at)) => other.insert_str(at - start, "<hh:bold/>"),
                _ => continue,
            }
            let number = id.range_value().start - start..id.range_value().end - start;
            raw.replace_range(number.clone(), "");
            other.replace_range(number, "");
            out.last = out.last.max(id.value().parse().unwrap_or(0));
            out.count += 1;
            out.end = n.range().end;
            out.counter = n.parent().and_then(|p| p.attribute_node("itemCnt")).map(|a| a.range_value());
            out.switched.insert(id.value().into(), other);
            let height = attr(n, "height").and_then(|h| h.parse().ok());
            out.heights.insert(id.value().into(), height.unwrap_or(1000));
            out.chars.insert(id.value().into(), (bold.is_some(), raw));
        }
        for n in doc.descendants().filter(|n| is(*n, "style")) {
            let get = |name| attr(n, name).unwrap_or("").to_string();
            let level = named(&get("name")).max(named(&get("engName")));
            let style = Style {
                level,
                bold: Some(out.is_bold(&get("charPrIDRef"))),
                para: get("paraPrIDRef"),
                char: get("charPrIDRef"),
            };
            if out.normal.is_empty() {
                out.normal = get("id");
            }
            if level > 0 {
                out.headings.entry(level).or_insert(get("id"));
            }
            out.styles.insert(get("id"), style);
        }
        Ok(out)
    }

    pub fn heading(&self, level: u8) -> Option<&str> {
        self.headings.get(&level).map(|s| &**s)
    }

    pub fn height(&self, char: &str) -> u32 {
        self.heights.get(char).copied().unwrap_or(0)
    }

    pub fn is_bold(&self, char: &str) -> bool {
        self.chars.get(char).is_some_and(|c| c.0)
    }

    /// The number of the character settings that differ from `char` only in bold.
    pub fn switch(&mut self, char: &str) -> Result<String> {
        let wanted = self
            .switched
            .get(char)
            .ok_or("this document does not say how its letters look")?
            .clone();
        // The smallest number, so that the same change always gives the same file.
        let same = self.chars.iter().filter(|(_, c)| c.1 == wanted);
        if let Some(id) = same
            .map(|(id, _)| id.clone())
            .min_by_key(|id| id.parse::<u32>().unwrap_or(u32::MAX))
        {
            return Ok(id);
        }
        self.last += 1;
        self.count += 1;
        let id = self.last.to_string();
        let (bold, raw) = self.chars[char].clone();
        let at = wanted
            .find(" id=\"")
            .map(|i| i + 5)
            .ok_or("the letter settings of this document are unusual")?;
        self.added.push_str(&format!("{}{id}{}", &wanted[..at], &wanted[at..]));
        self.chars.insert(id.clone(), (!bold, wanted));
        self.switched.insert(id.clone(), raw);
        Ok(id)
    }

    /// The new character settings as changes of the part they are in.
    pub fn edits(&self) -> Vec<Edit> {
        if self.added.is_empty() {
            return vec![];
        }
        let count = self.counter.clone().map(|r| (r, self.count.to_string()));
        count.into_iter().chain([(self.end..self.end, self.added.clone())]).collect()
    }
}

pub fn is_on(value: &str) -> bool {
    !["0", "false", "off"].contains(&value)
}
