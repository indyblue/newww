//! Table layout: cell grid, automatic and fixed column widths, row heights, collapsed borders.

use crate::boxes::*;
use crate::convert;
use crate::flow::Layouter;
use nw_dom::values::*;
use taffy::LayoutOutput;
use taffy::tree::{Baselines, ScrollableOverflow};

/// Geometry of a laid-out table, relative to its border box.
#[derive(Default)]
pub(crate) struct TableInfo {
    /// The table without its captions: top and height.
    pub y: f32,
    pub h: f32,
    /// Column and row extents.
    pub cols: Vec<(f32, f32)>,
    pub rows: Vec<(f32, f32)>,
}

pub(crate) struct GridCell {
    pub bx: BoxId,
    pub row: usize,
    pub col: usize,
    pub rows: usize,
    pub cols: usize,
}

#[derive(Default)]
pub(crate) struct Grid {
    pub captions: Vec<BoxId>,
    pub groups: Vec<BoxId>,
    /// (row, index into `groups`)
    pub rows: Vec<(BoxId, usize)>,
    pub cells: Vec<GridCell>,
    pub ncols: usize,
    /// Column box for each column, where given.
    pub cols: Vec<Option<BoxId>>,
    /// With `border-collapse: collapse`.
    pub edges: EdgeGrid,
    /// What the content asks for.
    sizes: std::cell::OnceCell<Vec<Col>>,
}

/// Brings the children of a table in order. Has to run again when any of its parts is new.
pub(crate) fn grid(t: &Tree, id: BoxId) -> Grid {
    let mut g = Grid::default();
    let order = |b: &BoxId| match t[*b].style.layout.display {
        Display::TableHeaderGroup => 0,
        Display::TableFooterGroup => 2,
        _ => 1,
    };
    for &c in &t[id].children {
        match t[c].kind {
            Kind::Caption => g.captions.push(c),
            Kind::RowGroup => g.groups.push(c),
            Kind::Col => (0..t[c].span.0).for_each(|_| g.cols.push(Some(c))),
            Kind::ColGroup => {
                let inner: Vec<_> = t[c].children.iter().copied().filter(|&k| t[k].kind == Kind::Col).collect();
                if inner.is_empty() {
                    (0..t[c].span.0).for_each(|_| g.cols.push(Some(c)));
                }
                for k in inner {
                    (0..t[k].span.0).for_each(|_| g.cols.push(Some(k)));
                }
            }
            _ => {}
        }
    }
    g.groups.sort_by_key(order);
    // Rows still to be covered per column by cells spanning down.
    let mut busy: Vec<usize> = Vec::new();
    for (gi, &grp) in g.groups.iter().enumerate() {
        busy.clear();
        let rows: Vec<BoxId> = t[grp].children.iter().copied().filter(|&r| t[r].kind == Kind::Row).collect();
        let n = rows.len();
        for (i, &r) in rows.iter().enumerate() {
            let row = g.rows.len();
            g.rows.push((r, gi));
            let mut col = 0;
            for &c in t[r].children.iter().filter(|&&c| t[c].kind == Kind::Cell) {
                while busy.get(col).is_some_and(|&b| b > 0) {
                    col += 1;
                }
                let (cs, rs) = (t[c].span.0 as usize, t[c].span.1 as usize);
                // `rowspan=0` reaches the end of the group.
                let rs = if rs == 0 { n - i } else { rs.min(n - i) };
                if busy.len() < col + cs {
                    busy.resize(col + cs, 0);
                }
                busy[col..col + cs].iter_mut().for_each(|b| *b = (*b).max(rs));
                g.cells.push(GridCell { bx: c, row, col, rows: rs, cols: cs });
                col += cs;
                g.ncols = g.ncols.max(col);
            }
            busy.iter_mut().for_each(|b| *b = b.saturating_sub(1));
        }
    }
    g.ncols = g.ncols.max(g.cols.len());
    g.cols.resize(g.ncols, None);
    g
}

