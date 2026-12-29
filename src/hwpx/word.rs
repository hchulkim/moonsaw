//! What Word's formatting comes to once styles, lists and theme fonts are followed.

use roxmltree::Node;
use std::collections::HashMap;

pub const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";

/// A child element of the main Word namespace.
pub fn child<'a, 'i>(n: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    children(n, name).next()
}

pub fn children<'a, 'i: 'a>(n: Node<'a, 'i>, name: &str) -> impl Iterator<Item = Node<'a, 'i>> {
    let name = name.to_string();
    n.children()
        .filter(move |c| c.tag_name().name() == name && c.tag_name().namespace() == Some(W))
}

pub fn attr<'a>(n: Node<'a, '_>, name: &str) -> Option<&'a str> {
    n.attribute((W, name))
}

pub fn val<'a>(n: Node<'a, '_>, name: &str) -> Option<&'a str> {
    attr(child(n, name)?, "val")
}

/// A length in twips. Word also allows units, as in `12pt`.
pub fn twips(s: &str) -> Option<i32> {
    let unit = s.trim_start_matches(|c: char| c.is_ascii_digit() || "+-.".contains(c));
    let number: f64 = s[..s.len() - unit.len()].parse().ok()?;
    let per = match unit {
        "" => 1.0,
        "pt" => 20.0,
        "in" => 1440.0,
        "cm" => 1440.0 / 2.54,
        "mm" => 144.0 / 2.54,
        "pc" | "pi" => 240.0,
        _ => return None,
    };
    Some((number * per).round() as i32)
}

pub fn length(n: Node, name: &str) -> Option<i32> {
    twips(attr(n, name)?)
}

/// An on/off element: present means on unless its value says otherwise.
pub fn toggle(n: Node, name: &str) -> Option<bool> {
    let e = child(n, name)?;
    Some(!matches!(attr(e, "val"), Some("0" | "false" | "off")))
}

/// Word's RRGGBB as HWP's 0x00BBGGRR. `auto` is no color.
pub fn color(s: &str) -> Option<u32> {
    let rgb = u32::from_str_radix(s, 16).ok().filter(|_| s.len() == 6)?;
    Some((rgb & 0xFF) << 16 | rgb & 0xFF00 | rgb >> 16)
}

/// The fill of a `w:shd`: outer None says nothing, inner None says no fill.
pub fn shading(n: Node) -> Option<Option<u32>> {
    let shd = child(n, "shd")?;
    match attr(shd, "val") {
        Some("solid") => Some(attr(shd, "color").and_then(color).or(Some(0))),
        _ => Some(attr(shd, "fill").and_then(color)),
    }
}

/// Later settings win over earlier ones; what they leave out stays.
macro_rules! merged {
    ($(#[$doc:meta])* $name:ident { $($field:ident: $type:ty),* $(,)? }) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Default, PartialEq)]
        pub struct $name { $(pub $field: Option<$type>),* }
        impl $name {
            pub fn apply(&mut self, over: &Self) {
                $(if over.$field.is_some() { self.$field.clone_from(&over.$field); })*
            }
        }
    };
}

merged!(RunProps {
    latin: String,
    korean: String,
    bold: bool,
    italic: bool,
    strike: bool,
    underline: bool,
    caps: bool,
    hidden: bool,
    color: Option<u32>,
    shade: Option<u32>,
    half_points: i32,
    spacing: i32,
    scale: i32,
    raised: i8,
});

merged!(ParaProps {
    align: String,
    left: i32,
    right: i32,
    // Negative for a hanging indent.
    first: i32,
    before: i32,
    after: i32,
    contextual: bool,
    line: (i32, String),
    list: (String, usize),
    shade: Option<u32>,
    top: Line,
    start: Line,
    bottom: Line,
    end: Line,
    tabs: Vec<(i32, String, String)>,
    word_wrap: bool,
    keep_next: bool,
    keep_lines: bool,
    widow: bool,
    new_page: bool,
});

/// A border: Word's style name, eighths of a point, color.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub style: String,
    pub eighths: i32,
    pub color: u32,
}

pub fn line(n: Node) -> Line {
    Line {
        style: attr(n, "val").unwrap_or("nil").into(),
        eighths: attr(n, "sz").and_then(|s| s.parse().ok()).unwrap_or(4),
        color: attr(n, "color").and_then(color).unwrap_or(0),
    }
}

