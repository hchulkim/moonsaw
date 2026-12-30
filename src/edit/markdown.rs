//! The Markdown of one line: `#` for a heading, `**` for bold, `\` before a sign that is text.

/// A line without its Markdown.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Line {
    /// 0 for text, 1 for the highest heading.
    pub level: u8,
    /// The text, with the marks of objects as they show.
    pub plain: String,
    /// For each piece of the text whether it is bold.
    pub bold: Vec<bool>,
}

/// The characters of `plain`, with each mark of an object as one piece.
pub fn pieces(plain: &str) -> Vec<&str> {
    let mut out = vec![];
    let mut rest = plain;
    while let Some(c) = rest.chars().next() {
        let mark = if c == '⟦' {
            rest.find('⟧').map(|i| i + '⟧'.len_utf8())
        } else {
            None
        };
        let (piece, after) = rest.split_at(mark.unwrap_or(c.len_utf8()));
        out.push(piece);
        rest = after;
    }
    out
}

/// Whether bold shows on a piece. Spaces and objects look the same either way.
pub fn has_weight(piece: &str) -> bool {
    !piece.starts_with('⟦') && !piece.chars().all(|c| c.is_whitespace() || c == '↵')
}

/// Makes spaces and objects bold only between bold letters.
pub fn normalize(plain: &str, bold: &mut [bool]) {
    let pieces = pieces(plain);
    let mut before = false;
    let mut i = 0;
    while i < pieces.len() {
        if has_weight(pieces[i]) {
            before = bold[i];
            i += 1;
            continue;
        }
        let end = (i..pieces.len()).find(|&k| has_weight(pieces[k]));
        let value = before && end.is_some_and(|k| bold[k]);
        let end = end.unwrap_or(pieces.len());
        bold[i..end].fill(value);
        i = end;
    }
}

fn is_label(piece: &str) -> bool {
    piece.starts_with('⟦') && piece.contains(':')
}

/// The number of `#` at the start of `text`, if they make a heading.
fn hashes(text: &str) -> Option<usize> {
    let count = text.chars().take_while(|&c| c == '#').count();
    let rest = &text[count..];
    ((1..=10).contains(&count) && (rest.is_empty() || rest.starts_with(' '))).then_some(count)
}

impl Line {
    pub fn parse(line: &str) -> Self {
        let mut out = Self::default();
        // The address of a cell stands before the heading sign.
        let label = pieces(line).first().copied().filter(|p| is_label(p)).unwrap_or("");
        let mut text = &line[label.len()..];
        if !label.is_empty() {
            out.push(label, false);
        }
        if let Some(count) = hashes(text) {
            out.level = count as u8;
            text = text[count..].strip_prefix(' ').unwrap_or("");
        }
        let pieces = pieces(text);
        let stars = |i: usize| pieces[i..].iter().take_while(|p| **p == "*").count();
        // First where `**` stands, to know whether the last one has a partner.
        let mut toggles = vec![];
        let mut i = 0;
        while i < pieces.len() {
            if pieces[i] == "\\" && pieces.get(i + 1).is_some_and(|p| ["\\", "*", "#"].contains(p)) {
                i += 2;
                continue;
            }
            let count = stars(i);
            if count == 2 {
                toggles.push(i);
            }
            i += count.max(1);
        }
        if toggles.len() % 2 == 1 {
            toggles.pop();
        }
        let mut bold = false;
        let mut i = 0;
        while i < pieces.len() {
            if toggles.contains(&i) {
                bold = !bold;
                i += 2;
                continue;
            }
            if pieces[i] == "\\" && pieces.get(i + 1).is_some_and(|p| ["\\", "*", "#"].contains(p)) {
                i += 1;
            }
            out.push(pieces[i], bold);
            i += 1;
        }
        normalize(&out.plain, &mut out.bold);
        out
    }

    fn push(&mut self, piece: &str, bold: bool) {
        self.plain.push_str(piece);
        self.bold.push(bold);
    }

    pub fn render(&self) -> String {
        let pieces = pieces(&self.plain);
        let mut label = "";
        let mut out = String::new();
        let mut bold = false;
        // Whether the last sign is a `\` that stands for itself.
        let mut slash = false;
        for (i, piece) in pieces.iter().enumerate() {
            if i == 0 && is_label(piece) {
                label = piece;
                continue;
            }
            let turn = self.bold[i] != bold;
            if turn {
                out.push_str(if slash { "\\**" } else { "**" });
                (bold, slash) = (!bold, false);
            }
            let next_to_star = turn
                || pieces.get(i + 1).is_some_and(|p| *p == "*")
                || i > 0 && pieces[i - 1] == "*"
                || self.bold.get(i + 1).copied().unwrap_or(false) != bold;
            if slash && ["\\", "*", "#"].contains(piece) {
                out.push('\\');
            }
            if *piece == "*" && next_to_star {
                out.push('\\');
            }
            out.push_str(piece);
            slash = *piece == "\\";
        }
        if bold {
            out.push_str(if slash { "\\**" } else { "**" });
        }
        let signs = "#".repeat(self.level.into());
        match (self.level, hashes(&out)) {
            (0, Some(_)) => format!("{label}\\{out}"),
            (0, None) => format!("{label}{out}"),
            _ if out.is_empty() => format!("{label}{signs}"),
            _ => format!("{label}{signs} {out}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_become_formatting() {
        let line = Line::parse("⟦1:B2⟧## 가 **나 다** 라");
        assert_eq!((line.level, &*line.plain), (2, "⟦1:B2⟧가 나 다 라"));
        assert_eq!(line.bold, [false, false, false, true, true, true, false, false]);
        assert_eq!(line.render(), "⟦1:B2⟧## 가 **나 다** 라");
    }

    #[test]
    fn text_that_looks_like_markdown_survives() {
        let mut texts = vec![];
        let signs = ["*", "\\", "#", " ", "a", "⟦picture 1⟧"];
        for n in 0..signs.len().pow(5) {
            texts.push(
                (0..5)
                    .map(|k| signs[n / signs.len().pow(k) % signs.len()])
                    .collect::<String>(),
            );
        }
        for plain in &texts {
            let count = pieces(plain).len();
            for mask in [0, 0b00110, 0b10101, 0b11111, 0b01000] {
                for level in [0, 2] {
                    let bold: Vec<bool> = (0..count).map(|i| mask >> i & 1 == 1).collect();
                    let mut line = Line {
                        level,
                        plain: plain.clone(),
                        bold,
                    };
                    normalize(&line.plain, &mut line.bold);
                    assert_eq!(Line::parse(&line.render()), line, "{:?}", line.render());
                }
            }
        }
    }

    #[test]
    fn typed_signs_without_a_partner_are_text() {
        for text in ["** 참고", "* 하나", "a*b", "C:\\dir", "#태그", "***"] {
            assert_eq!(Line::parse(text).plain, text);
        }
        assert_eq!(Line::parse("** 참고").render(), "\\*\\* 참고");
    }
}