// ---------------------------------------------------------------------------------------------
// Collapsed borders

/// Winning border of one grid edge: which box, which side (0 top, 1 right, 2 bottom, 3 left).
#[derive(Clone, Copy, Default)]
pub(crate) struct Edge {
    pub w: f32,
    pub from: Option<(BoxId, u8)>,
    rank: u8,
    hidden: bool,
}

#[derive(Default)]
pub(crate) struct EdgeGrid {
    /// `(rows + 1) * cols`
    pub h: Vec<Edge>,
    /// `rows * (cols + 1)`
    pub v: Vec<Edge>,
}

/// Columns run in the inline direction, so in RTL tables the first vertical edge is the right one.
fn edges(t: &Tree, id: BoxId, g: &Grid) -> EdgeGrid {
    let (nr, nc) = (g.rows.len(), g.ncols);
    let (start, end) = if t[id].style.text.direction == Direction::Rtl { (1, 3) } else { (3, 1) };
    let mut h = vec![Edge::default(); (nr + 1) * nc];
    let mut v = vec![Edge::default(); nr * (nc + 1)];
    // Called in order of precedence, so ties keep the earlier box.
    let put = |e: &mut Edge, b: BoxId, side: u8| {
        let s = &t[b].style.border;
        let (w, style) = match side {
            0 => (s.width.top, s.style.top),
            1 => (s.width.right, s.style.right),
            2 => (s.width.bottom, s.style.bottom),
            _ => (s.width.left, s.style.left),
        };
        if style == BorderStyle::Hidden {
            *e = Edge { hidden: true, ..Edge::default() };
            return;
        }
        let rank = match style {
            BorderStyle::None | BorderStyle::Hidden => return,
            BorderStyle::Double => 8,
            BorderStyle::Solid | BorderStyle::Auto => 7,
            BorderStyle::Dashed => 6,
            BorderStyle::Dotted => 5,
            BorderStyle::Ridge => 4,
            BorderStyle::Outset => 3,
            BorderStyle::Groove => 2,
            BorderStyle::Inset => 1,
        };
        if !e.hidden && (w > e.w || w == e.w && rank > e.rank) {
            *e = Edge { w, from: Some((b, side)), rank, hidden: false };
        }
    };
    for c in &g.cells {
        for k in c.col..(c.col + c.cols).min(nc) {
            put(&mut h[c.row * nc + k], c.bx, 0);
            put(&mut h[(c.row + c.rows) * nc + k], c.bx, 2);
        }
        for r in c.row..c.row + c.rows {
            put(&mut v[r * (nc + 1) + c.col], c.bx, start);
            put(&mut v[r * (nc + 1) + (c.col + c.cols).min(nc)], c.bx, end);
        }
    }
    // Edges inside spanning cells stay empty.
    let mut inside_h = vec![false; h.len()];
    for c in g.cells.iter().filter(|c| c.rows > 1) {
        for r in c.row + 1..c.row + c.rows {
            for k in c.col..(c.col + c.cols).min(nc) {
                inside_h[r * nc + k] = true;
            }
        }
    }
    if nc > 0 {
        for (r, &(row, gi)) in g.rows.iter().enumerate() {
            for k in 0..nc {
                if !inside_h[r * nc + k] {
                    put(&mut h[r * nc + k], row, 0);
                }
                if !inside_h[(r + 1) * nc + k] {
                    put(&mut h[(r + 1) * nc + k], row, 2);
                }
            }
            put(&mut v[r * (nc + 1)], row, start);
            put(&mut v[r * (nc + 1) + nc], row, end);
            let grp = g.groups[gi];
            if r == 0 || g.rows[r - 1].1 != gi {
                (0..nc).for_each(|k| put(&mut h[r * nc + k], grp, 0));
            }
            if r + 1 == nr || g.rows[r + 1].1 != gi {
                (0..nc).for_each(|k| put(&mut h[(r + 1) * nc + k], grp, 2));
            }
            put(&mut v[r * (nc + 1)], grp, start);
            put(&mut v[r * (nc + 1) + nc], grp, end);
        }
        for (k, c) in g.cols.iter().enumerate() {
            if let Some(c) = *c {
                for r in 0..nr {
                    put(&mut v[r * (nc + 1) + k], c, start);
                    put(&mut v[r * (nc + 1) + k + 1], c, end);
                }
            }
        }
        for k in 0..nc {
            put(&mut h[k], id, 0);
            put(&mut h[nr * nc + k], id, 2);
        }
        for r in 0..nr {
            put(&mut v[r * (nc + 1)], id, start);
            put(&mut v[r * (nc + 1) + nc], id, end);
        }
    }
    EdgeGrid { h, v }
}

