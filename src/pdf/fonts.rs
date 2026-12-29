//! Spares rhwp repeated font work, which takes most of the time of a long PDF.
//!
//! rhwp opens a font file again for every glyph it draws, but keeps the files it is given by path
//! in memory. It also looks for some twenty font names for each letter, installed or not. Neither
//! step here changes a page: a font that is missed is drawn the same way, just slower.

use std::collections::{BTreeSet, HashSet};
use std::fmt::Write;
use std::path::PathBuf;
use std::sync::Arc;
use usvg::fontdb::{Database, Source, ID};

/// Pages with fewer pieces of text than this are done before the fonts are found.
const WORTH_IT: usize = 500;

/// Drops the names of fonts that are not installed from `pages`, and returns the files of the
/// fonts that are drawn.
pub fn prepare(pages: &mut [String]) -> Vec<PathBuf> {
    if pages.iter().map(|p| p.matches("<text ").count()).sum::<usize>() < WORTH_IT {
        return Vec::new();
    }
    let rhwp = rhwp::renderer::pdf::PdfExportOptions::default();
    let mut fonts = Database::new();
    fonts.load_system_fonts();
    rhwp::renderer::font_paths::load_into_fontdb(&mut fonts, &[]);
    fonts.set_serif_family(rhwp.fallback_serif);
    fonts.set_sans_serif_family(rhwp.fallback_sans);
    fonts.set_monospace_family(rhwp.fallback_mono);
    let names = fonts.faces().flat_map(|f| &f.families);
    let installed: HashSet<_> = names.map(|(name, _)| name.as_str()).collect();
    for page in pages.iter_mut() {
        *page = shorten(page, &installed);
    }
    let options = usvg::Options {
        fontdb: Arc::new(fonts),
        ..Default::default()
    };
    let Ok(tree) = usvg::Tree::from_str(&probe(pages), &options) else {
        return Vec::new();
    };
    let mut ids = HashSet::new();
    collect(tree.root(), &mut ids);
    let files: BTreeSet<_> = ids
        .into_iter()
        .filter_map(|id| match &tree.fontdb().face(id)?.source {
            Source::File(path) => Some(path.clone()),
            _ => None,
        })
        .collect();
    files.into_iter().collect()
}

/// `page` with only `installed` and generic names in its lists of fonts.
fn shorten(page: &str, installed: &HashSet<&str>) -> String {
    const LIST: &str = "font-family=\"";
    let mut parts = page.split(LIST);
    let mut out = String::with_capacity(page.len());
    out.push_str(parts.next().unwrap_or(""));
    for part in parts {
        out.push_str(LIST);
        let (list, rest) = part.split_at(part.find('"').unwrap_or(0));
        let kept: Vec<_> = list
            .split(',')
            .filter(|name| match name.trim().strip_prefix("&apos;") {
                Some(name) => installed.contains(name.trim_end_matches("&apos;")),
                None => true,
            })
            .collect();
        // Nothing left would mean another default font.
        match kept.is_empty() {
            true => out.push_str(list),
            false => out.push_str(&kept.join(",")),
        }
        out.push_str(rest);
    }
    out
}

/// One page with each different piece of text of `pages`, by font.
fn probe(pages: &[String]) -> String {
    let mut seen = HashSet::new();
    let mut svg = String::from(r#"<svg xmlns="http://www.w3.org/2000/svg" width="9" height="9">"#);
    for text in pages.iter().flat_map(|p| p.split("<text ").skip(1)) {
        let Some((attrs, rest)) = text.split_once('>') else {
            continue;
        };
        let content = rest.split('<').next().unwrap_or("");
        let font = ["font-family", "font-weight", "font-style"].map(|name| attribute(attrs, name));
        if !seen.insert((font, content)) {
            continue;
        }
        let [family, weight, style] = font;
        let _ = write!(svg, r#"<text font-family="{family}""#);
        for (name, value) in [("weight", weight), ("style", style)] {
            if !value.is_empty() {
                let _ = write!(svg, r#" font-{name}="{value}""#);
            }
        }
        // Pieces stay apart, as characters drawn together can get another substitute font.
        let _ = write!(svg, ">{content}</text>");
    }
    svg + "</svg>"
}

fn attribute<'a>(attrs: &'a str, name: &str) -> &'a str {
    attrs
        .split_once(&format!("{name}=\""))
        .and_then(|(_, rest)| rest.split_once('"'))
        .map_or("", |(value, _)| value)
}

fn collect(group: &usvg::Group, ids: &mut HashSet<ID>) {
    for node in group.children() {
        match node {
            usvg::Node::Group(g) => collect(g, ids),
            usvg::Node::Text(t) => {
                let glyphs = t.layouted().iter().flat_map(|s| &s.positioned_glyphs);
                ids.extend(glyphs.map(|g| g.font));
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_installed_fonts_stay_in_the_list() {
        let page = r#"<text font-family="&apos;A&apos;,&apos;B&apos;,serif">가</text><text font-family="&apos;A&apos;">"#;
        let installed = HashSet::from(["B"]);
        assert_eq!(
            shorten(page, &installed),
            r#"<text font-family="&apos;B&apos;,serif">가</text><text font-family="&apos;A&apos;">"#
        );
    }

    #[test]
    fn probe_has_each_piece_of_text_once() {
        let page = r#"<svg><text x="1" font-family="&apos;A&apos;,serif">가</text>
            <text font-family="&apos;A&apos;,serif" fill="red">가</text>
            <text font-family="&apos;A&apos;,serif">&amp;</text>
            <text font-family="&apos;A&apos;,serif" font-weight="bold">가</text>
            <text font-family="B" font-style="italic">가</text></svg>"#;
        let probe = probe(&[page.into(), page.into()]);
        assert!(probe.contains(r#"<text font-family="&apos;A&apos;,serif">&amp;</text>"#));
        assert!(probe.contains(r#"<text font-family="&apos;A&apos;,serif" font-weight="bold">가</text>"#));
        assert!(probe.contains(r#"<text font-family="B" font-style="italic">가</text>"#));
        assert_eq!(probe.matches("<text ").count(), 4);
    }
}
