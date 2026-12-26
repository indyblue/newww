//! The layout pass: sizing, block flow, floats, positioned boxes, and the bridge to taffy for
//! flex and grid.

use crate::boxes::*;
use crate::columns::columns_of;
use crate::controls::Control;
use crate::convert;
use nw_dom::style::{BoxStyle, ComputedStyle, FontStyleGroup};
use nw_dom::values::*;
use nw_gfx::{FontContext, FontSet, Rect};
use rustc_hash::FxHashMap;
use std::rc::Rc;
use std::sync::Arc;
use taffy::tree::{Baselines, CollapsibleMarginSet as Margins, ScrollableOverflow};
use taffy::{AvailableSpace, LayoutInput, LayoutOutput, RequestedAxis, RunMode, SizingMode};

pub(crate) type FontCache = FxHashMap<usize, (Rc<FontStyleGroup>, Arc<FontSet>)>;

pub(crate) struct Layouter<'a> {
    pub t: &'a mut Tree,
    pub fonts: &'a FontContext,
    pub font_cache: &'a mut FontCache,
    pub lang: &'a str,
    pub viewport: (f32, f32),
    /// Offset of the content box being laid out inside its border box.
    pub content_offset: (f32, f32),
    /// Set when positions inside the box being laid out were written, even while only measuring.
    pub touched: bool,
}

// ---------------------------------------------------------------------------------------------
// Floats

struct FloatBox {
    left: bool,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
}

/// Block formatting context: the floats placed so far.
#[derive(Default)]
pub(crate) struct Bfc {
    floats: Vec<FloatBox>,
}

impl Bfc {
    pub fn is_empty(&self) -> bool {
        self.floats.is_empty()
    }

    /// Free horizontal range at `y..y+h` within `x0..x1`.
    pub fn band(&self, y: f32, h: f32, x0: f32, x1: f32) -> (f32, f32) {
        let (mut a, mut b) = (x0, x1);
        for f in &self.floats {
            if f.y0 < y + h.max(0.01) && f.y1 > y + 0.001 {
                if f.left { a = a.max(f.x1) } else { b = b.min(f.x0) }
            }
        }
        (a, b.max(a))
    }

    /// Lowest `y` below the given one where a float ends.
    pub fn next_bottom(&self, y: f32) -> Option<f32> {
        self.floats.iter().map(|f| f.y1).filter(|&b| b > y + 0.001).min_by(f32::total_cmp)
    }

    fn clear(&self, c: Clear) -> f32 {
        self.floats
            .iter()
            .filter(|f| match c {
                Clear::None => false,
                Clear::Left => f.left,
                Clear::Right => !f.left,
                Clear::Both => true,
            })
            .map(|f| f.y1)
            .fold(f32::NEG_INFINITY, f32::max)
    }

    fn bottom(&self) -> f32 {
        self.floats.iter().map(|f| f.y1).fold(f32::NEG_INFINITY, f32::max)
    }
}

/// Result of laying out the inside of a block container.
pub(crate) struct Flow {
    pub h: f32,
    pub first: Option<f32>,
    pub last: Option<f32>,
    /// Bottom margin that collapses through the container's own bottom edge.
    pub trailing: Margins,
}

fn definite(a: AvailableSpace) -> Option<f32> {
    match a {
        AvailableSpace::Definite(v) => Some(v),
        _ => None,
    }
}

/// A picture or form control with a width in percent can shrink to nothing for the smallest size
/// of its container.
fn shrinks_away(l: &BoxStyle) -> bool {
    [&l.width, &l.max_width].into_iter().any(|v| v.length().is_some_and(|v| v.has_percent()))
}

fn clamp(v: f32, min: f32, max: f32) -> f32 {
    v.min(max).max(min)
}