/// Give cells and the table their share of the collapsed borders.
pub(crate) fn collapse_borders(t: &mut Tree, id: BoxId, g: &mut Grid) {
    g.edges = edges(t, id, g);
    let e = &g.edges;
    let (nr, nc) = (g.rows.len(), g.ncols);
    let max = |it: &mut dyn Iterator<Item = f32>| it.fold(0.0, f32::max);
    let rtl = t[id].style.text.direction == Direction::Rtl;
    for c in &g.cells {
        let ks = c.col..(c.col + c.cols).min(nc);
        let rs = c.row..c.row + c.rows;
        let (mut l, mut r) = (c.col, (c.col + c.cols).min(nc));
        if rtl {
            (l, r) = (r, l);
        }
        let b = Edges {
            top: (max(&mut ks.clone().map(|k| e.h[c.row * nc + k].w)) / 2.0).ceil(),
            bottom: (max(&mut ks.clone().map(|k| e.h[(c.row + c.rows) * nc + k].w)) / 2.0).floor(),
            left: (max(&mut rs.clone().map(|i| e.v[i * (nc + 1) + l].w)) / 2.0).ceil(),
            right: (max(&mut rs.clone().map(|i| e.v[i * (nc + 1) + r].w)) / 2.0).floor(),
        };
        if t[c.bx].cell_border != Some(b) {
            t[c.bx].cell_border = Some(b);
            t.renew(c.bx, id);
        }
    }
    let (l, r) = if rtl { (nc, 0) } else { (0, nc) };
    let own = Edges {
        top: (max(&mut (0..nc).map(|k| e.h[k].w)) / 2.0).floor(),
        bottom: (max(&mut (0..nc).map(|k| e.h[nr * nc + k].w)) / 2.0).ceil(),
        left: (max(&mut (0..nr).map(|i| e.v[i * (nc + 1) + l].w)) / 2.0).floor(),
        right: (max(&mut (0..nr).map(|i| e.v[i * (nc + 1) + r].w)) / 2.0).ceil(),
    };
    t[id].cell_border = Some(own);
}

// ---------------------------------------------------------------------------------------------
// Layout

#[derive(Clone, Copy, Default)]
struct Col {
    min: f32,
    max: f32,
    fixed: Option<f32>,
    pct: Option<f32>,
}

