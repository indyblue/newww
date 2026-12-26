//! Multi-column containers: content is laid out in one tall column, which is then cut between
//! blocks and lines. Blocks with a frame of their own are never cut.

use crate::boxes::*;
use crate::flow::{Bfc, Flow, Layouter};
use crate::inline::{FragKind, NONE};
use nw_dom::style::ComputedStyle;
use nw_dom::values::*;
use std::rc::Rc;
use taffy::tree::CollapsibleMarginSet as Margins;

/// Number of columns, their width and the gap. `None` for ordinary boxes.
pub(crate) fn columns_of(b: &LBox, w: f32) -> Option<(usize, f32, f32)> {
    let s: &ComputedStyle = &b.style;
    let (count, width) = (s.misc.column_count, s.misc.column_width);
    if b.kind != Kind::Block || b.part != Part::Main || count.is_none() && width.is_none() {
        return None;
    }
    let gap = s.flex.column_gap.as_ref().map_or(s.font.size, |g| g.resolve(w));
    let fit = width.map(|c| ((w + gap) / (c.max(1.0) + gap)).floor().max(1.0) as usize);
    let n = match (count, fit) {
        (Some(n), Some(f)) => (n as usize).min(f),
        (Some(n), None) => n as usize,
        (None, f) => f.unwrap_or(1),
    }
    .clamp(1, 1000);
    Some((n, ((w - gap * (n as f32 - 1.0)) / n as f32).max(0.0), gap))
}

/// A piece that stays whole: a child, or one line of it. Positions are in the content box.
struct Unit {
    top: f32,
    bottom: f32,
    kid: BoxId,
    line: Option<usize>,
    /// Starts a new column.
    forced: bool,
    /// No line of a paragraph stands alone: this one stays with the one before if it can.
    glued: bool,
}

/// Column index of every unit for columns of height `h`, unless more than `n` are needed.
fn fill(units: &[Unit], h: f32, n: usize) -> Option<Vec<usize>> {
    let (mut col, mut start, mut first) = (0, units.first()?.top, 0);
    let mut out = Vec::with_capacity(units.len());
    for (i, u) in units.iter().enumerate() {
        if i > 0 && (u.forced || u.bottom - start > h + 0.01) {
            col += 1;
            let with = (first + 1..=i).rev().find(|&k| !units[k].glued).unwrap_or(i);
            out[with..].fill(col);
            (start, first) = (units[with].top, with);
            if col >= n {
                return None;
            }
        }
        out.push(col);
    }
    Some(out)
}

/// What stands between and inside the columns of a container: its children, where a plain wrapper
/// around an element across all columns counts as its own children.
pub(crate) fn column_children(t: &Tree, id: BoxId) -> Vec<BoxId> {
    let mut out = Vec::new();
    for &k in &t[id].children {
        if wraps_span(t, k) { out.extend(column_children(t, k)) } else { out.push(k) }
    }
    out
}
fn wraps_span(t: &Tree, id: BoxId) -> bool {
    let (b, l) = (&t[id], &t[id].style.layout);
    // Something with a frame or a width of its own stays in one column with all it has.
    let plain = b.kind == Kind::Block && !b.ifc && b.in_flow() && !b.bfc_root() && b.marker.is_none() && l.width.is_auto() && l.height.is_auto() && {
        let (p, m, w) = (&l.padding, &l.margin, &b.style.border.width);
        let none = |v: &LengthPercentage| *v == LengthPercentage::Px(0.0);
        none(&p.left) && none(&p.right) && none(&p.top) && none(&p.bottom) && w.left + w.right + w.top + w.bottom == 0.0 && [&m.left, &m.right].into_iter().all(|m| m.resolve(0.0) == Some(0.0))
    };
    plain && b.children.iter().any(|&k| t[k].spans_columns() || wraps_span(t, k))
}