impl Layouter<'_> {
    pub(crate) fn margins(&self, s: &ComputedStyle, basis: f32) -> Edges {
        let m = &s.layout.margin;
        let f = |v: &LengthPercentageAuto| v.resolve(basis).unwrap_or(0.0);
        Edges { top: f(&m.top), right: f(&m.right), bottom: f(&m.bottom), left: f(&m.left) }
    }

    /// Border and padding of a box.
    pub(crate) fn frame(&self, id: BoxId, basis: f32) -> (Edges, Edges) {
        let b = &self.t[id];
        if b.kind == Kind::Cell
            && let Some(e) = b.cell_border
        {
            return (e, convert::padding_edges(&b.style, basis));
        }
        if b.kind == Kind::Table && b.style.inherited.border_collapse == BorderCollapse::Collapse {
            return (b.cell_border.unwrap_or_default(), Edges::default());
        }
        if matches!(b.kind, Kind::Row | Kind::RowGroup | Kind::Col | Kind::ColGroup) {
            return Default::default();
        }
        (convert::border_edges(&b.style), convert::padding_edges(&b.style, basis))
    }

    pub(crate) fn relative_offset(&self, id: BoxId, w: f32, h: Option<f32>) -> (f32, f32) {
        let s = &self.t[id].style;
        if s.layout.position != PositionKind::Relative {
            return (0.0, 0.0);
        }
        let i = &s.layout.inset;
        let x = match (i.left.resolve(w), i.right.resolve(w)) {
            (Some(l), Some(_)) if s.text.direction == Direction::Ltr => l,
            (_, Some(r)) => -r,
            (Some(l), None) => l,
            _ => 0.0,
        };
        let v = |l: &LengthPercentageAuto| match l {
            LengthPercentageAuto::Length(l) => l.maybe_resolve(h),
            _ => None,
        };
        let y = v(&i.top).or_else(|| v(&i.bottom).map(|b| -b)).unwrap_or(0.0);
        (x, y)
    }

    // -----------------------------------------------------------------------------------------
    // Widths

    /// Border-box height and its limits as far as the style decides them, in a containing block
    /// `cb_h` high. Percentages of padding and margins are of `basis`.
    fn heights(&self, id: BoxId, basis: f32, cb_h: Option<f32>) -> (Option<f32>, f32, f32) {
        let l = &self.t[id].style.layout;
        let (border, padding) = self.frame(id, basis);
        let pb = border.h() + padding.h();
        let len = |v: &Size| match v {
            Size::Stretch => cb_h.map(|h| (h - self.margins(&self.t[id].style, basis).h()).max(pb)),
            v => v.length().and_then(|v| v.maybe_resolve(cb_h)).map(|v| if l.box_sizing == BoxSizing::ContentBox { v + pb } else { v.max(pb) }),
        };
        let (min, max) = (len(&l.min_height).unwrap_or(0.0), len(&l.max_height).unwrap_or(f32::INFINITY));
        (len(&l.height).map(|h| clamp(h, min, max)), min, max)
    }

    /// Height of the content for percentages in it, in a containing block `cb_h` high.
    fn inner_height(&self, id: BoxId, cb_h: Option<f32>) -> Option<f32> {
        let b = &self.t[id];
        // Percentages look through anonymous boxes.
        if b.part == Part::Anon && !b.item {
            return cb_h;
        }
        let (border, padding) = self.frame(id, 0.0);
        self.heights(id, 0.0, cb_h).0.map(|h| (h - border.h() - padding.h()).max(0.0))
    }

    /// The width that a border-box height gives a box with a ratio.
    fn width_from(&self, id: BoxId, h: f32) -> Option<f32> {
        let r = convert::ratio(&self.t[id])?;
        if convert::ratio_of_border_box(&self.t[id]) {
            return Some(h * r);
        }
        let (border, padding) = self.frame(id, 0.0);
        Some((h - border.h() - padding.h()).max(0.0) * r + border.w() + padding.w())
    }

    /// The height that a border-box width gives a box with a ratio.
    fn height_from(&self, id: BoxId, w: f32) -> Option<f32> {
        let r = convert::ratio(&self.t[id])?;
        if convert::ratio_of_border_box(&self.t[id]) {
            return Some(w / r);
        }
        let (border, padding) = self.frame(id, 0.0);
        Some((w - border.w() - padding.w()).max(0.0) / r + border.h() + padding.h())
    }

    /// A border-box width as far as `min-width` and `max-width` allow it.
    fn within_limits(&self, id: BoxId, w: f32, cb_w: f32) -> f32 {
        let l = &self.t[id].style.layout;
        let (border, padding) = self.frame(id, cb_w);
        let pb = border.w() + padding.w();
        let len = |v: &Size| v.length().map(|v| v.resolve(cb_w) + if l.box_sizing == BoxSizing::ContentBox { pb } else { 0.0 });
        clamp(w, len(&l.min_width).unwrap_or(0.0), len(&l.max_width).unwrap_or(f32::INFINITY)).max(pb)
    }

    /// What `min-height` and `max-height` mean for the width of a box with a ratio but no height.
    fn limits_from_height(&self, id: BoxId, cb_h: Option<f32>) -> (f32, f32) {
        match self.heights(id, 0.0, cb_h) {
            (None, min, max) => (self.width_from(id, min).unwrap_or(0.0), self.width_from(id, max).unwrap_or(f32::INFINITY)),
            _ => (0.0, f32::INFINITY),
        }
    }

    /// Min-content and max-content border-box widths, as if `width` were `auto`. `h` is the height
    /// of the content if percentages in it can refer to that.
    pub(crate) fn min_max(&mut self, id: BoxId, h: Option<f32>) -> (f32, f32) {
        if let Some(m) = self.t[id].d.cache.min_max(h) {
            return m;
        }
        let (border, padding) = self.frame(id, 0.0);
        let pb = border.w() + padding.w();
        let r = match self.t[id].kind.clone() {
            _ if let (Some(w), _) = convert::contained(&self.t[id]) => (w + pb, w + pb),
            Kind::Flex | Kind::Grid => {
                let mut go = |a| {
                    self.compute(
                        id,
                        LayoutInput {
                            run_mode: RunMode::ComputeSize,
                            sizing_mode: SizingMode::ContentSize,
                            axis: RequestedAxis::Horizontal,
                            known_dimensions: taffy::Size { width: None, height: h.map(|h| h + border.h() + padding.h()) },
                            known_dimensions_are_definite: taffy::Size { width: true, height: true },
                            parent_size: taffy::Size::NONE,
                            available_space: taffy::Size { width: a, height: AvailableSpace::MaxContent },
                            vertical_margins_are_collapsible: taffy::Line::FALSE,
                        },
                    )
                    .size
                    .width
                };
                let max = go(AvailableSpace::MaxContent);
                (go(AvailableSpace::MinContent).min(max), max)
            }
            Kind::Table => self.table_min_max(id),
            Kind::Replaced(_) => {
                let w = self.replaced_size(id, None, h, None, None).0;
                (w, w)
            }
            Kind::Control(c) => {
                let w = self.control_width(id, &c) + pb;
                (w, w)
            }
            _ if self.t[id].ifc => {
                let (a, b) = self.inline_min_max(id, h);
                (a + pb, b + pb)
            }
            _ => {
                let (mut min, mut max, mut floats) = (0f32, 0f32, 0f32);
                for c in self.t[id].children.clone() {
                    if self.t[c].abspos() {
                        continue;
                    }
                    let (a, b) = self.contribution(c, h);
                    min = min.max(a);
                    if self.t[c].floats() {
                        floats += b;
                        max = max.max(floats);
                    } else {
                        floats = 0.0;
                        max = max.max(b);
                    }
                }
                (min + pb, max + pb)
            }
        };
        let r = match h.and_then(|h| self.width_from(id, h + border.h() + padding.h())) {
            // The automatic minimum keeps content from overflowing a box with a ratio.
            Some(w) => {
                let l = &self.t[id].style.layout;
                let w = if l.min_width.is_auto() && l.overflow_x == Overflow::Visible { w.max(r.0) } else { w };
                (w, w)
            }
            None => r,
        };
        self.t[id].d.cache.store_min_max(h, r);
        r
    }

    /// Min/max-content contribution to a parent `cb_h` high: margin box, honouring `width` and friends.
    pub(crate) fn contribution(&mut self, id: BoxId, cb_h: Option<f32>) -> (f32, f32) {
        let s = self.t[id].style.clone();
        let l = &s.layout;
        let m = self.margins(&s, 0.0).w();
        let (border, padding) = self.frame(id, 0.0);
        let pb = border.w() + padding.w();
        let inner = self.inner_height(id, cb_h);
        let outer = |v: f32| if l.box_sizing == BoxSizing::ContentBox { v + pb } else { v.max(pb) };
        let content = |me: &mut Self| {
            let (mm, limits) = (me.min_max(id, inner), me.limits_from_height(id, cb_h));
            (clamp(mm.0, limits.0, limits.1), clamp(mm.1, limits.0, limits.1))
        };
        let resolve = |me: &mut Self, v: &Size| match v {
            Size::Length(LengthPercentage::Px(v)) => Some((outer(*v), outer(*v))),
            v if !v.is_intrinsic() || matches!(me.t[id].kind, Kind::Replaced(_)) => None,
            v => {
                let (min, max) = content(me);
                Some(match v {
                    Size::MinContent => (min, min),
                    Size::MaxContent => (max, max),
                    Size::FitContent(Some(LengthPercentage::Px(v))) => (clamp(outer(*v), min, max), clamp(outer(*v), min, max)),
                    _ => (min, max),
                })
            }
        };
        let (mut min, mut max) = if let Some(w) = resolve(self, &l.width) {
            w
        } else if let Kind::Replaced(_) = self.t[id].kind {
            let w = self.replaced_size(id, None, cb_h, None, None).0;
            (w, w)
        } else if l.width == Size::Auto {
            content(self)
        } else {
            self.min_max(id, inner)
        };
        if matches!(self.t[id].kind, Kind::Replaced(_) | Kind::Control(_)) && shrinks_away(l) {
            min = 0.0;
        }
        if let Some(v) = resolve(self, &l.max_width) {
            (min, max) = (min.min(v.0), max.min(v.1));
        }
        let floor = resolve(self, &l.min_width).unwrap_or_default();
        (min.max(floor.0) + m, max.max(floor.1) + m)
    }

    /// Whether a block takes all the room of its line. Tables, buttons and form controls do not.
    pub(crate) fn fills_line(&self, id: BoxId) -> bool {
        !self.t[id].center && !matches!(self.t[id].kind, Kind::Table | Kind::Control(_))
    }

    /// Used border-box width of a box in a containing block `cb_w` wide with `avail` room, which it
    /// fills with `stretch` if its width is `auto`.
    pub(crate) fn used_width(&mut self, id: BoxId, cb_w: f32, cb_h: Option<f32>, avail: f32, stretch: bool) -> f32 {
        let s = self.t[id].style.clone();
        let l = &s.layout;
        let (border, padding) = self.frame(id, cb_w);
        let pb = border.w() + padding.w();
        if let Kind::Replaced(_) = self.t[id].kind {
            return self.replaced_size(id, Some(cb_w), cb_h, Some(avail), None).0;
        }
        let outer = |v: f32| if l.box_sizing == BoxSizing::ContentBox { v + pb } else { v };
        let inner = self.inner_height(id, cb_h);
        let limited = |me: &mut Self| {
            let ((a, b), (min, max)) = (me.min_max(id, inner), me.limits_from_height(id, cb_h));
            (clamp(a, min, max), clamp(b, min, max))
        };
        let resolve = |me: &mut Self, v: &Size| -> Option<f32> {
            Some(match v {
                Size::Length(p) => outer(p.resolve(cb_w)),
                Size::MinContent => limited(me).0,
                Size::MaxContent => limited(me).1,
                Size::FitContent(lim) => {
                    let (a, b) = limited(me);
                    clamp(lim.as_ref().map_or(avail, |l| l.resolve(cb_w)), a, b)
                }
                Size::Stretch => avail,
                _ => return None,
            })
        };
        let w = match resolve(self, &l.width) {
            Some(w) => w,
            None => {
                let from_height = inner.is_some() && convert::ratio(&self.t[id]).is_some();
                let w = if stretch && !from_height {
                    avail
                } else {
                    let (a, b) = self.min_max(id, inner);
                    clamp(avail, a, b)
                };
                let (min, max) = self.limits_from_height(id, cb_h);
                clamp(w, min, max)
            }
        };
        let max = resolve(self, &l.max_width).unwrap_or(f32::INFINITY);
        let min = resolve(self, &l.min_width).unwrap_or(0.0);
        let mut w = clamp(w, min, max).max(pb);
        if self.t[id].kind == Kind::Table {
            w = w.max(self.min_max(id, None).0);
        }
        w
    }

    /// Lay out with a known width; the height follows from the style and content.
    pub(crate) fn sized(&mut self, id: BoxId, w: f32, h: Option<f32>, cb: (f32, Option<f32>), perform: bool) -> LayoutOutput {
        self.compute(id, self.input(w, h, cb, perform))
    }

    fn input(&self, w: f32, h: Option<f32>, cb: (f32, Option<f32>), perform: bool) -> LayoutInput {
        LayoutInput {
            run_mode: if perform { RunMode::PerformLayout } else { RunMode::ComputeSize },
            sizing_mode: SizingMode::InherentSize,
            axis: RequestedAxis::Both,
            known_dimensions: taffy::Size { width: Some(w), height: h },
            known_dimensions_are_definite: taffy::Size { width: true, height: true },
            parent_size: taffy::Size { width: Some(cb.0), height: cb.1 },
            available_space: taffy::Size { width: AvailableSpace::Definite(w), height: AvailableSpace::MaxContent },
            vertical_margins_are_collapsible: taffy::Line::FALSE,
        }
    }

    /// Border-box size of an image or similar.
    /// Border box of a picture and the like. Without `width` or `height` on the axis `open`.
    pub(crate) fn replaced_size(&mut self, id: BoxId, cb_w: Option<f32>, cb_h: Option<f32>, avail: Option<f32>, open: Option<RequestedAxis>) -> (f32, f32) {
        let b = &self.t[id];
        let s = b.style.clone();
        let l = &s.layout;
        let (border, padding) = self.frame(id, cb_w.unwrap_or(0.0));
        let frame = (border.w() + padding.w(), border.h() + padding.h());
        let cbox = l.box_sizing == BoxSizing::ContentBox;
        let mut n = match convert::contained(b) {
            (None, _) => b.natural,
            (w, h) => crate::boxes::Natural { w, h: h.or(b.natural.h), ratio: None },
        };
        let ratio = convert::ratio(b);
        // A ratio of the border box needs all sizes to be those of the border box.
        let border_box = l.aspect_ratio.ratio.is_some() && convert::ratio_of_border_box(b);
        let (pw, ph) = if border_box { (0.0, 0.0) } else { frame };
        if border_box {
            (n.w, n.h) = (n.w.map(|w| w + frame.0), n.h.map(|h| h + frame.1));
        }
        let content = |v: f32, p: f32| if cbox { v } else { (v - p).max(0.0) };
        let len = |v: &Size, cb: Option<f32>, p: f32| match v {
            Size::Length(l) => l.maybe_resolve(cb).map(|v| content(v, p)),
            Size::Stretch => cb.map(|c| c - p),
            _ => None,
        };
        let w = len(&l.width, cb_w, pw).filter(|_| open != Some(RequestedAxis::Horizontal));
        let h = len(&l.height, cb_h, ph).filter(|_| open != Some(RequestedAxis::Vertical));
        // What the content asks for on one axis if only the other one is given, or limited.
        let within = |v: Option<f32>, min: Option<f32>, max: Option<f32>| v.map(|v| clamp(v, min.unwrap_or(0.0), max.unwrap_or(f32::INFINITY)));
        let (across, along) = (|h: Option<f32>| h.zip(ratio).map(|(h, r)| h * r), |w: Option<f32>| w.zip(ratio).map(|(w, r)| w / r));
        let natural_w = within(across(h).or(n.w), across(len(&l.min_height, cb_h, ph)), across(len(&l.max_height, cb_h, ph)));
        let natural_h = within(along(w).or(n.h), along(len(&l.min_width, cb_w, pw)), along(len(&l.max_width, cb_w, pw)));
        let limit = |v: &Size, cb, p, natural: Option<f32>| if v.is_intrinsic() { natural } else { len(v, cb, p) };
        let (min_w, max_w) = (limit(&l.min_width, cb_w, pw, natural_w).unwrap_or(0.0), limit(&l.max_width, cb_w, pw, natural_w).unwrap_or(f32::INFINITY));
        let (min_h, max_h) = (limit(&l.min_height, cb_h, ph, natural_h).unwrap_or(0.0), limit(&l.max_height, cb_h, ph, natural_h).unwrap_or(f32::INFINITY));
        let max_w = max_w.max(min_w);
        let max_h = max_h.max(min_h);
        let (w, h) = match (w, h) {
            (Some(w), Some(h)) => (clamp(w, min_w, max_w), clamp(h, min_h, max_h)),
            (Some(w), None) => {
                let w = clamp(w, min_w, max_w);
                let h = ratio.map(|r| w / r).or(n.h).unwrap_or(150.0);
                (w, clamp(h, min_h, max_h))
            }
            (None, Some(h)) => {
                let h = clamp(h, min_h, max_h);
                let w = ratio.map(|r| h * r).or(n.w).unwrap_or(300.0);
                (clamp(w, min_w, max_w), h)
            }
            (None, None) => {
                let (w, h) = match (n.w, n.h, ratio) {
                    (Some(w), Some(h), Some(r)) if (w / h.max(0.001) - r).abs() > 0.01 => (w, w / r),
                    (Some(w), Some(h), _) => (w, h),
                    (Some(w), None, Some(r)) => (w, w / r),
                    (None, Some(h), Some(r)) => (h * r, h),
                    (None, None, Some(r)) => {
                        let w = avail.map_or(300.0, |a| a - pw);
                        (w, w / r)
                    }
                    (w, h, None) => (w.unwrap_or(300.0), h.unwrap_or(150.0)),
                };
                constrain(w, h, ratio, (min_w, max_w), (min_h, max_h))
            }
        };
        ((w + pw).max(frame.0), (h + ph).max(frame.1))
    }

    // -----------------------------------------------------------------------------------------
    // Dispatch

    pub(crate) fn compute(&mut self, id: BoxId, i: LayoutInput) -> LayoutOutput {
        if i.run_mode == RunMode::PerformHiddenLayout {
            return LayoutOutput::HIDDEN;
        }
        if let Some(o) = self.t[id].d.cache.get(&i) {
            if i.run_mode == RunMode::PerformLayout {
                let d = &mut self.t[id].d;
                (d.w, d.h) = (o.size.width, o.size.height);
            }
            return o;
        }
        let before = std::mem::replace(&mut self.touched, false);
        let out = self.compute_uncached(id, i, None);
        if i.run_mode == RunMode::PerformLayout {
            self.touched = true;
        } else if self.touched {
            // Measuring moved descendants, so an earlier full layout no longer describes them.
            self.t[id].d.cache.drop_full();
        }
        self.touched |= before;
        self.t[id].d.cache.store(&i, &out);
        out
    }

    fn compute_uncached(&mut self, id: BoxId, mut i: LayoutInput, bfc: Option<(&mut Bfc, f32, f32)>) -> LayoutOutput {
        let perform = i.run_mode == RunMode::PerformLayout;
        self.t[id].d.settled = false;
        let saved = self.content_offset;
        if let (Kind::Flex | Kind::Grid, None, AvailableSpace::Definite(a)) = (&self.t[id].kind, i.known_dimensions.width, i.available_space.width) {
            // Taffy would take the width of the content even if there is less room.
            i.known_dimensions.width = Some(if i.sizing_mode == SizingMode::InherentSize {
                self.used_width(id, i.parent_size.width.unwrap_or(a), i.parent_size.height, a, false)
            } else {
                let inner = self.inner_height(id, i.parent_size.height);
                let (min, max) = self.min_max(id, inner);
                clamp(a, min, max)
            });
        }
        let mut out = if matches!(self.t[id].kind, Kind::Flex | Kind::Grid) {
            self.contain(id, &mut i);
            self.content_limits(id, &i);
            self.own_height(id, &mut i);
            let mut out = self.compute_taffy(id, i);
            out.baselines.last = out.baselines.last.or(out.baselines.first);
            if i.known_dimensions.width.is_none()
                && let Some(h) = i.known_dimensions.height.or(self.heights(id, i.parent_size.width.unwrap_or(0.0), i.parent_size.height).0)
                && let Some(w) = self.width_from(id, h)
            {
                let l = &self.t[id].style.layout;
                out.size.width = if l.min_width.is_auto() && l.overflow_x == Overflow::Visible { w.max(out.size.width) } else { w };
            }
            out
        } else {
            self.compute_block(id, i, bfc)
        };
        self.content_offset = saved;
        for c in &out.oof_candidates.take() {
            let b = BoxId(u64::from(c.node) as u32);
            let conv = |p: &taffy::tree::AxisStaticPosition| StaticAxis {
                start: p.area.start,
                end: p.area.end,
                align: match p.align.keyword {
                    taffy::tree::AxisStaticEdge::Start => StaticAlign::Start,
                    taffy::tree::AxisStaticEdge::Center => StaticAlign::Center,
                    taffy::tree::AxisStaticEdge::End => StaticAlign::End,
                },
            };
            let d = &mut self.t[b].d;
            d.static_x = conv(&c.static_position.x);
            d.static_y = conv(&c.static_position.y);
        }
        if perform {
            let basis = i.parent_size.width.unwrap_or(0.0);
            let (border, padding) = self.frame(id, basis);
            let d = &mut self.t[id].d;
            (d.border, d.padding) = (border, padding);
            (d.w, d.h) = (out.size.width, out.size.height);
            d.baseline = out.baselines.first;
            if matches!(self.t[id].kind, Kind::Flex | Kind::Grid) {
                let (w, h) = (out.size.width - border.w() - padding.w(), out.size.height - border.h() - padding.h());
                for k in 0..self.t[id].children.len() {
                    let c = self.t[id].children[k];
                    self.t[c].d.rel = self.relative_offset(c, w, Some(h));
                }
            }
            self.place_marker(id);
        }
        out
    }

    fn compute_taffy(&mut self, id: BoxId, i: LayoutInput) -> LayoutOutput {
        let n = taffy::NodeId::from(id.ix());
        match self.t[id].kind {
            Kind::Grid => taffy::compute_grid_layout(self, n, i),
            _ if i.known_dimensions.width.is_none() && i.available_space.width == AvailableSpace::MinContent => self.smallest_flex(id, i),
            _ => taffy::compute_flexbox_layout(self, n, i),
        }
    }

    /// The height of a flex or grid container with `height: stretch`, or a ratio. The latter is not
    /// less than its content needs.
    fn own_height(&mut self, id: BoxId, i: &mut LayoutInput) {
        let (Some(w), None) = (i.known_dimensions.width, i.known_dimensions.height) else { return };
        let (h, min, max) = self.heights(id, i.parent_size.width.unwrap_or(0.0), i.parent_size.height);
        let l = &self.t[id].style.layout;
        if h.is_some() && l.height == Size::Stretch && i.sizing_mode == SizingMode::InherentSize {
            i.known_dimensions.height = h;
        }
        let (None, Some(mut h)) = (h, self.height_from(id, w)) else { return };
        if l.min_height.is_auto() && l.overflow_y == Overflow::Visible {
            let content = LayoutInput { run_mode: RunMode::ComputeSize, sizing_mode: SizingMode::ContentSize, axis: RequestedAxis::Vertical, available_space: taffy::Size { height: AvailableSpace::MinContent, ..i.available_space }, ..*i };
            h = h.max(self.compute_taffy(id, content).size.height);
        }
        i.known_dimensions.height = Some(clamp(h, min, max));
    }

    /// Taffy would let lines get as long as `max-width` allows even for the smallest size.
    fn smallest_flex(&mut self, id: BoxId, i: LayoutInput) -> LayoutOutput {
        let n = taffy::NodeId::from(id.ix());
        let auto = taffy::style::LengthPercentageAuto::auto();
        self.style(n);
        let swap = |me: &mut Self, v| std::mem::replace(&mut me.t[id].taffy.get_mut().unwrap().max_size.width, v);
        let limit = swap(self, auto);
        let row = matches!(self.style(n).flex_direction, taffy::FlexDirection::Row | taffy::FlexDirection::RowReverse);
        // Columns that wrap are as narrow as their widest item, not as all columns together.
        let wrap = self.style(n).flex_wrap;
        if !row {
            self.t[id].taffy.get_mut().unwrap().flex_wrap = taffy::FlexWrap::NoWrap;
        }
        // Pictures that shrink with their container do not hold it open.
        let mut kids = Vec::new();
        if row {
            for k in 0..self.t[id].children.len() {
                let c = self.t[id].children[k];
                if matches!(self.t[c].kind, Kind::Replaced(_)) && shrinks_away(&self.t[c].style.layout) {
                    let old = self.style(taffy::NodeId::from(c.ix())).clone();
                    let s = self.t[c].taffy.get_mut().unwrap();
                    (s.flex_basis, s.min_size.width) = (taffy::style_helpers::zero(), taffy::style_helpers::zero());
                    kids.push((c, old));
                }
            }
        }
        let mut out = taffy::compute_flexbox_layout(self, n, i);
        for (c, old) in kids {
            self.t[c].taffy = Box::new(old).into();
        }
        swap(self, limit);
        self.t[id].taffy.get_mut().unwrap().flex_wrap = wrap;
        if let (SizingMode::InherentSize, Some(max)) = (i.sizing_mode, taffy::MaybeResolve::maybe_resolve(limit, None, |_, _| 0.0)) {
            out.size.width = out.size.width.min(max);
        }
        out
    }

    /// Flex and grid containers whose content does not count get a size from here.
    fn contain(&mut self, id: BoxId, i: &mut LayoutInput) {
        let (w, h) = convert::contained(&self.t[id]);
        let (cb_w, cb_h) = (i.parent_size.width, i.parent_size.height);
        if let (Some(_), None) = (w, i.known_dimensions.width) {
            let avail = definite(i.available_space.width).or(cb_w).unwrap_or(0.0);
            i.known_dimensions.width = Some(self.used_width(id, cb_w.unwrap_or(0.0), cb_h, avail, false));
        }
        if let (Some(h), None) = (h, i.known_dimensions.height)
            && let (None, min, max) = self.heights(id, cb_w.unwrap_or(0.0), cb_h)
        {
            let (border, padding) = self.frame(id, cb_w.unwrap_or(0.0));
            i.known_dimensions.height = Some(clamp(h + border.h() + padding.h(), min, max));
        }
    }

    /// taffy does not know `min-width: min-content` and the like, nor that tables in flex boxes are
    /// never narrower than their content, so these items get their size in pixels.
    fn content_limits(&mut self, id: BoxId, i: &LayoutInput) {
        for n in 0..self.t[id].children.len() {
            let c = self.t[id].children[n];
            let s = self.t[c].style.clone();
            let l = &s.layout;
            let limits = [&l.min_width, &l.max_width, &l.min_height, &l.max_height];
            let table = self.t[c].kind == Kind::Table && self.t[id].kind == Kind::Flex;
            if !table && !limits.iter().any(|v| v.is_intrinsic()) || self.t[c].abspos() || matches!(self.t[c].kind, Kind::Text(_)) {
                continue;
            }
            let (border, padding) = self.frame(id, 0.0);
            let room = i.known_dimensions.width.or(definite(i.available_space.width)).map(|w| w - border.w() - padding.w());
            let (min, max) = self.min_max(c, None);
            let width = |v: &Size| match v {
                Size::MinContent => Some(min),
                Size::MaxContent => Some(max),
                Size::FitContent(limit) => Some(clamp(limit.as_ref().map_or(room.unwrap_or(max), |l| l.resolve(room.unwrap_or(0.0))), min, max)),
                _ => None,
            };
            let (mut min_w, max_w) = (width(&l.min_width), width(&l.max_width));
            if table {
                let given = l.min_width.length().map_or(0.0, |v| v.resolve(room.unwrap_or(0.0)));
                min_w = Some(min_w.unwrap_or(given).max(min));
            }
            let height = limits[2..].iter().any(|v| v.is_intrinsic()).then(|| {
                let w = room.map_or(max, |r| self.used_width(c, r, None, r, self.fills_line(c)));
                self.compute(c, LayoutInput { sizing_mode: SizingMode::ContentSize, ..self.input(w, None, (w, None), false) }).size.height
            });
            let (border, padding) = self.frame(c, room.unwrap_or(0.0));
            let (pw, ph) = if l.box_sizing == BoxSizing::ContentBox { (border.w() + padding.w(), border.h() + padding.h()) } else { (0.0, 0.0) };
            self.style(taffy::NodeId::from(c.ix()));
            let style = self.t[c].taffy.get_mut().expect("just made");
            let set = |to: &mut taffy::style::LengthPercentageAuto, v: Option<f32>, frame: f32| {
                if let Some(v) = v {
                    *to = taffy::style::LengthPercentageAuto::length((v - frame).max(0.0));
                }
            };
            set(&mut style.min_size.width, min_w, pw);
            set(&mut style.max_size.width, max_w, pw);
            set(&mut style.min_size.height, height.filter(|_| l.min_height.is_intrinsic()), ph);
            set(&mut style.max_size.height, height.filter(|_| l.max_height.is_intrinsic()), ph);
        }
    }

    /// Everything that is not flex or grid.
    fn compute_block(&mut self, id: BoxId, i: LayoutInput, bfc: Option<(&mut Bfc, f32, f32)>) -> LayoutOutput {
        let perform = i.run_mode == RunMode::PerformLayout;
        let s = self.t[id].style.clone();
        let l = &s.layout;
        let (cb_w, cb_h) = (i.parent_size.width, i.parent_size.height);
        let (border, padding) = self.frame(id, cb_w.unwrap_or(0.0));
        let (pbw, pbh) = (border.w() + padding.w(), border.h() + padding.h());
        let inherent = i.sizing_mode == SizingMode::InherentSize;
        let kind = self.t[id].kind.clone();

        if let Kind::Replaced(_) = kind {
            // Flex boxes ask for the size of the content along their main axis.
            let main = (!inherent && self.t[self.t[id].parent].kind == Kind::Flex).then_some(i.axis);
            // Grids do not know yet what widths in percent refer to.
            let open = (cb_w.is_none() || self.t[self.t[id].parent].kind == Kind::Grid) && main != Some(RequestedAxis::Horizontal);
            if shrinks_away(l) && open && !perform && i.known_dimensions.width.is_none() && i.available_space.width == AvailableSpace::MinContent {
                return LayoutOutput::from_outer_size(taffy::Size { width: pbw, height: i.known_dimensions.height.unwrap_or(0.0) });
            }
            let (mut w, mut h) = self.replaced_size(id, cb_w, cb_h, definite(i.available_space.width), main);
            let r = convert::ratio(&self.t[id]);
            match (i.known_dimensions.width, i.known_dimensions.height) {
                (Some(kw), Some(kh)) => (w, h) = (kw, kh),
                (Some(kw), None) => {
                    if kw != w && (main == Some(RequestedAxis::Vertical) || !matches!(l.height, Size::Length(_))) {
                        h = r.map_or(h, |r| (kw - pbw) / r + pbh);
                    }
                    w = kw;
                }
                (None, Some(kh)) => {
                    if kh != h && (main == Some(RequestedAxis::Horizontal) || !matches!(l.width, Size::Length(_))) {
                        w = r.map_or(w, |r| (kh - pbh) * r + pbw);
                    }
                    h = kh;
                }
                _ => {}
            }
            return LayoutOutput::from_outer_size(taffy::Size { width: w, height: h });
        }

        // Flex boxes ask for the size of the content along their main axis. Other things still count.
        let item = !inherent && !perform && self.t[self.t[id].parent].kind == Kind::Flex;
        let asked_h = item && i.axis == RequestedAxis::Vertical;

        // Width.
        let from_height = i.known_dimensions.height.filter(|_| inherent && l.width.is_auto()).and_then(|h| self.width_from(id, h));
        let w = match i.known_dimensions.width {
            Some(w) => w,
            None if let Some(w) = from_height => self.within_limits(id, w, cb_w.unwrap_or(0.0)),
            None => match i.available_space.width {
                AvailableSpace::Definite(a) if inherent || asked_h => self.used_width(id, cb_w.unwrap_or(a), cb_h, a, false),
                a => {
                    let h = i.known_dimensions.height.or(if inherent { self.heights(id, cb_w.unwrap_or(0.0), cb_h).0 } else { None });
                    let inner = if h.is_some() { h.map(|h| (h - pbh).max(0.0)) } else { self.inner_height(id, cb_h) };
                    let (min, max) = self.min_max(id, inner);
                    let auto = match a {
                        AvailableSpace::MinContent => min,
                        AvailableSpace::MaxContent => max,
                        AvailableSpace::Definite(a) => clamp(a, min, max),
                    };
                    let limits = if item { self.limits_from_height(id, cb_h) } else { (0.0, f32::INFINITY) };
                    let auto = clamp(auto, limits.0, limits.1);
                    if inherent {
                        // Lengths apply, percentages only with something to refer to.
                        let len = |v: &Size| v.length().and_then(|v| v.maybe_resolve(cb_w)).map(|v| if l.box_sizing == BoxSizing::ContentBox { v + pbw } else { v });
                        clamp(len(&l.width).unwrap_or(auto), len(&l.min_width).unwrap_or(0.0), len(&l.max_width).unwrap_or(f32::INFINITY)).max(pbw)
                    } else {
                        auto
                    }
                }
            },
        };
        if !perform && i.axis == RequestedAxis::Horizontal {
            return LayoutOutput::from_outer_size(taffy::Size { width: w, height: i.known_dimensions.height.unwrap_or(0.0) });
        }

        // Height, as far as it is known before laying out the content.
        let (style_h, mut min_h, mut max_h) = if inherent { self.heights(id, cb_w.unwrap_or(0.0), cb_h) } else { (None, 0.0, f32::INFINITY) };
        let ratio_h = if style_h.is_none() && (inherent || asked_h) { self.height_from(id, w) } else { None };
        let fixed = i.known_dimensions.height.or(style_h.or(ratio_h).map(|h| clamp(h, min_h, max_h).max(pbh)));
        let content_h = match i.known_dimensions.height {
            Some(h) if i.known_dimensions_are_definite.height || convert::ratio(&self.t[id]).is_some() => Some(h),
            Some(_) => None,
            None => fixed,
        }
        .map(|h| (h - pbh).max(0.0))
        // Percentages look through anonymous boxes.
        .or(if self.t[id].part == Part::Anon && !self.t[id].item { cb_h } else { None });

        let inner_w = (w - pbw).max(0.0);
        let mut own = Bfc::default();
        let root = bfc.is_none();
        let (top, left) = (border.top + padding.top, border.left + padding.left);
        let (bfc, bx, by) = match bfc {
            Some((b, x, y)) => (b, x + left, y + top),
            None => (&mut own, 0.0, 0.0),
        };
        self.content_offset = (left, top);
        let mut f = match &kind {
            Kind::Table => {
                let known = i.known_dimensions.height.or(style_h).map(|h| h.max(min_h)).or((min_h > 0.0).then_some(min_h));
                return self.table_layout(id, w, known, perform);
            }
            Kind::Control(c) => self.control_layout(id, &c.clone(), inner_w, content_h, perform),
            _ if let Some(cols) = columns_of(&self.t[id], inner_w) => self.multicol(id, cols, inner_w, content_h, (left, top)),
            _ => {
                let bottom = !self.t[id].bfc_root() && border.bottom + padding.bottom == 0.0 && fixed.is_none() && l.min_height.length().is_none_or(|m| m.is_zero());
                self.flow(id, inner_w, content_h, perform, bfc, bx, by, bottom)
            }
        };
        if root && !own.is_empty() {
            f.h = f.h.max(own.bottom());
        }
        // An empty list item is still one line high.
        if self.t[id].marker.is_some() && f.first.is_none() && f.h == 0.0 {
            f.h = self.line_height(&s);
            f.first = Some(self.strut_baseline(&s));
        }
        if let (_, Some(h)) = convert::contained(&self.t[id]) {
            f.h = h;
        }
        let auto_h = f.h + pbh;
        if inherent && l.max_height.is_intrinsic() {
            max_h = ratio_h.unwrap_or(auto_h);
        }
        if inherent && l.min_height.is_intrinsic() {
            min_h = ratio_h.unwrap_or(auto_h);
        }
        let mut h = match (i.known_dimensions.height, ratio_h) {
            (Some(h), _) => h,
            // The automatic minimum keeps content from overflowing a ratio-sized box.
            (None, Some(r)) => clamp(r, if l.overflow_y == Overflow::Visible && l.min_height.is_auto() { auto_h } else { 0.0 }, f32::INFINITY).min(max_h).max(min_h),
            (None, None) => clamp(style_h.unwrap_or(auto_h), min_h, max_h),
        }
        .max(pbh);
        if !h.is_finite() {
            h = auto_h;
        }
        let mut dy = 0.0;
        if self.t[id].center {
            dy = (h - auto_h) / 2.0;
            if kind == Kind::Block {
                dy = dy.max(0.0);
            }
        } else if l.display != Display::TableCell && matches!(s.flex.align_content.to, AlignContent::Center | AlignContent::End) && kind == Kind::Block {
            let free = (h - auto_h).max(0.0);
            dy = if s.flex.align_content.to == AlignContent::Center { free / 2.0 } else { free };
        }
        if perform {
            self.shift_content(id, dy);
        }
        let mut out = LayoutOutput::from_sizes_and_baselines(
            taffy::Size { width: w, height: h },
            ScrollableOverflow::ZERO,
            Baselines { first: f.first.map(|b| b + top + dy), last: f.last.map(|b| b + top + dy) },
        );
        out.bottom_margin = if h == auto_h { f.trailing } else { Margins::ZERO };
        out
    }

    /// Keep the content of a box `dy` below where flow layout put it.
    pub(crate) fn shift_content(&mut self, id: BoxId, dy: f32) {
        let dy = dy - std::mem::replace(&mut self.t[id].d.shift, dy);
        if dy == 0.0 {
            return;
        }
        self.t[id].d.settled = false;
        let kids = if self.t[id].ifc { self.t[id].inline_boxes.clone() } else { self.t[id].children.clone() };
        for c in kids {
            let d = &mut self.t[c].d;
            d.y += dy;
            d.static_y.start += dy;
            d.static_y.end += dy;
        }
    }

    // -----------------------------------------------------------------------------------------
    // Block flow

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn flow(&mut self, id: BoxId, w: f32, h: Option<f32>, perform: bool, bfc: &mut Bfc, bx: f32, by: f32, collapse_bottom: bool) -> Flow {
        if perform {
            self.t[id].d.shift = 0.0;
        }
        if self.t[id].ifc {
            let r = self.inline_layout(id, w, h, perform, bfc, bx, by);
            let (h, trailing) = if collapse_bottom { (r.h, r.trailing) } else { ((r.h + r.trailing.resolve()).max(0.0), Margins::ZERO) };
            return Flow { h, first: r.first_base, last: r.last_base, trailing };
        }
        let b = &self.t[id];
        let (border, padding) = self.frame(id, w);
        let mut at_top = !b.bfc_root() && border.top + padding.top == 0.0;
        let align = b.style.text.align;
        let rtl = b.style.text.direction == Direction::Rtl;
        let kids = std::mem::take(&mut self.t[id].children);
        let off = self.content_offset;
        let mut y = 0.0f32;
        let mut pending = Margins::ZERO;
        let (mut first, mut last) = (None, None);
        let legend = self.t[id].legend;
        if let Some(l) = legend {
            // Sits on the top border and pushes the content down if it is taller.
            let s = self.t[l].style.clone();
            let m = self.margins(&s, w);
            let lw = self.used_width(l, w, h, w - m.w(), false);
            let out = self.sized(l, lw, None, (w, h), perform);
            let free = (w - lw - m.w()).max(0.0);
            let x = m.left + if s.layout.margin.left.is_auto() && s.layout.margin.right.is_auto() { free / 2.0 } else if rtl { free } else { 0.0 };
            y = (out.size.height - border.top).max(0.0);
            if perform {
                let d = &mut self.t[l].d;
                (d.x, d.y, d.margin) = (off.0 + x, off.1 - padding.top - border.top + ((border.top - out.size.height) / 2.0).max(0.0), m);
            }
            at_top = false;
        }
        for &c in &kids {
            if Some(c) == legend {
                continue;
            }
            let here = if at_top { y } else { y + pending.resolve() };
            if self.t[c].abspos() {
                if perform {
                    let (mut x0, mut x1) = (0.0, w);
                    if self.t[c].style.layout.was_inline {
                        let (left, right) = bfc.band(by + here, 0.0, bx, bx + w);
                        x0 = crate::inline::empty_line(&self.t[id].style, left - bx, right - bx);
                        x1 = x0;
                    }
                    let d = &mut self.t[c].d;
                    d.static_x = StaticAxis { start: off.0 + x0, end: off.0 + x1, align: if rtl { StaticAlign::End } else { StaticAlign::Start } };
                    d.static_y = StaticAxis { start: off.1 + here, end: off.1 + here, align: StaticAlign::Start };
                }
                continue;
            }
            if self.t[c].floats() {
                self.place_float(c, w, h, perform, bfc, bx, by, here);
                continue;
            }
            let style = self.t[c].style.clone();
            let m = self.margins(&style, w);
            let (lead, through) = self.leading(c, w);
            let around = if self.t[c].parent == id { (Margins::ZERO, Margins::ZERO) } else { self.wrapper_margins(id, c, w) };
            let joined = pending.collapse_with_set(lead).collapse_with_set(around.0);
            let mut cy = if at_top { y } else { y + joined.resolve() };
            let mut cleared = false;
            if style.layout.clear != Clear::None {
                let f = bfc.clear(style.layout.clear) - by;
                if f > cy {
                    cy = f;
                    cleared = true;
                }
            }

            // Room beside floats for boxes that may not overlap them.
            let (mut left, mut room) = (0.0, w);
            let root = self.t[c].bfc_root();
            let mut cw;
            loop {
                if root && !bfc.is_empty() {
                    let (a, b) = bfc.band(by + cy, 1.0, bx, bx + w);
                    (left, room) = (a - bx, b - a);
                }
                cw = self.used_width(c, w, h, room - m.w(), self.fills_line(c));
                if root && cw + m.w() > room + 0.01 && room < w
                    && let Some(ny) = bfc.next_bottom(by + cy)
                {
                    cy = ny - by;
                    continue;
                }
                break;
            }
            let l = &style.layout;
            let free = room - cw - m.w();
            let mut x = left + m.left;
            let center = align == TextAlign::WebkitCenter && !l.margin.left.is_auto() && !l.margin.right.is_auto();
            if free > 0.0 {
                match (l.margin.left.is_auto(), l.margin.right.is_auto()) {
                    (true, true) => x += free / 2.0,
                    (true, false) => x += free,
                    (false, true) => {}
                    _ if center => x += free / 2.0,
                    _ if rtl || align == TextAlign::WebkitRight => x += free,
                    _ => {}
                }
            } else if rtl {
                x += free;
            }

            let input = self.input(cw, None, (w, h), perform);
            let out = if !root && (!bfc.is_empty() || self.t[c].has_floats) {
                let o = self.compute_uncached(c, input, Some((bfc, bx + x, by + cy)));
                // Positions below depend on the surrounding floats.
                self.t[c].d.cache.drop_full();
                o
            } else {
                self.compute(c, input)
            };
            if perform {
                let rel = self.relative_offset(c, w, h);
                let d = &mut self.t[c].d;
                (d.x, d.y) = (off.0 + x, off.1 + cy);
                (d.rel, d.margin) = (rel, Edges { left: x - left, right: free - (x - left - m.left) + m.right, ..m });
            }
            if through && out.size.height == 0.0 && !cleared {
                // Its margins join those of the neighbours.
                pending = joined;
                continue;
            }
            if first.is_none() {
                first = out.baselines.first.map(|b| b + cy);
            }
            if let Some(b) = out.baselines.last {
                last = Some(b + cy);
            }
            y = cy + out.size.height;
            at_top = false;
            pending = out.bottom_margin.collapse_with_margin(m.bottom).collapse_with_set(around.1);
        }
        self.t[id].children = kids;
        let mut trailing = Margins::ZERO;
        let mut total = y;
        if at_top {
            // Nothing but collapsed-through children: the parent takes the margins.
        } else if collapse_bottom {
            trailing = pending;
        } else {
            total = y + pending.resolve();
        }
        Flow { h: total.max(0.0), first, last, trailing }
    }

    /// Margins that adjoin the top edge of a block, and whether they collapse right through it.
    pub(crate) fn leading(&self, id: BoxId, w: f32) -> (Margins, bool) {
        let b = &self.t[id];
        let m = self.margins(&b.style, w);
        let mut set = Margins::from_margin(m.top);
        if b.kind != Kind::Block || b.bfc_root() {
            return (set, false);
        }
        let (border, padding) = self.frame(id, w);
        if border.top + padding.top > 0.0 {
            return (set, false);
        }
        if b.ifc {
            if !self.leading_inline(&b.children, w, &mut set) {
                return (set, false);
            }
        } else {
            for &c in &b.children {
                if !self.t[c].in_flow() {
                    continue;
                }
                let (s, through) = self.leading(c, w);
                set = set.collapse_with_set(s);
                if !through {
                    return (set, false);
                }
            }
        }
        let l = &b.style.layout;
        let zero = |s: &Size| match s {
            Size::Length(l) => l.is_zero(),
            _ => true,
        };
        if border.bottom + padding.bottom > 0.0 || !zero(&l.height) || !zero(&l.min_height) || b.marker.is_some() || l.aspect_ratio.ratio.is_some() {
            return (set, false);
        }
        (set.collapse_with_margin(m.bottom), true)
    }

    /// Adds the margins of blocks inside inline content to `set`, up to the first line box or
    /// block that is more than margins. False if there is one.
    fn leading_inline(&self, kids: &[BoxId], w: f32, set: &mut Margins) -> bool {
        kids.iter().all(|&k| {
            let b = &self.t[k];
            match &b.kind {
                _ if !b.in_flow() => true,
                Kind::Text(t) => is_collapsible_ws(t, &b.style),
                Kind::Inline => {
                    let e = self.margins(&b.style, 0.0).w() + convert::border_edges(&b.style).w() + convert::padding_edges(&b.style, 0.0).w();
                    e == 0.0 && self.leading_inline(&b.children, w, set)
                }
                _ if b.inline_level => false,
                _ => {
                    let (s, through) = self.leading(k, w);
                    *set = set.collapse_with_set(s);
                    through
                }
            }
        })
    }

    /// Margin-box width a float will take.
    pub(crate) fn float_width(&mut self, id: BoxId, w: f32, h: Option<f32>) -> f32 {
        let s = self.t[id].style.clone();
        let m = self.margins(&s, w).w();
        self.used_width(id, w, h, w - m, false) + m
    }

    /// Place a float at or below `y` in its container, whose content box is at `(bx, by)` in the BFC.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn place_float(&mut self, id: BoxId, w: f32, h: Option<f32>, perform: bool, bfc: &mut Bfc, bx: f32, by: f32, y: f32) {
        let s = self.t[id].style.clone();
        let m = self.margins(&s, w);
        let fw = self.used_width(id, w, h, w - m.w(), false);
        let out = self.sized(id, fw, None, (w, h), perform);
        let (ow, oh) = (fw + m.w(), out.size.height + m.h());
        let left = s.layout.float == Float::Left;
        // Not above earlier floats.
        let mut y = bfc.floats.iter().map(|f| f.y0).fold(by + y, f32::max).max(bfc.clear(s.layout.clear));
        let x = loop {
            let (a, b) = bfc.band(y, oh, bx, bx + w);
            if ow <= b - a + 0.01 || a <= bx && b >= bx + w {
                break if left { a } else { b - ow };
            }
            match bfc.next_bottom(y) {
                Some(n) => y = n,
                None => break if left { bx } else { bx + w - ow },
            }
        };
        bfc.floats.push(FloatBox { left, x0: x, y0: y, x1: x + ow, y1: y + oh });
        if perform {
            let rel = self.relative_offset(id, w, h);
            let off = self.content_offset;
            let d = &mut self.t[id].d;
            d.margin = m;
            d.rel = rel;
            d.x = off.0 + (x - bx) + m.left;
            d.y = off.1 + (y - by) + m.top;
        }
    }

    /// Put an outside list marker next to the first line.
    fn place_marker(&mut self, id: BoxId) {
        let Some(m) = self.t[id].marker else { return };
        let style = self.t[m].style.clone();
        let rtl = style.text.direction == Direction::Rtl;
        let (_, w) = self.min_max(m, None);
        let out = self.sized(m, w, None, (w, None), true);
        let base = self.t[id].d.baseline.unwrap_or_else(|| self.t[id].d.border.top + self.t[id].d.padding.top + out.baselines.first.unwrap_or(0.0));
        // `content: ""` leaves an empty marker.
        let gap = match self.t[m].children.first().map(|&c| &self.t[c].kind) {
            // As Chrome: the bullet keeps a fixed distance to the text.
            Some(Kind::Bullet(_)) => {
                let a = self.font(&style).metrics.ascent.round();
                ((a * 2.0 / 3.0).floor() + 7.0 - w).max(4.0)
            }
            Some(Kind::Replaced(_)) => 7.0,
            _ => 0.0,
        };
        let li = &self.t[id].d;
        let x = if rtl { li.w - li.border.right - li.padding.right + gap } else { li.border.left + li.padding.left - w - gap };
        let d = &mut self.t[m].d;
        d.x = x;
        d.y = base - out.baselines.first.unwrap_or(out.size.height);
    }

    // -----------------------------------------------------------------------------------------
    // Positioned boxes

    /// Position of a box's border box in the coordinates of the initial containing block,
    /// ignoring transforms and scrolling.
    pub(crate) fn origin(&self, mut id: BoxId) -> (f32, f32) {
        let (mut x, mut y) = (0.0, 0.0);
        while id != BoxId::ROOT {
            let b = &self.t[id];
            x += b.d.x + b.d.rel.0;
            y += b.d.y + b.d.rel.1;
            id = b.container;
        }
        (x, y)
    }

    fn layout_abspos(&mut self) {
        for id in std::mem::take(&mut self.t.abspos) {
            self.abspos(id);
            self.t.abspos.push(id);
        }
    }

    /// From the start of the first to the end of the last line of an inline box, relative to its
    /// bounds. That is the containing block it forms.
    fn inline_ends(&self, id: BoxId) -> Option<nw_gfx::Rect> {
        let c = &self.t[self.t[id].container];
        let bx = c.inline_boxes.iter().position(|b| *b == id)? as u32;
        let rects: Vec<nw_gfx::Rect> = c.d.lines.as_ref()?.box_rects(bx).collect();
        let bounds = rects.iter().copied().reduce(|a, b| a.union(&b))?;
        let (a, b) = (rects.first()?, rects.last()?);
        let (l, r) = if self.t[id].style.text.direction == Direction::Rtl { (b.x, a.right()) } else { (a.x, b.right()) };
        Some(nw_gfx::Rect { x: l - bounds.x, y: a.y - bounds.y, w: r - l, h: b.bottom() - a.y })
    }

    fn abspos(&mut self, id: BoxId) {
        let b = &self.t[id];
        let (cont, style) = (b.container, b.style.clone());
        let backdrop = b.part == Part::Backdrop;
        let mut sp = b.parent;
        while self.t[sp].kind == Kind::Inline && sp != BoxId::ROOT {
            sp = self.t[sp].parent;
        }
        let l = &style.layout;
        // Containing block, relative to the container's border box.
        let (mut ox, mut oy, mut cw, mut ch) = if cont == BoxId::ROOT {
            (0.0, 0.0, self.viewport.0, self.viewport.1)
        } else {
            let d = &self.t[cont].d;
            let r = self.inline_ends(cont).unwrap_or(nw_gfx::Rect { x: 0.0, y: 0.0, w: d.w, h: d.h });
            (r.x + d.border.left, r.y + d.border.top, (r.w - d.border.w()).max(0.0), (r.h - d.border.h()).max(0.0))
        };
        if let Some(grid) = &self.t[cont].d.grid {
            // The area that the grid lines of the box select, up to the padding edge where they are `auto`.
            let s = self.style(taffy::NodeId::from(id.ix()));
            let padding_box = taffy::Rect { left: ox, right: ox + cw, top: oy, bottom: oy + ch };
            let r = grid.resolve_absolute_grid_area(s.grid_row.clone(), s.grid_column.clone(), self.style(taffy::NodeId::from(cont.ix())).direction, padding_box);
            (ox, oy, cw, ch) = (r.left, r.top, r.right - r.left, r.bottom - r.top);
        }
        let (a, c) = (self.origin(sp), self.origin(cont));
        let (sx, sy) = (a.0 - c.0, a.1 - c.1);
        let d = &self.t[id].d;
        let (st_x, st_y) = (d.static_x, d.static_y);
        let rtl = self.t[sp].style.text.direction == Direction::Rtl;
        let own_rtl = style.text.direction == Direction::Rtl;
        let (align_x, align_y) = (self_align(style.flex.justify_self, rtl, own_rtl), self_align(style.flex.align_self, false, false));

        let (border, padding) = self.frame(id, cw);
        let m = self.margins(&style, cw);
        let ins = &l.inset;
        let (mut left, mut right) = (ins.left.resolve(cw), ins.right.resolve(cw));
        let (mut top, mut bottom) = (ins.top.resolve(ch), ins.bottom.resolve(ch));
        if backdrop {
            (left, right, top, bottom) = (Some(0.0), Some(0.0), Some(0.0), Some(0.0));
        }

        let avail = match (left, right) {
            (Some(l), Some(r)) => cw - l - r,
            (Some(l), None) => cw - l,
            (None, Some(r)) => cw - r,
            (None, None) => match st_x.align {
                StaticAlign::Start => cw - (sx + st_x.start - ox),
                StaticAlign::End => sx + st_x.end - ox,
                StaticAlign::Center => cw,
            },
        } - m.w();
        let own_size = matches!(self.t[id].kind, Kind::Table | Kind::Replaced(_) | Kind::Control(Control::Progress | Control::Meter));
        let stretch = left.is_some() && right.is_some() && align_x.is_none() && !own_size;
        let mut w = self.used_width(id, cw, Some(ch), avail.max(0.0), stretch);

        let vpb = border.h() + padding.h();
        let mut known = None;
        // The height only follows from the ratio if the width does not follow from it.
        let from_height = l.aspect_ratio.ratio.is_some() && l.width.is_auto() && !stretch;
        if let (Some(top), Some(bottom)) = (top, bottom)
            && l.height.is_auto()
            && align_y.is_none()
            && !own_size
            && (l.aspect_ratio.ratio.is_none() || from_height)
        {
            let (_, min, max) = self.heights(id, cw, Some(ch));
            let h = clamp(ch - top - bottom - m.h(), min, max).max(vpb);
            known = Some(h);
            if from_height && let Some(from) = self.width_from(id, h) {
                w = self.within_limits(id, from, cw);
            }
        }
        let out = self.sized(id, w, known, (cw, Some(ch)), true);
        let h = out.size.height;

        let solve = |start: Option<f32>, end: Option<f32>, cb: f32, size: f32, m0: &LengthPercentageAuto, m1: &LengthPercentageAuto, a: f32, b: f32, st: StaticAxis, so: f32, rtl: bool, align: Option<(StaticAlign, Safety)>| -> f32 {
            match (start, end) {
                (Some(s), Some(e)) => {
                    let free = cb - s - e - size - a - b;
                    match (m0.is_auto(), m1.is_auto()) {
                        (true, true) if free > 0.0 => s + free / 2.0,
                        (true, false) => s + free,
                        (false, false) if let Some((to, safety)) = align => a + aligned((s, cb - e), cb, size + a + b, to, safety, rtl),
                        _ if rtl => s + a + free,
                        _ => s + a,
                    }
                }
                (Some(s), None) => s + a,
                (None, Some(e)) => cb - e - b - size,
                (None, None) => match st.align {
                    StaticAlign::Start => so + st.start + a,
                    StaticAlign::Center => so + (st.start + st.end - size - a - b) / 2.0 + a,
                    StaticAlign::End => so + st.end - size - b,
                },
            }
        };
        let x = solve(left, right, cw, w, &l.margin.left, &l.margin.right, m.left, m.right, st_x, sx - ox, rtl, align_x);
        let y = solve(top, bottom, ch, h, &l.margin.top, &l.margin.bottom, m.top, m.bottom, st_y, sy - oy, false, align_y);
        let d = &mut self.t[id].d;
        (d.x, d.y, d.rel, d.margin) = (ox + x, oy + y, (0.0, 0.0), m);
    }

    // -----------------------------------------------------------------------------------------
    // Entry point

    pub(crate) fn run(&mut self) {
        let (vw, vh) = self.viewport;
        let root = BoxId::ROOT;
        self.t[root].d.cache = Default::default();
        self.t[root].d.lines = None;
        self.sized(root, vw, Some(vh), (vw, Some(vh)), true);
        self.layout_abspos();
        self.overflow();
    }

    /// Scrollable overflow of every box, innermost first.
    #[inline(never)]
    fn overflow(&mut self) {
        // Containers come before what they contain. What is inside unchanged boxes is left out.
        let mut order = vec![BoxId::ROOT];
        let mut i = 0;
        while i < order.len() {
            let b = &mut self.t[order[i]];
            b.d.settled &= !b.holds_abs;
            if !b.d.settled {
                order.extend(b.children.iter().chain(&b.marker));
            }
            i += 1;
        }
        for &id in &order {
            let b = &self.t[id];
            if b.d.settled {
                continue;
            }
            let mut r = Rect { x: 0.0, y: 0.0, w: b.d.w, h: b.d.h };
            let mut scroll = (0f32, 0f32);
            if let Some(l) = &b.d.lines {
                let (x, y) = (b.d.border.left + b.d.padding.left, b.d.border.top + b.d.padding.top + b.d.shift);
                let after = if b.scrolls() { b.d.padding } else { Edges::default() };
                let end = if self.t.scrolls_left(id) { b.d.w - x - l.x0 + after.left } else { x + l.w + after.right };
                scroll = (end, y + l.h + after.bottom);
                r = r.union(&Rect { x: x + l.x0, y, w: l.w - l.x0, h: l.h });
            }
            let d = &mut self.t[id].d;
            d.escapes = false;
            d.overflow = r;
            // From the border box for now.
            (d.scroll_w, d.scroll_h) = scroll;
        }
        for &id in order.iter().rev() {
            let b = &self.t[id];
            if id == BoxId::ROOT || b.is_text() || b.kind == Kind::Inline {
                continue;
            }
            let (clip_x, clip_y) = b.clips();
            let mut r = b.d.overflow;
            if clip_x {
                (r.x, r.w) = (0.0, b.d.w);
            }
            if clip_y {
                (r.y, r.h) = (0.0, b.d.h);
            }
            if b.is(Is::TRANSFORMED) {
                r = crate::geometry::transform_of(b, (0.0, 0.0)).flatten(b.d.w / 2.0, b.d.h / 2.0).map_rect(&r);
            }
            let r = r.translate(b.d.x + b.d.rel.0, b.d.y + b.d.rel.1);
            let c = b.container;
            // Sticky parts of a table can go anywhere in it.
            let part = b.is(Is::STICKY) && matches!(self.t[c].kind, Kind::Row | Kind::RowGroup);
            if b.abspos() || part {
                let mut p = b.parent;
                while p != BoxId::ROOT && if part { self.t[p].kind != Kind::Table } else { p != c } {
                    self.t[p].d.escapes = true;
                    p = self.t[p].parent;
                }
            }
            let b = &self.t[id];
            if b.d.x <= -1e5 {
                continue;
            }
            let left = self.t.scrolls_left(c);
            let (cw, border) = (self.t[c].d.w, self.t[c].d.border);
            // How far a box goes from the edge at which scrolling starts.
            let reach = |r: &Rect| if left { cw - r.x } else { r.right() };
            let (mut w, mut h) = (reach(&r), r.bottom());
            // What lies wholly beyond the edges where scrolling starts is out of reach.
            let (from_x, starts) = if left { (border.right, cw - r.right()) } else { (border.left, r.x) };
            if self.t[c].scrolls() && (h <= border.top && r.y < border.top || w <= from_x && starts < from_x) {
                (w, h) = (0.0, 0.0);
            }
            if self.t[c].scrolls() && !b.abspos() && b.part != Part::Marker {
                // The margin and padding after the content can be scrolled into view.
                let p = self.t[c].d.padding;
                let m = self.margins(&b.style, cw - border.w() - p.w());
                let own = Rect { x: b.d.x, y: b.d.y, w: b.d.w, h: b.d.h };
                w = w.max(reach(&own) + if left { m.left + p.left } else { m.right + p.right });
                h = h.max(own.bottom() + m.bottom + p.bottom);
            }
            let fixed = b.fixed();
            let p = &mut self.t[c];
            if !(fixed && c == BoxId::ROOT) {
                p.d.scroll_w = p.d.scroll_w.max(w);
                p.d.scroll_h = p.d.scroll_h.max(h);
            }
            p.d.overflow = p.d.overflow.union(&r);
        }
        for &id in &order {
            if self.t[id].d.settled {
                continue;
            }
            let left = self.t.scrolls_left(id);
            // Nobody tells when the others change.
            let whole = !self.t[id].is_text() && !matches!(self.t[id].kind, Kind::Inline | Kind::Col | Kind::ColGroup);
            let d = &mut self.t[id].d;
            d.settled = whole;
            d.scroll_w = (d.scroll_w - if left { d.border.right } else { d.border.left }).max(d.w - d.border.w());
            d.scroll_h = (d.scroll_h - d.border.top).max(d.h - d.border.h());
        }
    }
}