impl Layouter<'_> {
    fn spacing(&self, id: BoxId) -> (f32, f32) {
        let i = &self.t[id].style.inherited;
        if i.border_collapse == BorderCollapse::Collapse { (0.0, 0.0) } else { i.border_spacing }
    }

    fn columns(&mut self, id: BoxId, g: &Grid) -> Vec<Col> {
        let sx = self.spacing(id).0;
        let mut cols = vec![Col::default(); g.ncols];
        for (c, b) in cols.iter_mut().zip(&g.cols) {
            if let Some(b) = b {
                match &self.t[*b].style.layout.width {
                    Size::Length(LengthPercentage::Px(v)) => c.fixed = Some(*v),
                    Size::Length(LengthPercentage::Percent(p)) => c.pct = Some(*p),
                    _ => {}
                }
                if let Size::Length(LengthPercentage::Px(v)) = &self.t[*b].style.layout.min_width {
                    c.min = *v;
                    c.max = *v;
                }
            }
        }
        let mut spans: Vec<(&GridCell, f32, f32)> = Vec::new();
        for c in &g.cells {
            let (min, max) = self.contribution(c.bx, None);
            let w = self.t[c.bx].style.layout.width.clone();
            // `width` of a cell cannot make it narrower than its content.
            let content = self.min_max(c.bx, None).0;
            let (min, max) = match &w {
                Size::Length(LengthPercentage::Px(_)) => (content.max(min.min(max)), max.max(content)),
                _ => (min, max),
            };
            if c.cols == 1 {
                let k = &mut cols[c.col];
                k.min = k.min.max(min);
                k.max = k.max.max(max);
                match &w {
                    Size::Length(LengthPercentage::Px(_)) => k.fixed = Some(k.fixed.unwrap_or(0.0).max(max)),
                    Size::Length(LengthPercentage::Percent(p)) => k.pct = Some(k.pct.unwrap_or(0.0).max(*p)),
                    _ => {}
                }
            } else {
                spans.push((c, min, max));
            }
        }
        for c in cols.iter_mut() {
            if let Some(f) = c.fixed {
                c.min = c.min.max(f.min(c.min.max(f)));
                c.max = c.max.max(f).min(c.min.max(f));
            }
            c.max = c.max.max(c.min);
        }
        spans.sort_by_key(|s| s.0.cols);
        for (c, min, max) in spans {
            let r = c.col..(c.col + c.cols).min(g.ncols);
            let gaps = sx * (r.len() as f32 - 1.0);
            let n = r.len() as f32;
            let have: f32 = cols[r.clone()].iter().map(|c| c.max).sum();
            let grow = |cols: &mut [Col], extra: f32, f: fn(&mut Col) -> &mut f32| {
                if extra > 0.0 {
                    let auto = cols.iter().filter(|c| c.fixed.is_none()).count();
                    let all = auto == cols.len();
                    for c in cols.iter_mut() {
                        let share = if auto > 0 && c.fixed.is_some() {
                            0.0
                        } else if have > 0.0 && all {
                            c.max / have
                        } else {
                            1.0 / if auto > 0 { auto as f32 } else { n }
                        };
                        *f(c) += extra * share;
                    }
                }
            };
            let sum = |cols: &[Col], f: fn(&Col) -> f32| cols.iter().map(f).sum::<f32>();
            let e = min - gaps - sum(&cols[r.clone()], |c| c.min);
            grow(&mut cols[r.clone()], e, |c| &mut c.min);
            let e = max - gaps - sum(&cols[r.clone()], |c| c.max);
            grow(&mut cols[r.clone()], e, |c| &mut c.max);
            cols[r].iter_mut().for_each(|c| c.max = c.max.max(c.min));
        }
        cols
    }

    pub(crate) fn table_min_max(&mut self, id: BoxId) -> (f32, f32) {
        let g = self.t.grid(id);
        let cols = g.sizes.get_or_init(|| self.columns(id, &g));
        let (border, padding) = self.frame(id, 0.0);
        let extra = border.w() + padding.w() + self.spacing(id).0 * (g.ncols as f32 + if g.ncols > 0 { 1.0 } else { 0.0 });
        let min: f32 = cols.iter().map(|c| c.min).sum();
        let mut max: f32 = cols.iter().map(|c| c.max).sum();
        let pct: f32 = cols.iter().filter_map(|c| c.pct).sum();
        for c in cols {
            if let Some(p) = c.pct.filter(|p| *p > 0.0) {
                max = max.max(c.max / p);
            }
        }
        if pct > 0.0 && pct < 1.0 {
            max = max.max(cols.iter().filter(|c| c.pct.is_none()).map(|c| c.max).sum::<f32>() / (1.0 - pct));
        }
        let style = &self.t[id].style;
        let is_fixed = style.misc.table_layout == TableLayout::Fixed && !style.layout.width.is_auto();
        // Content does not matter then, only the widths given in the first row.
        let min = if is_fixed { self.fixed_columns(&g, 0.0, 0.0).iter().sum() } else { min };
        let mut out = (min + extra, max.max(min) + extra);
        for &c in &g.captions {
            let m = self.contribution(c, None).0;
            out = (out.0.max(m), out.1.max(m));
        }
        out
    }

    /// `avail` is what the columns share, `full` the basis for percentages.
    fn fixed_columns(&mut self, g: &Grid, avail: f32, full: f32) -> Vec<f32> {
        let mut w: Vec<Option<f32>> = vec![None; g.ncols];
        let get = |s: &Size, pb: f32, bs: BoxSizing| s.length().map(|l| l.resolve(full) + if bs == BoxSizing::ContentBox && !l.has_percent() { pb } else { 0.0 });
        for (w, c) in w.iter_mut().zip(&g.cols) {
            *w = c.and_then(|c| get(&self.t[c].style.layout.width, 0.0, BoxSizing::BorderBox));
        }
        for c in g.cells.iter().filter(|c| c.row == 0) {
            let (b, p) = self.frame(c.bx, avail);
            let l = &self.t[c.bx].style.layout;
            if let Some(v) = get(&l.width, b.w() + p.w(), l.box_sizing) {
                for w in w.iter_mut().skip(c.col).take(c.cols) {
                    w.get_or_insert(v / c.cols as f32);
                }
            }
        }
        let used: f32 = w.iter().flatten().sum();
        let auto = w.iter().filter(|w| w.is_none()).count();
        if auto > 0 {
            let each = ((avail - used) / auto as f32).max(0.0);
            w.into_iter().map(|w| w.unwrap_or(each)).collect()
        } else {
            let k = if used > 0.0 && used < avail { avail / used } else { 1.0 };
            w.into_iter().map(|w| w.unwrap() * k).collect()
        }
    }

    pub(crate) fn table_layout(&mut self, id: BoxId, w: f32, height: Option<f32>, perform: bool) -> LayoutOutput {
        let g = self.t.grid(id);
        let (border, padding) = self.frame(id, w);
        let (sx, sy) = self.spacing(id);
        let frame = border.plus(&padding);
        let style = self.t[id].style.clone();
        let rtl = style.text.direction == Direction::Rtl;
        let n = g.ncols;
        let gaps = if n > 0 { sx * (n as f32 + 1.0) } else { 0.0 };
        let avail = (w - frame.w() - gaps).max(0.0);
        let widths = if style.misc.table_layout == TableLayout::Fixed && !style.layout.width.is_auto() {
            self.fixed_columns(&g, avail, w - frame.w())
        } else {
            distribute(g.sizes.get_or_init(|| self.columns(id, &g)), avail)
        };
        let mut xs = Vec::with_capacity(n);
        let mut x = frame.left + sx;
        for &cw in &widths {
            xs.push((x, cw));
            x += cw + sx;
        }
        if rtl {
            for c in xs.iter_mut() {
                c.0 = w - c.0 - c.1;
            }
        }
        let span_w = |c: &GridCell| {
            let e = (c.col + c.cols).min(n) - 1;
            widths[c.col..=e].iter().sum::<f32>() + sx * (e - c.col) as f32
        };

        // Captions.
        let mut top = 0.0;
        let mut below = Vec::new();
        for &c in &g.captions {
            if self.t[c].style.inherited.caption_side == CaptionSide::Bottom {
                below.push(c);
            } else {
                top += self.caption(c, w, top, perform);
            }
        }

        // Row heights from single-row cells first.
        let nr = g.rows.len();
        let mut heights = vec![0f32; nr];
        let mut row_base = vec![0f32; nr];
        let mut fixed_row = vec![false; nr];
        for (r, &(b, _)) in g.rows.iter().enumerate() {
            if let Some(h) = self.t[b].style.layout.height.length().and_then(|l| l.maybe_resolve(height)) {
                heights[r] = h;
                fixed_row[r] = true;
            }
        }
        let mut natural: Vec<(f32, f32)> = Vec::with_capacity(g.cells.len());
        // Without lines, tables have no last baseline.
        let mut has_lines = false;
        for c in &g.cells {
            let cw = span_w(c);
            let out = self.sized(c.bx, cw, None, (cw, None), false);
            has_lines |= out.baselines.first.is_some();
            // Without text the baseline is the bottom of the content.
            let base = out.baselines.first.unwrap_or(out.size.height);
            natural.push((out.size.height, base));
            if self.t[c.bx].style.layout.vertical_align == VerticalAlign::Baseline {
                row_base[c.row] = row_base[c.row].max(base);
            }
        }
        for (c, &(h, base)) in g.cells.iter().zip(&natural) {
            if c.rows == 1 {
                let drop = if self.t[c.bx].style.layout.vertical_align == VerticalAlign::Baseline { row_base[c.row] - base } else { 0.0 };
                heights[c.row] = heights[c.row].max(h + drop);
            }
        }
        for (c, &(h, _)) in g.cells.iter().zip(&natural) {
            if c.rows > 1 {
                let r = c.row..c.row + c.rows;
                let have = heights[r.clone()].iter().sum::<f32>() + sy * (c.rows as f32 - 1.0);
                if h > have {
                    let sum: f32 = heights[r.clone()].iter().sum();
                    for k in r {
                        heights[k] += (h - have) * if sum > 0.0 { heights[k] / sum } else { 1.0 / c.rows as f32 };
                    }
                }
            }
        }
        let vgaps = if nr > 0 { sy * (nr as f32 + 1.0) } else { 0.0 };
        let mut body: f32 = heights.iter().sum();
        if let Some(h) = height {
            let extra = h - frame.h() - vgaps - body;
            if extra > 0.0 && nr > 0 {
                let flex: Vec<bool> = if fixed_row.iter().all(|f| *f) { vec![true; nr] } else { fixed_row.iter().map(|f| !f).collect() };
                let sum: f32 = heights.iter().zip(&flex).filter(|h| *h.1).map(|h| h.0).sum();
                let count = flex.iter().filter(|f| **f).count() as f32;
                for (h, f) in heights.iter_mut().zip(&flex) {
                    if *f {
                        *h += extra * if sum > 0.0 { *h / sum } else { 1.0 / count };
                    }
                }
                body += extra;
            }
        }
        let grid_h = (body + vgaps + frame.h()).max(height.unwrap_or(0.0));
        let mut ys = Vec::with_capacity(nr);
        let mut y = top + frame.top + sy;
        for &h in &heights {
            ys.push((y, h));
            y += h + sy;
        }
        let first_base = (nr > 0).then(|| ys[0].0 + if row_base[0] > 0.0 { row_base[0] } else { heights[0] });

        let mut total = top + grid_h;
        for c in below {
            total += self.caption(c, w, total, perform);
        }
        if perform {
            let (gx, gw) = (frame.left + sx, (w - frame.w() - 2.0 * sx).max(0.0));
            for (gi, &grp) in g.groups.iter().enumerate() {
                let mine: Vec<usize> = (0..nr).filter(|&r| g.rows[r].1 == gi).collect();
                let (a, b) = match (mine.first(), mine.last()) {
                    (Some(&a), Some(&b)) => (ys[a].0, ys[b].0 + ys[b].1),
                    _ => (top + frame.top + sy, top + frame.top + sy),
                };
                let rel = self.relative_offset(grp, gw, None);
                let d = &mut self.t[grp].d;
                (d.x, d.y, d.w, d.h, d.rel) = (gx, a, gw, b - a, rel);
                d.settled = false;
                for r in mine {
                    let row = g.rows[r].0;
                    let rel = self.relative_offset(row, gw, None);
                    let d = &mut self.t[row].d;
                    d.settled &= (d.w, d.h) == (gw, ys[r].1);
                    (d.x, d.y, d.w, d.h, d.rel) = (0.0, ys[r].0 - a, gw, ys[r].1, rel);
                }
            }
            for (c, &(nh, base)) in g.cells.iter().zip(&natural) {
                let cw = span_w(c);
                let e = c.row + c.rows - 1;
                let h = ys[e].0 + ys[e].1 - ys[c.row].0;
                self.sized(c.bx, cw, Some(h), (cw, None), true);
                let free = h - nh;
                let dy = match self.t[c.bx].style.layout.vertical_align {
                    VerticalAlign::Middle => free / 2.0,
                    VerticalAlign::Bottom => free,
                    VerticalAlign::Baseline => row_base[c.row] - base,
                    _ => 0.0,
                };
                let x = if rtl { xs[(c.col + c.cols).min(n) - 1].0 } else { xs[c.col].0 };
                let rel = self.relative_offset(c.bx, gw, None);
                let d = &mut self.t[c.bx].d;
                let same = (d.x, d.rel) == (x - gx, rel);
                (d.x, d.y, d.rel) = (x - gx, 0.0, rel);
                self.shift_content(c.bx, dy.max(0.0));
                if !same || !self.t[c.bx].d.settled {
                    self.t[g.rows[c.row].0].d.settled = false;
                }
            }
            self.t[id].d.table = Some(std::rc::Rc::new(TableInfo { y: top, h: grid_h, cols: xs, rows: ys }));
        }
        LayoutOutput::from_sizes_and_baselines(
            taffy::Size { width: w, height: total },
            ScrollableOverflow::ZERO,
            Baselines { first: first_base, last: first_base.filter(|_| has_lines) },
        )
    }

    fn caption(&mut self, c: BoxId, w: f32, y: f32, perform: bool) -> f32 {
        let s = self.t[c].style.clone();
        let m = self.margins(&s, w);
        let cw = self.used_width(c, w, None, w - m.w(), self.fills_line(c));
        let out = self.sized(c, cw, None, (w, None), perform);
        if perform {
            let rel = self.relative_offset(c, w, None);
            let d = &mut self.t[c].d;
            (d.x, d.y, d.margin, d.rel) = (m.left, y + m.top, m, rel);
        }
        out.size.height + m.h()
    }
}