impl Layouter<'_> {
    /// The margins of the wrappers that `column_children` looked through, where a child begins or
    /// ends them.
    pub(crate) fn wrapper_margins(&self, id: BoxId, child: BoxId, w: f32) -> (Margins, Margins) {
        let (mut top, mut bottom) = (Margins::ZERO, Margins::ZERO);
        let (mut first, mut last, mut at) = (true, true, child);
        while self.t[at].parent != id && self.t[at].parent != BoxId::ROOT && (first || last) {
            let p = self.t[at].parent;
            let flows = |k: &&BoxId| self.t[**k].in_flow();
            first &= self.t[p].children.iter().find(flows) == Some(&at);
            last &= self.t[p].children.iter().rev().find(flows) == Some(&at);
            let m = self.margins(&self.t[p].style, w);
            if first {
                top = top.collapse_with_margin(m.top);
            }
            if last {
                bottom = bottom.collapse_with_margin(m.bottom);
            }
            at = p;
        }
        (top, bottom)
    }

    /// Places the wrappers that `column_children` looked through around what is in them. Returns
    /// the top and bottom of all.
    fn place_wrappers(&mut self, id: BoxId, w: f32, h: Option<f32>, off: (f32, f32)) -> (f32, f32) {
        let (mut top, mut bottom) = (f32::INFINITY, f32::NEG_INFINITY);
        for k in self.t[id].children.clone() {
            if wraps_span(self.t, k) {
                let (a, z) = self.place_wrappers(k, w, h, off);
                for c in self.t[k].children.clone() {
                    let d = &mut self.t[c].d;
                    (d.x, d.y) = (d.x - off.0, d.y - a);
                    (d.static_x.start, d.static_x.end) = (d.static_x.start - off.0, d.static_x.end - off.0);
                    (d.static_y.start, d.static_y.end) = (d.static_y.start - a, d.static_y.end - a);
                }
                let rel = self.relative_offset(k, w, h);
                let d = &mut self.t[k].d;
                d.cache.drop_full();
                (d.x, d.y, d.w, d.h, d.rel, d.shift) = (off.0, a, w, z - a, rel, 0.0);
                (d.margin, d.border, d.padding, d.lines) = (Edges::default(), Edges::default(), Edges::default(), None);
            }
            if self.t[k].in_flow() {
                let d = &self.t[k].d;
                (top, bottom) = (top.min(d.y), bottom.max(d.y + d.h));
            }
        }
        if top > bottom { (off.1, off.1) } else { (top, bottom) }
    }

    pub(crate) fn multicol(&mut self, id: BoxId, cols: (usize, f32, f32), w: f32, h: Option<f32>, off: (f32, f32)) -> Flow {
        let kids = column_children(self.t, id);
        if !kids.iter().any(|&k| self.t[k].spans_columns()) {
            return self.column_group(id, cols, h, off, true);
        }
        // Elements across all columns stand between groups of columns.
        let own = std::mem::take(&mut self.t[id].children);
        let mut f = Flow { h: 0.0, first: None, last: None, trailing: Margins::ZERO };
        let mut pending = Margins::ZERO;
        let mut rest = &kids[..];
        while let Some(&k) = rest.first() {
            let y;
            let (first, last);
            if self.t[k].spans_columns() {
                rest = &rest[1..];
                let style = self.t[k].style.clone();
                let m = self.margins(&style, w);
                y = f.h + pending.collapse_with_margin(m.top).resolve();
                let kw = self.used_width(k, w, h, w - m.w(), true);
                let out = self.sized(k, kw, None, (w, h), true);
                let free = (w - kw - m.w()).max(0.0);
                let x = match (style.layout.margin.left.is_auto(), style.layout.margin.right.is_auto()) {
                    (true, true) => free / 2.0,
                    (true, false) => free,
                    _ => 0.0,
                };
                let rel = self.relative_offset(k, w, h);
                let d = &mut self.t[k].d;
                (d.x, d.y, d.rel, d.margin) = (off.0 + m.left + x, off.1 + y, rel, m);
                f.h = y + out.size.height;
                pending = Margins::from_margin(m.bottom);
                (first, last) = (out.baselines.first, out.baselines.last);
            } else {
                let n = rest.iter().position(|&k| self.t[k].spans_columns()).unwrap_or(rest.len());
                self.t[id].children = rest[..n].to_vec();
                rest = &rest[n..];
                y = f.h + pending.resolve();
                pending = Margins::ZERO;
                let g = self.column_group(id, cols, h.map(|h| (h - y).max(0.0)), (off.0, off.1 + y), rest.is_empty());
                f.h = y + g.h;
                (first, last) = (g.first, g.last);
            }
            f.first = f.first.or(first.map(|b| b + y));
            f.last = last.map(|b| b + y).or(f.last);
        }
        f.h += pending.resolve();
        self.t[id].children = own;
        self.place_wrappers(id, w, h, off);
        f
    }

    /// One group of columns. Only the last one may leave columns empty to fill the height.
    fn column_group(&mut self, id: BoxId, (n, cw, gap): (usize, f32, f32), h: Option<f32>, off: (f32, f32), last: bool) -> Flow {
        // Lines are moved below, so cached ones from last time are of no use.
        for k in self.t[id].children.clone() {
            self.t[k].d.cache.drop_full();
        }
        self.touched = true;
        self.content_offset = off;
        let mut f = self.flow(id, cw, h, true, &mut Bfc::default(), 0.0, 0.0, false);
        let mut units = Vec::new();
        let mut lines_of = |t: &Tree, kid: BoxId, y: f32, forced: bool| -> bool {
            let Some(l) = t[kid].d.lines.as_ref().filter(|l| !l.lines.is_empty()) else { return false };
            let n = l.lines.len();
            for (i, l) in l.lines.iter().enumerate() {
                units.push(Unit { top: y + l.y, bottom: y + l.y + l.h, kid, line: Some(i), forced: forced && i == 0, glued: i == 1 || i > 2 && i + 1 == n });
            }
            true
        };
        if self.t[id].ifc {
            lines_of(self.t, id, 0.0, false);
        } else {
            let force = |v: BreakValue| matches!(v, BreakValue::Column | BreakValue::Always | BreakValue::All);
            let mut after = false;
            let mut whole = Vec::new();
            for &k in &self.t[id].children {
                let b = &self.t[k];
                if !b.in_flow() {
                    continue;
                }
                let l = &b.style.layout;
                let forced = force(l.break_before) || after;
                after = force(l.break_after);
                let plain = b.ifc && b.marker.is_none() && !b.bfc_root() && b.d.border.h() + b.d.padding.h() == 0.0 && b.style.background.color.is_transparent() && l.break_inside == BreakValue::Auto;
                let y = b.d.y - off.1;
                if !plain || !lines_of(self.t, k, y, forced) {
                    whole.push(Unit { top: y, bottom: y + b.d.h, kid: k, line: None, forced, glued: false });
                }
            }
            units.append(&mut whole);
            units.sort_by(|a, b| a.top.total_cmp(&b.top));
        }
        if units.is_empty() {
            return f;
        }
        let style = self.t[id].style.clone();
        let mut top = 0.0;
        let stretch = |u: &Unit| {
            if !u.glued {
                top = u.top;
            }
            u.bottom - top
        };
        let tallest = units.iter().map(stretch).fold(0.0, f32::max);
        let balanced = || {
            let (mut lo, mut hi) = (tallest.max(f.h / n as f32), f.h.max(tallest));
            if fill(&units, lo, n).is_some() {
                return lo;
            }
            for _ in 0..24 {
                if hi - lo <= 0.5 {
                    break;
                }
                let mid = (lo + hi) / 2.0;
                if fill(&units, mid, n).is_some() { hi = mid } else { lo = mid }
            }
            hi
        };
        let height = match h {
            Some(h) if style.misc.column_fill == ColumnFill::Auto && last => h,
            Some(h) => balanced().min(h),
            None => balanced(),
        };
        // Too much for the given height: more columns than asked for, overflowing sideways.
        let cols = fill(&units, height.max(1.0), n).or_else(|| fill(&units, height.max(1.0), usize::MAX)).unwrap_or_default();
        let rtl = style.text.direction == Direction::Rtl;
        let (mut col, mut start, mut used) = (0, units[0].top.min(0.0), 0f32);
        let mut moves: Vec<(BoxId, Vec<(f32, f32)>)> = Vec::new();
        for (u, &c) in units.iter().zip(&cols) {
            if c != col {
                (col, start) = (c, u.top);
            }
            used = used.max(u.bottom - start);
            let dx = c as f32 * (cw + gap);
            let by = (if rtl { (n - 1) as f32 * (cw + gap) - dx } else { dx }, -start);
            match u.line {
                None => {
                    let d = &mut self.t[u.kid].d;
                    (d.x, d.y) = (d.x + by.0, d.y + by.1);
                }
                Some(_) => match moves.last_mut() {
                    Some(m) if m.0 == u.kid => m.1.push(by),
                    _ => moves.push((u.kid, vec![by])),
                },
            }
        }
        // The margin at the end of a wrapper counts, others do not.
        let end = self.t[id].children.iter().rev().find(|k| self.t[**k].in_flow());
        if end.is_some_and(|k| self.wrapper_margins(id, *k, cw).1.resolve() > 0.0) {
            used = used.max(f.h - start);
        }
        for (kid, by) in moves {
            self.move_lines(id, kid, &by, off, used);
        }
        f.h = used.max(f.h / n as f32);
        f
    }

    /// Shift lines of `kid`. Unless it is the container itself, it then covers all columns.
    fn move_lines(&mut self, id: BoxId, kid: BoxId, by: &[(f32, f32)], off: (f32, f32), h: f32) {
        let Some(lines) = self.t[kid].d.lines.take() else { return };
        let Ok(mut lines) = Rc::try_unwrap(lines) else { return };
        let kid_y = if kid == id { 0.0 } else { self.t[kid].d.y - off.1 };
        let kids = self.t[kid].inline_boxes.clone();
        let mut seen = vec![false; kids.len()];
        for (l, &(dx, dy)) in lines.lines.iter_mut().zip(by) {
            let dy = dy + kid_y;
            (l.y, l.x0, l.x1) = (l.y + dy, l.x0 + dx, l.x1 + dx);
            for f in &mut lines.frags[l.frags.start as usize..l.frags.end as usize] {
                (f.x, f.y, f.base) = (f.x + dx, f.y + dy, f.base + dy);
                if f.bx != NONE && !matches!(f.kind, FragKind::Text { .. }) && !std::mem::replace(&mut seen[f.bx as usize], true) {
                    let d = &mut self.t[kids[f.bx as usize]].d;
                    (d.x, d.y) = (d.x + dx, d.y + dy);
                }
            }
        }
        lines.w = lines.lines.iter().map(|l| l.x1).fold(0.0, f32::max);
        lines.h = lines.lines.iter().map(|l| l.y + l.h).fold(0.0, f32::max);
        let w = lines.w;
        let d = &mut self.t[kid].d;
        d.lines = Some(Rc::new(lines));
        if kid != id {
            (d.y, d.h, d.w) = (off.1, h, d.w.max(w));
        }
    }
}