/// Where a positioned box goes between its insets, unless it fills the space there.
fn self_align(a: Aligned<AlignItems>, rtl: bool, own_rtl: bool) -> Option<(StaticAlign, Safety)> {
    use AlignItems as A;
    let edge = |start: bool, rtl: bool| if start != rtl { StaticAlign::Start } else { StaticAlign::End };
    let to = match a.to {
        A::Auto | A::Normal | A::Stretch => return None,
        A::Center => StaticAlign::Center,
        A::Left => StaticAlign::Start,
        A::Right => StaticAlign::End,
        A::SelfStart => edge(true, own_rtl),
        A::SelfEnd => edge(false, own_rtl),
        A::Start | A::FlexStart | A::Baseline => edge(true, rtl),
        A::End | A::FlexEnd | A::LastBaseline => edge(false, rtl),
    };
    Some((to, a.safety))
}

/// Start of a box of `size` aligned in `space`, a part of a containing block that is `cb` long.
fn aligned(space: (f32, f32), cb: f32, size: f32, to: StaticAlign, safety: Safety, rtl: bool) -> f32 {
    let place = |(a, b): (f32, f32), to| match to {
        StaticAlign::Start => a,
        StaticAlign::Center => (a + b - size) / 2.0,
        StaticAlign::End => b - size,
    };
    let start = if rtl { StaticAlign::End } else { StaticAlign::Start };
    if safety == Safety::Unsafe || size <= space.1 - space.0 {
        return place(space, to);
    }
    // One that is too large rather sticks out of the space than out of the containing block.
    let limit = (space.0.min(0.0), space.1.max(cb));
    if safety == Safety::Safe {
        place(space, start)
    } else if size <= limit.1 - limit.0 {
        place(space, to).min(limit.1 - size).max(limit.0)
    } else {
        place(limit, start)
    }
}