/// Share the available width between columns, CSS 2.1 / Chrome style.
fn distribute(cols: &[Col], avail: f32) -> Vec<f32> {
    let n = cols.len();
    if n == 0 {
        return vec![];
    }
    let min_sum: f32 = cols.iter().map(|c| c.min).sum();
    if avail <= min_sum {
        return cols.iter().map(|c| c.min).collect();
    }
    // What each column would like.
    let want: Vec<f32> = cols
        .iter()
        .map(|c| match c.pct {
            Some(p) => (p * avail).max(c.min),
            None => c.max,
        })
        .collect();
    let sum: f32 = want.iter().sum();
    if sum <= avail {
        let extra = avail - sum;
        let auto: f32 = cols.iter().filter(|c| c.fixed.is_none() && c.pct.is_none()).map(|c| c.max).sum();
        let autos = cols.iter().filter(|c| c.fixed.is_none() && c.pct.is_none()).count();
        let fixed: f32 = cols.iter().filter(|c| c.fixed.is_some() && c.pct.is_none()).map(|c| c.max).sum();
        return cols
            .iter()
            .zip(&want)
            .map(|(c, w)| {
                let is_auto = c.fixed.is_none() && c.pct.is_none();
                let share = if autos > 0 {
                    if !is_auto {
                        0.0
                    } else if auto > 0.0 {
                        c.max / auto
                    } else {
                        1.0 / autos as f32
                    }
                } else if fixed > 0.0 {
                    if c.pct.is_none() { c.max / fixed } else { 0.0 }
                } else {
                    w / sum.max(0.001)
                };
                w + extra * share
            })
            .collect();
    }
    // Between minimum and preferred: percentages first, then fixed, then automatic columns.
    let mut out: Vec<f32> = cols.iter().map(|c| c.min).collect();
    let mut left = avail - min_sum;
    for class in 0..3 {
        let in_class = |c: &Col| match class {
            0 => c.pct.is_some(),
            1 => c.pct.is_none() && c.fixed.is_some(),
            _ => c.pct.is_none() && c.fixed.is_none(),
        };
        let need: f32 = cols.iter().zip(&want).filter(|(c, _)| in_class(c)).map(|(c, w)| (w - c.min).max(0.0)).sum();
        if need <= 0.0 {
            continue;
        }
        let k = (left / need).min(1.0);
        for (i, c) in cols.iter().enumerate().filter(|(_, c)| in_class(c)) {
            out[i] += (want[i] - c.min).max(0.0) * k;
        }
        left -= need * k;
    }
    out
}

