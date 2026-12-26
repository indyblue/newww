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
}

/// Column index of every unit for columns of height `h`, unless more than `n` are needed.
fn fill(units: &[Unit], h: f32, n: usize) -> Option<Vec<usize>> {
    let (mut col, mut start) = (0, units.first()?.top);
    let mut out = Vec::with_capacity(units.len());
    for (i, u) in units.iter().enumerate() {
        if i > 0 && (u.forced || u.bottom - start > h + 0.01) {
            col += 1;
            start = u.top;
            if col >= n {
                return None;
            }
        }
        out.push(col);
    }
    Some(out)
}

impl Layouter<'_> {
    pub(crate) fn multicol(&mut self, id: BoxId, cols: (usize, f32, f32), w: f32, h: Option<f32>, off: (f32, f32)) -> Flow {
        if !self.t[id].children.iter().any(|&k| self.t[k].spans_columns()) {
            return self.column_group(id, cols, h, off, true);
        }
        // Elements across all columns stand between groups of columns.
        let kids = std::mem::take(&mut self.t[id].children);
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
        self.t[id].children = kids;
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
            for (i, l) in l.lines.iter().enumerate() {
                units.push(Unit { top: y + l.y, bottom: y + l.y + l.h, kid, line: Some(i), forced: forced && i == 0 });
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
                    whole.push(Unit { top: y, bottom: y + b.d.h, kid: k, line: None, forced });
                }
            }
            units.append(&mut whole);
            units.sort_by(|a, b| a.top.total_cmp(&b.top));
        }
        if units.is_empty() {
            return f;
        }
        let style = self.t[id].style.clone();
        let tallest = units.iter().map(|u| u.bottom - u.top).fold(0.0, f32::max);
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