#[derive(Default)]
pub struct Theme {
    fonts: HashMap<&'static str, String>,
}

impl Theme {
    pub fn read(root: Node) -> Self {
        let mut fonts = HashMap::new();
        let find = |n: Node, name: &str| n.descendants().any(|c| c.has_tag_name((A, name)));
        for (name, latin, korean) in [
            ("majorFont", "majorLatin", "majorKorean"),
            ("minorFont", "minorLatin", "minorKorean"),
        ] {
            if !find(root, name) {
                continue;
            }
            let Some(set) = root.descendants().find(|n| n.has_tag_name((A, name))) else {
                continue;
            };
            let face = |n: Option<Node>| {
                let name = n?.attribute("typeface")?;
                (!name.is_empty()).then(|| name.to_string())
            };
            let named = |tag: &str| face(set.children().find(|n| n.has_tag_name((A, tag))));
            let hang = |n: &Node| n.has_tag_name((A, "font")) && n.attribute("script") == Some("Hang");
            if let Some(f) = named("latin") {
                fonts.insert(latin, f);
            }
            if let Some(f) = named("ea").or_else(|| face(set.children().find(hang))) {
                fonts.insert(korean, f);
            }
        }
        Theme { fonts }
    }

    fn font(&self, reference: &str, korean: bool) -> Option<String> {
        let key = match (reference.starts_with("major"), korean) {
            (true, false) => "majorLatin",
            (true, true) => "majorKorean",
            (false, false) => "minorLatin",
            (false, true) => "minorKorean",
        };
        self.fonts.get(key).cloned()
    }

    pub fn run(&self, r: Node) -> RunProps {
        let fonts = child(r, "rFonts");
        let font = |theme: &str, plain: &str, korean: bool| {
            let f = fonts?;
            let themed = attr(f, theme).and_then(|t| self.font(t, korean));
            themed.or_else(|| attr(f, plain).map(String::from))
        };
        RunProps {
            latin: font("asciiTheme", "ascii", false).or_else(|| font("hAnsiTheme", "hAnsi", false)),
            korean: font("eastAsiaTheme", "eastAsia", true),
            bold: toggle(r, "b"),
            italic: toggle(r, "i"),
            strike: toggle(r, "strike").or_else(|| toggle(r, "dstrike")),
            underline: val(r, "u").map(|u| u != "none"),
            caps: toggle(r, "caps"),
            hidden: toggle(r, "vanish"),
            color: val(r, "color").map(color),
            shade: shading(r).or_else(|| val(r, "highlight").map(highlight)),
            half_points: val(r, "sz").and_then(|s| s.parse().ok()),
            spacing: val(r, "spacing").and_then(twips),
            scale: val(r, "w").and_then(|s| s.trim_end_matches('%').parse().ok()),
            raised: val(r, "vertAlign").map(|v| match v {
                "superscript" => 1,
                "subscript" => -1,
                _ => 0,
            }),
        }
    }
}

fn highlight(name: &str) -> Option<u32> {
    color(match name {
        "yellow" => "FFFF00",
        "green" => "00FF00",
        "cyan" => "00FFFF",
        "magenta" => "FF00FF",
        "blue" => "0000FF",
        "red" => "FF0000",
        "darkBlue" => "000080",
        "darkCyan" => "008080",
        "darkGreen" => "008000",
        "darkMagenta" => "800080",
        "darkRed" => "800000",
        "darkYellow" => "808000",
        "darkGray" => "808080",
        "lightGray" => "C0C0C0",
        "black" => "000000",
        _ => return None,
    })
}