/// Collapsed borders of a table between `y0` and `y1` as rectangles in its border box: (rect, owner, side).
pub(crate) fn collapsed_lines(t: &Tree, id: BoxId, y0: f32, y1: f32) -> Vec<(nw_gfx::Rect, BoxId, u8)> {
    let Some(info) = &t[id].d.table else { return vec![] };
    let g = t.grid(id);
    let e = &g.edges;
    let (nr, nc) = (g.rows.len(), g.ncols);
    if info.cols.len() != nc || info.rows.len() != nr || nc == 0 || nr == 0 {
        return vec![];
    }
    let rtl = t[id].style.text.direction == Direction::Rtl;
    let far = |c: (f32, f32), end: bool| if end != rtl { c.0 + c.1 } else { c.0 };
    let col_x = |k: usize| if k < nc { far(info.cols[k], false) } else { far(info.cols[nc - 1], true) };
    let row_y = |r: usize| if r < nr { info.rows[r].0 } else { info.rows[nr - 1].0 + info.rows[nr - 1].1 };
    let mut out: Vec<(nw_gfx::Rect, BoxId, u8)> = Vec::new();
    let rows = info.rows.partition_point(|r| r.0 + r.1 < y0)..info.rows.partition_point(|r| r.0 <= y1);
    for r in rows.start..=rows.end {
        for k in 0..nc {
            let s = e.h[r * nc + k];
            let Some((b, side)) = s.from else { continue };
            // Reach into the corners.
            let near = |r: usize, k: usize| if r < nr { e.v[r * (nc + 1) + k].w } else { 0.0 }.max(if r > 0 { e.v[(r - 1) * (nc + 1) + k].w } else { 0.0 });
            let (l, m) = if rtl { (k + 1, k) } else { (k, k + 1) };
            let (a, c) = ((near(r, l) / 2.0).floor(), (near(r, m) / 2.0).ceil());
            let rect = nw_gfx::Rect { x: col_x(l) - a, y: row_y(r) - (s.w / 2.0).floor(), w: col_x(m) - col_x(l) + a + c, h: s.w };
            match out.last_mut() {
                Some(l) if l.0.y == rect.y && l.0.h == rect.h && k > 0 && t[l.1].style.border == t[b].style.border && l.2 == side => l.0 = l.0.union(&rect),
                _ => out.push((rect, b, side)),
            }
        }
    }
    for k in 0..=nc {
        for r in rows.clone() {
            let s = e.v[r * (nc + 1) + k];
            let Some((b, side)) = s.from else { continue };
            out.push((nw_gfx::Rect { x: col_x(k) - (s.w / 2.0).floor(), y: row_y(r), w: s.w, h: row_y(r + 1) - row_y(r) }, b, side));
        }
    }
    out
}

/// Pixel width helper shared with painting.
pub(crate) fn border_of(t: &Tree, b: BoxId, side: u8) -> (BorderStyle, nw_gfx::Color) {
    let s = &t[b].style;
    let (st, c) = match side {
        0 => (s.border.style.top, s.border.color.top),
        1 => (s.border.style.right, s.border.color.right),
        2 => (s.border.style.bottom, s.border.color.bottom),
        _ => (s.border.style.left, s.border.color.left),
    };
    (st, convert::color(s, c))
}