/// CSS 2.1 constraint table for replaced boxes with both dimensions `auto`.
fn constrain(w: f32, h: f32, ratio: Option<f32>, (min_w, max_w): (f32, f32), (min_h, max_h): (f32, f32)) -> (f32, f32) {
    if ratio.is_none() || w <= 0.0 || h <= 0.0 {
        return (clamp(w, min_w, max_w), clamp(h, min_h, max_h));
    }
    let (ow, oh) = (w > max_w, h > max_h);
    let (uw, uh) = (w < min_w, h < min_h);
    match () {
        _ if ow && oh => {
            if max_w / w <= max_h / h { (max_w, min_h.max(max_w * h / w)) } else { (min_w.max(max_h * w / h), max_h) }
        }
        _ if uw && uh => {
            if min_w / w <= min_h / h { (max_w.min(min_h * w / h), min_h) } else { (min_w, max_h.min(min_w * h / w)) }
        }
        _ if uw && oh => (min_w, max_h),
        _ if ow && uh => (max_w, min_h),
        _ if ow => (max_w, (max_w * h / w).max(min_h)),
        _ if uw => (min_w, (min_w * h / w).min(max_h)),
        _ if oh => ((max_h * w / h).max(min_w), max_h),
        _ if uh => ((min_h * w / h).min(max_w), min_h),
        _ => (w, h),
    }
}

