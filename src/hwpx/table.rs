//! Word tables to HWP tables.

use super::word::{self, attr, child, children, length, line, val, Line as Border};
use super::*;
use rhwp::model::shape::{CommonObjAttr, HorzAlign, HorzRelTo, ObjectNumberingType, TextWrap, VertRelTo};
use rhwp::model::table::{Cell, Table, TablePageBreak, VerticalAlign};
use rhwp::model::Padding;

/// What a table's styles and its own settings say about all its cells.
#[derive(Default)]
struct Common {
    /// Left, right, top, bottom, between columns, between rows.
    borders: [Option<Border>; 6],
    /// Left, right, top, bottom, in twips.
    margins: [i32; 4],
    shade: Option<u32>,
}

const SIDES: [&[&str]; 6] = [
    &["left", "start"],
    &["right", "end"],
    &["top"],
    &["bottom"],
    &["insideV"],
    &["insideH"],
];

fn side<'a, 'i>(n: Node<'a, 'i>, names: &[&str]) -> Option<Node<'a, 'i>> {
    names.iter().find_map(|name| child(n, name))
}

impl Common {
    fn apply(&mut self, tblpr: Node) {
        if let Some(b) = child(tblpr, "tblBorders") {
            for (slot, names) in self.borders.iter_mut().zip(SIDES) {
                if let Some(n) = side(b, names) {
                    *slot = Some(line(n));
                }
            }
        }
        margins(&mut self.margins, child(tblpr, "tblCellMar"));
    }
}

fn margins(margins: &mut [i32; 4], n: Option<Node>) {
    let Some(n) = n else { return };
    for (slot, names) in margins.iter_mut().zip(SIDES) {
        if let Some(w) = side(n, names).and_then(|m| length(m, "w")) {
            *slot = w.max(0);
        }
    }
}

/// A cell as Word has it, on the table's grid.
struct Slot<'a, 'i> {
    node: Node<'a, 'i>,
    row: usize,
    col: usize,
    cols: usize,
    rows: usize,
}

impl<'a, 'i: 'a> Reader<'_, 'a, 'i> {
    pub(super) fn table(&mut self, t: Node) -> Option<Table> {
        let tblpr = child(t, "tblPr");
        let styles = self.styles.table_chain(tblpr.and_then(|p| val(p, "tblStyle")));
        let mut common = Common {
            margins: [108, 108, 0, 0],
            ..Default::default()
        };
        for s in &styles {
            if let Some(p) = child(*s, "tblPr") {
                common.apply(p);
            }
            if let Some(shade) = child(*s, "tcPr").and_then(word::shading) {
                common.shade = shade;
            }
        }
        if styles.iter().any(|s| children(*s, "tblStylePr").any(|p| p.has_children())) {
            self.report
                .lost("table style's special rows and columns look like the others");
        }
        if let Some(p) = tblpr {
            common.apply(p);
            if child(p, "tblpPr").is_some() {
                self.report.lost("floating table placed in the text");
            }
        }

        let rows = self.rows(t);
        let slots = slots(&rows);
        let cols = slots.iter().map(|s| s.col + s.cols).max()?;
        let widths = widths(t, &slots, cols);
        let mut heights = vec![];
        for row in &rows {
            let height = child(*row, "trPr").and_then(|p| child(p, "trHeight"));
            heights.push(height.and_then(|h| length(h, "val")).unwrap_or(0).max(0));
        }

        let header = |row: usize| child(rows[row], "trPr").and_then(|p| word::toggle(p, "tblHeader")) == Some(true);
        let mut taken = vec![false; rows.len() * cols];
        let mut cells = vec![];
        for s in &slots {
            for r in s.row..s.row + s.rows {
                taken[r * cols + s.col..r * cols + s.col + s.cols].fill(true);
            }
            let mut cell = self.cell(s, &common, &styles, (rows.len(), cols));
            cell.width = widths[s.col..s.col + s.cols].iter().sum::<i32>() as u32 * 5;
            // Word adds the margins to the height, HWP counts them in.
            let margins = (cell.padding.top + cell.padding.bottom) as i32;
            cell.height = (heights[s.row..s.row + s.rows].iter().sum::<i32>() * 5 + margins) as u32;
            self.lead(&mut cell);
            cell.set_header(header(s.row));
            cells.push(cell);
        }
        // HWP has no gaps in its grid where Word leaves out cells at the ends of a row.
        for at in (0..taken.len()).filter(|&i| !taken[i]) {
            let (row, col) = (at / cols, at % cols);
            let mut cell = Cell::new_empty(col as u16, row as u16, widths[col] as u32 * 5, heights[row] as u32 * 5, 1);
            let tiny = self.tiny();
            cell.paragraphs = vec![tiny];
            cells.push(cell);
        }
        cells.sort_by_key(|c| (c.row, c.col));

        let mut row_heights = vec![0; rows.len()];
        for c in cells.iter().filter(|c| c.row_span == 1) {
            let height = &mut row_heights[c.row as usize];
            *height = c.height.max(*height);
        }
        for c in cells.iter_mut().filter(|c| c.row_span == 1) {
            c.height = row_heights[c.row as usize];
        }
        let position = tblpr.and_then(|p| val(p, "jc"));
        let mut indent = tblpr.and_then(|p| length(child(p, "tblInd")?, "w")).unwrap_or(0);
        if self.old_word {
            // Word up to 2010 lines up the text in the cells, later versions the border.
            indent -= common.margins[0];
        }
        let sizes = (0..rows.len()).map(|r| cells.iter().filter(|c| c.row as usize == r).count() as i16);
        let mut table = Table {
            row_count: rows.len() as u16,
            col_count: cols as u16,
            row_sizes: sizes.collect(),
            border_fill_id: 1,
            padding: padding(common.margins),
            // A row goes on on the next page, as in Word.
            page_break: TablePageBreak::RowBreak,
            repeat_header: header(0),
            common: CommonObjAttr {
                numbering_type: ObjectNumberingType::Table,
                instance_id: 0x4000_0000 + self.next_object(),
                flow_with_text: true,
                text_wrap: TextWrap::TopAndBottom,
                vert_rel_to: VertRelTo::Para,
                horz_rel_to: HorzRelTo::Para,
                horz_align: match position {
                    Some("center") => HorzAlign::Center,
                    Some("right" | "end") => HorzAlign::Right,
                    _ => HorzAlign::Left,
                },
                horizontal_offset: if position.is_some_and(|p| p != "left") {
                    0
                } else {
                    (indent * 5) as u32
                },
                width: widths.iter().sum::<i32>() as u32 * 5,
                height: row_heights.iter().sum(),
                ..Default::default()
            },
            cells,
            ..Default::default()
        };
        table.rebuild_grid();
        Some(table)
    }