pub fn para(p: Node) -> ParaProps {
    let ind = child(p, "ind");
    let ind = |names: [&str; 2]| names.iter().find_map(|n| length(ind?, n));
    let spacing = child(p, "spacing");
    // Word's automatic space is that of a web page, 14 points.
    let space = |name: &str, auto: &str| {
        let s = spacing?;
        let on = matches!(attr(s, auto), Some("1" | "true" | "on"));
        if on {
            Some(280)
        } else {
            length(s, name)
        }
    };
    let borders = child(p, "pBdr");
    let border = |name: &str| child(borders?, name).map(line);
    let list = child(p, "numPr").and_then(|n| {
        let level = val(n, "ilvl").and_then(|s| s.parse().ok()).unwrap_or(0);
        Some((val(n, "numId")?.to_string(), level))
    });
    let hanging = ind(["hanging", "hanging"]).map(|h| -h);
    ParaProps {
        align: val(p, "jc").map(String::from),
        left: ind(["left", "start"]),
        right: ind(["right", "end"]),
        first: hanging.or_else(|| ind(["firstLine", "firstLine"])),
        before: space("before", "beforeAutospacing"),
        after: space("after", "afterAutospacing"),
        contextual: toggle(p, "contextualSpacing"),
        line: spacing.and_then(|s| {
            let rule = attr(s, "lineRule").unwrap_or("auto");
            Some((length(s, "line")?, rule.to_string()))
        }),
        list,
        shade: shading(p),
        top: border("top"),
        start: border("left").or_else(|| border("start")),
        bottom: border("bottom"),
        end: border("right").or_else(|| border("end")),
        tabs: child(p, "tabs").map(|t| {
            children(t, "tab")
                .filter_map(|t| {
                    let kind = attr(t, "val")?.to_string();
                    let leader = attr(t, "leader").unwrap_or("none").to_string();
                    Some((length(t, "pos")?, kind, leader))
                })
                .collect()
        }),
        word_wrap: toggle(p, "wordWrap"),
        keep_next: toggle(p, "keepNext"),
        keep_lines: toggle(p, "keepLines"),
        widow: toggle(p, "widowControl"),
        new_page: toggle(p, "pageBreakBefore"),
    }
}

/// One level of a list.
#[derive(Debug, Clone, Default)]
pub struct Level {
    pub format: String,
    pub text: String,
    pub start: u32,
    /// The gap after the marker is a tab.
    pub tabbed: bool,
    pub para: ParaProps,
    pub run: RunProps,
    style: Option<String>,
}

#[derive(Default)]
pub struct Lists {
    /// Levels by list instance.
    pub nums: HashMap<String, Vec<Level>>,
    /// Which instances count on together: those with the same key.
    pub counters: HashMap<String, String>,
}

impl Lists {
    pub fn read(root: Node, theme: &Theme) -> Self {
        let level = |l: Node| Level {
            format: val(l, "numFmt").unwrap_or("decimal").into(),
            text: val(l, "lvlText").unwrap_or("").into(),
            start: val(l, "start").and_then(|s| s.parse().ok()).unwrap_or(1),
            tabbed: val(l, "suff").unwrap_or("tab") == "tab",
            para: child(l, "pPr").map(para).unwrap_or_default(),
            run: child(l, "rPr").map(|r| theme.run(r)).unwrap_or_default(),
            style: val(l, "pStyle").map(String::from),
        };
        let index = |l: Node| attr(l, "ilvl").and_then(|s| s.parse::<usize>().ok()).unwrap_or(0).min(8);
        let mut abstracts = HashMap::new();
        for a in children(root, "abstractNum") {
            let mut levels = vec![Level::default(); 9];
            for l in children(a, "lvl") {
                levels[index(l)] = level(l);
            }
            abstracts.insert(attr(a, "abstractNumId").unwrap_or(""), levels);
        }
        let mut lists = Lists::default();
        for n in children(root, "num") {
            let (Some(id), Some(of)) = (attr(n, "numId"), val(n, "abstractNumId")) else {
                continue;
            };
            let mut levels = abstracts.get(of).cloned().unwrap_or_default();
            let mut counter = of.to_string();
            for over in children(n, "lvlOverride") {
                let i = index(over);
                let Some(slot) = levels.get_mut(i) else { continue };
                if let Some(l) = child(over, "lvl") {
                    *slot = level(l);
                }
                if let Some(start) = val(over, "startOverride").and_then(|s| s.parse().ok()) {
                    slot.start = start;
                }
                counter = format!("{of}/{id}");
            }
            lists.counters.insert(id.into(), counter);
            lists.nums.insert(id.into(), levels);
        }
        lists
    }

    fn level(&self, (id, level): &(String, usize)) -> Option<&Level> {
        self.nums.get(id)?.get(*level)
    }
}

struct Style<'a, 'i> {
    node: Node<'a, 'i>,
    based_on: Option<&'a str>,
}