// ---------------------------------------------------------------------------------------------
// taffy

type TStyle = taffy::Style<Rc<str>>;

impl Layouter<'_> {
    fn style(&self, n: taffy::NodeId) -> &TStyle {
        let b = &self.t[BoxId(u64::from(n) as u32)];
        b.taffy.get_or_init(|| {
            let mut s = convert::taffy_style(b, &self.t[b.parent], &self.t.calcs);
            // The height that follows from the width of a picture must not count as its minimum
            // contribution to a row if `min-height` says otherwise. We derive it ourselves when asked for the size.
            let l = &b.style.layout;
            let picture = matches!(b.kind, Kind::Replaced(_));
            // Taffy would apply the ratio before it knows the size that flexing gives, and use limits
            // of one side for a given size of the other.
            if matches!(b.kind, Kind::Flex | Kind::Grid) || self.t[b.parent].kind == Kind::Flex {
                s.aspect_ratio = None;
            }
            let grid = picture && self.t[b.parent].kind == Kind::Grid;
            if !picture && self.t[b.parent].kind == Kind::Grid && convert::ratio(b).is_some() {
                // `stretch` wins over the ratio, which gives the size of the other side.
                use taffy::AlignItems as A;
                let p = self.style(taffy::NodeId::from(b.parent.ix()));
                let (x, y) = (s.justify_self.unwrap_or(p.justify_items), s.align_self.unwrap_or(p.align_items));
                if x == A::STRETCH || y == A::STRETCH {
                    s.justify_self = Some(if x == A::NORMAL { A::START } else { x });
                    s.align_self = Some(if y == A::NORMAL { A::START } else { y });
                    s.aspect_ratio = None;
                }
            }
            if grid && !l.min_height.is_auto() && !l.width.is_auto() && !matches!(l.height, Size::Length(LengthPercentage::Px(_))) {
                s.aspect_ratio = None;
            }
            // Its own width does not hold columns open either. We know it when asked for the size.
            if grid && !l.width.is_auto() && l.max_width.length().is_some_and(|v| v.has_percent()) {
                s.size.width = taffy::style_helpers::auto();
            }
            s
        })
    }
}