    /// Table rows, also those inside content controls.
    fn rows<'n, 'm: 'n>(&mut self, parent: Node<'n, 'm>) -> Vec<Node<'n, 'm>> {
        let mut out = vec![];
        for n in parent.children().filter(Node::is_element) {
            match n.tag_name().name() {
                "tr" if child(n, "trPr").is_some_and(|p| child(p, "del").is_some()) => {
                    self.report.lost("tracked deletion left out")
                }
                "tr" => out.push(n),
                "sdt" => out.extend(child(n, "sdtContent").into_iter().flat_map(|c| self.rows(c))),
                "customXml" => out.extend(self.rows(n)),
                _ => {}
            }
        }
        out
    }

    fn cell(&mut self, s: &Slot, common: &Common, styles: &[Node], (rows, cols): (usize, usize)) -> Cell {
        let tcpr = child(s.node, "tcPr");
        let own = tcpr.and_then(|p| child(p, "tcBorders"));
        // Whether the cell reaches the edge of the table: left, right, top, bottom.
        let edge = [s.col == 0, s.col + s.cols == cols, s.row == 0, s.row + s.rows == rows];
        let mut sides: [Option<Border>; 4] = Default::default();
        for i in 0..4 {
            let from_table = if edge[i] { i } else { 4 + i / 2 };
            sides[i] = own
                .and_then(|b| side(b, SIDES[i]))
                .map(line)
                .or_else(|| common.borders[from_table].clone());
        }
        let shade = tcpr.and_then(word::shading).unwrap_or(common.shade);
        let mut margin = common.margins;
        margins(&mut margin, tcpr.and_then(|p| child(p, "tcMar")));
        if tcpr
            .and_then(|p| val(p, "textDirection"))
            .is_some_and(|d| d != "lrTb" && d != "lrTbV")
        {
            self.report.lost("vertical text in a table cell made horizontal");
        }

        let border_fill = self.border_fill(sides.each_ref().map(|b| b.as_ref()), shade);
        let mut cell = Cell::new_empty(s.col as u16, s.row as u16, 0, 0, border_fill);
        (cell.col_span, cell.row_span) = (s.cols as u16, s.rows as u16);
        cell.padding = padding(margin);
        cell.apply_inner_margin = margin != common.margins;
        cell.vertical_align = match tcpr.and_then(|p| val(p, "vAlign")) {
            Some("center" | "both") => VerticalAlign::Center,
            Some("bottom") => VerticalAlign::Bottom,
            _ => VerticalAlign::Top,
        };
        let new_page = std::mem::take(&mut self.new_page);
        let mut paragraphs = vec![];
        let blocks = self.flatten(s.node);
        for i in 0..blocks.len() {
            self.block(&mut paragraphs, &blocks, i, styles);
        }
        self.new_page = new_page;
        if paragraphs.is_empty() {
            paragraphs.push(self.tiny());
        }
        // Word wants a paragraph after a table that ends a cell, HWP does not.
        if let [.., table, last] = &paragraphs[..] {
            if last.text.is_empty() && last.controls.is_empty() && !table.controls.is_empty() {
                paragraphs.pop();
            }
        }
        cell.paragraphs = paragraphs;
        cell
    }

    /// Word has the free space of a line above and below the text. HWP leaves it out after the last
    /// line of a cell, so it becomes a margin here.
    fn lead(&self, cell: &mut Cell) {
        let info = &self.doc.doc_info;
        let half = |p: &Paragraph| {
            let shape = &info.para_shapes[p.para_shape_id as usize];
            if !p.controls.is_empty() || shape.line_spacing_type != LineSpacingType::Percent {
                return 0;
            }
            let sizes = p
                .char_shapes
                .iter()
                .map(|c| info.char_shapes[c.char_shape_id as usize].base_size);
            (sizes.max().unwrap_or(0) * (shape.line_spacing - 100).max(0) / 200) as i16
        };
        let (Some(first), Some(last)) = (cell.paragraphs.first(), cell.paragraphs.last()) else {
            return;
        };
        let (top, bottom) = (half(first), half(last));
        cell.padding.top = cell.padding.top.saturating_add(top);
        cell.padding.bottom = cell.padding.bottom.saturating_add(bottom);
        cell.apply_inner_margin |= top + bottom > 0;
    }

    /// A paragraph that holds nothing but `table`, as low as HWP allows.
    pub(super) fn anchor(&mut self, table: Table) -> Paragraph {
        Paragraph {
            char_count: 9,
            control_mask: 1 << 11,
            controls: vec![Control::Table(Box::new(table))],
            ctrl_data_records: vec![None],
            ..self.tiny()
        }
    }

    fn tiny(&mut self) -> Paragraph {
        let props = ParaProps {
            line: Some((20, "exact".into())),
            ..Default::default()
        };
        let run = RunProps {
            half_points: Some(2),
            ..Default::default()
        };
        self.finish(Line::default(), &props, &run, true)
    }

    fn next_object(&mut self) -> u32 {
        let n = self.known.entry("objects".into()).or_default();
        *n += 1;
        *n as u32
    }
}