pub struct Styles<'a, 'i> {
    styles: HashMap<&'a str, Style<'a, 'i>>,
    defaults: [Option<&'a str>; 2],
    root: Option<Node<'a, 'i>>,
    pub theme: Theme,
    pub lists: Lists,
}

impl<'a, 'i: 'a> Styles<'a, 'i> {
    pub fn read(root: Option<Node<'a, 'i>>, theme: Theme, lists: Lists) -> Self {
        let mut styles = HashMap::new();
        let mut defaults = [None; 2];
        for s in root.into_iter().flat_map(|r| children(r, "style")) {
            let Some(id) = attr(s, "styleId") else { continue };
            if matches!(attr(s, "default"), Some("1" | "true" | "on")) {
                match attr(s, "type") {
                    Some("paragraph") => defaults[0] = Some(id),
                    Some("table") => defaults[1] = Some(id),
                    _ => {}
                }
            }
            let based_on = val(s, "basedOn");
            styles.insert(id, Style { node: s, based_on });
        }
        Styles {
            styles,
            defaults,
            root,
            theme,
            lists,
        }
    }

    /// The style definitions from the most basic to `id` itself.
    pub fn chain(&self, id: Option<&str>) -> Vec<Node<'a, 'i>> {
        let mut out = vec![];
        let mut next = id.and_then(|id| self.styles.get(id));
        while let Some(s) = next.filter(|_| out.len() < 50) {
            out.push(s.node);
            next = s.based_on.and_then(|id| self.styles.get(id));
        }
        out.reverse();
        out
    }

    pub fn table_chain(&self, id: Option<&str>) -> Vec<Node<'a, 'i>> {
        self.chain(id.or(self.defaults[1]))
    }

    pub fn style_id<'n>(&self, ppr: Option<Node<'n, '_>>) -> Option<&'n str>
    where
        'a: 'n,
    {
        ppr.and_then(|p| val(p, "pStyle")).or(self.defaults[0])
    }

    /// The paragraph's settings and those its text starts from. `table` holds the table's styles.
    pub fn paragraph(&self, ppr: Option<Node>, table: &[Node]) -> (ParaProps, RunProps) {
        let (mut p, mut r) = (ParaProps::default(), RunProps::default());
        let defaults = self.root.and_then(|n| child(n, "docDefaults"));
        let inside = |name: &str, props: &str| child(child(defaults?, name)?, props);
        if let Some(n) = inside("pPrDefault", "pPr") {
            p.apply(&para(n));
        }
        if let Some(n) = inside("rPrDefault", "rPr") {
            r.apply(&self.theme.run(n));
        }
        let id = self.style_id(ppr);
        for s in table.iter().copied().chain(self.chain(id)) {
            if let Some(n) = child(s, "pPr") {
                self.layer(&mut p, para(n), attr(s, "styleId"));
            }
            if let Some(n) = child(s, "rPr") {
                r.apply(&self.theme.run(n));
            }
        }
        if let Some(n) = ppr {
            self.layer(&mut p, para(n), None);
        }
        (p, r)
    }

    /// A list brings its own indents, which the settings next to it can change.
    fn layer(&self, p: &mut ParaProps, mut over: ParaProps, style: Option<&str>) {
        if let Some(list) = &mut over.list {
            // A style is tied to its level by the list, not by the style.
            let levels = self.lists.nums.get(&list.0);
            let tied = levels.and_then(|l| l.iter().position(|l| l.style.is_some() && l.style.as_deref() == style));
            list.1 = tied.unwrap_or(list.1);
            if let Some(level) = self.lists.level(list) {
                p.apply(&level.para);
            }
        }
        // Tab stops add up, and `clear` takes one away.
        if let (Some(old), Some(new)) = (&p.tabs, &mut over.tabs) {
            let kept = old.iter().filter(|o| new.iter().all(|n| n.0 != o.0)).cloned();
            *new = kept.chain(new.iter().cloned()).collect();
        }
        p.apply(&over);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths_have_units() {
        assert_eq!(twips("-20"), Some(-20));
        assert_eq!(twips("12pt"), Some(240));
        assert_eq!(twips("2.54cm"), Some(1440));
        assert_eq!(twips("wide"), None);
    }

    #[test]
    fn colors_swap_red_and_blue() {
        assert_eq!(color("FF8000"), Some(0x0080FF));
        assert_eq!(color("auto"), None);
    }
}