pub(crate) struct Kids<'a>(std::slice::Iter<'a, BoxId>);
impl Iterator for Kids<'_> {
    type Item = taffy::NodeId;
    fn next(&mut self) -> Option<taffy::NodeId> {
        self.0.next().map(|b| taffy::NodeId::from(b.ix()))
    }
}

fn bid(n: taffy::NodeId) -> BoxId {
    BoxId(u64::from(n) as u32)
}

impl taffy::TraversePartialTree for Layouter<'_> {
    type ChildIter<'a>
        = Kids<'a>
    where
        Self: 'a;
    fn child_ids(&self, n: taffy::NodeId) -> Kids<'_> {
        Kids(self.t[bid(n)].children.iter())
    }
    fn child_count(&self, n: taffy::NodeId) -> usize {
        self.t[bid(n)].children.len()
    }
    fn get_child_id(&self, n: taffy::NodeId, i: usize) -> taffy::NodeId {
        taffy::NodeId::from(self.t[bid(n)].children[i].ix())
    }
}

impl taffy::LayoutPartialTree for Layouter<'_> {
    type CoreContainerStyle<'a>
        = &'a TStyle
    where
        Self: 'a;
    type CustomIdent = Rc<str>;
    fn get_core_container_style(&self, n: taffy::NodeId) -> &TStyle {
        self.style(n)
    }
    fn resolve_calc_value(&self, v: taffy::style::CalcHandle, basis: f32) -> f32 {
        self.t.calcs.resolve(v, basis)
    }
    fn set_unrounded_layout(&mut self, n: taffy::NodeId, l: &taffy::Layout) {
        let id = bid(n);
        if self.t[id].abspos() {
            return;
        }
        let d = &mut self.t[id].d;
        (d.x, d.y, d.w, d.h) = (l.location.x, l.location.y, l.size.width, l.size.height);
        d.margin = Edges { top: l.margin.top, right: l.margin.right, bottom: l.margin.bottom, left: l.margin.left };
    }
    fn compute_child_layout(&mut self, n: taffy::NodeId, i: LayoutInput) -> LayoutOutput {
        self.compute(bid(n), i)
    }
}

impl taffy::LayoutFlexboxContainer for Layouter<'_> {
    type FlexboxContainerStyle<'a>
        = &'a TStyle
    where
        Self: 'a;
    type FlexboxItemStyle<'a>
        = &'a TStyle
    where
        Self: 'a;
    fn get_flexbox_container_style(&self, n: taffy::NodeId) -> &TStyle {
        self.style(n)
    }
    fn get_flexbox_child_style(&self, n: taffy::NodeId) -> &TStyle {
        self.style(n)
    }
}

impl taffy::LayoutGridContainer for Layouter<'_> {
    type GridContainerStyle<'a>
        = &'a TStyle
    where
        Self: 'a;
    type GridItemStyle<'a>
        = &'a TStyle
    where
        Self: 'a;
    fn get_grid_container_style(&self, n: taffy::NodeId) -> &TStyle {
        self.style(n)
    }
    fn get_grid_child_style(&self, n: taffy::NodeId) -> &TStyle {
        self.style(n)
    }
    fn set_detailed_grid_info(&mut self, n: taffy::NodeId, info: taffy::DetailedGridInfo<Rc<str>>) {
        self.t[bid(n)].d.grid = Some(Box::new(info));
    }
}