fn padding([left, right, top, bottom]: [i32; 4]) -> Padding {
    let hwp = |v: i32| (v * 5).min(i16::MAX as i32) as i16;
    Padding {
        left: hwp(left),
        right: hwp(right),
        top: hwp(top),
        bottom: hwp(bottom),
    }
}

/// Puts the cells of all rows on the grid and joins those merged downwards.
fn slots<'a, 'i>(rows: &[Node<'a, 'i>]) -> Vec<Slot<'a, 'i>> {
    let mut out: Vec<Slot> = vec![];
    // The merged cell that is open in each column.
    let mut open: HashMap<usize, usize> = HashMap::new();
    for (row, tr) in rows.iter().enumerate() {
        let skip = child(*tr, "trPr").and_then(|p| val(p, "gridBefore"));
        let mut col = skip.and_then(|s| s.parse().ok()).unwrap_or(0).min(255);
        let cells = tr.children().flat_map(|n| match n.tag_name().name() {
            "tc" => vec![n],
            "sdt" => child(n, "sdtContent").into_iter().flat_map(|c| children(c, "tc")).collect(),
            _ => vec![],
        });
        for tc in cells {
            let tcpr = child(tc, "tcPr");
            let span = tcpr.and_then(|p| val(p, "gridSpan")).and_then(|s| s.parse::<usize>().ok());
            let cols = span.unwrap_or(1).clamp(1, 256);
            let merge = tcpr.and_then(|p| child(p, "vMerge"));
            let above = open
                .get(&col)
                .copied()
                .filter(|&i| out[i].cols == cols && out[i].row + out[i].rows == row);
            match (merge, above) {
                (Some(m), Some(i)) if attr(m, "val") != Some("restart") => out[i].rows += 1,
                _ => {
                    open.remove(&col);
                    if merge.is_some() {
                        open.insert(col, out.len());
                    }
                    out.push(Slot {
                        node: tc,
                        row,
                        col,
                        cols,
                        rows: 1,
                    });
                }
            }
            col += cols;
        }
    }
    out
}

/// Column widths in twips, from the table's grid or else from its cells.
fn widths(t: Node, slots: &[Slot], cols: usize) -> Vec<i32> {
    let grid = child(t, "tblGrid");
    let mut out: Vec<i32> = grid
        .into_iter()
        .flat_map(|g| children(g, "gridCol"))
        .map(|c| length(c, "w").unwrap_or(0))
        .collect();
    out.resize(cols, 0);
    for s in slots.iter().filter(|s| s.cols == 1 && out[s.col] <= 0).collect::<Vec<_>>() {
        let width = child(s.node, "tcPr").and_then(|p| child(p, "tcW"));
        let width = width.filter(|w| !matches!(attr(*w, "type"), Some("pct" | "auto" | "nil")));
        out[s.col] = width.and_then(|w| length(w, "w")).unwrap_or(0);
    }
    out.iter_mut().filter(|w| **w <= 0).for_each(|w| *w = 1000);
    out
}
