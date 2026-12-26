//! Native look of form controls, list bullets and scrollbars.

use crate::boxes::*;
use crate::controls::{ACCENT, Control, Icon, fraction};
use crate::background::Frame;
use crate::convert;
use crate::geometry::{inset, rounded};
use crate::paint::Painter;
use nw_dom::style::ComputedStyle;
use nw_dom::values::*;
use nw_dom::{ElementState, PseudoElement};
use nw_gfx::{Border, BorderStyle as BS, Brush, Cmd, Color, LineCap, LineJoin, Path, PathBuilder, RRect, Rect, Stroke};
use std::rc::Rc;
use std::sync::Arc;

/// Colors of natively drawn controls.
pub(crate) struct Theme {
    pub accent: Color,
    /// Drawn on top of the accent color.
    pub on_accent: Color,
    pub field: Color,
    pub line: Color,
    pub track: Color,
    pub track_line: Color,
}

fn path(points: &[(f32, f32)], close: bool) -> Option<Arc<Path>> {
    let mut p = PathBuilder::new();
    for (i, (x, y)) in points.iter().enumerate() {
        if i == 0 { p.move_to(*x, *y) } else { p.line_to(*x, *y) }
    }
    if close {
        p.close();
    }
    p.finish().map(Arc::new)
}

/// Does the control still have the border that the user agent stylesheet gives it?
pub(crate) fn untouched(b: &LBox, button: bool) -> bool {
    let s = &b.style;
    if s.misc.appearance == Appearance::None || b.part != Part::Main && !button || b.part == Part::Main && s.border.radius != Default::default() {
        return false;
    }
    // Widths are rounded down to device pixels.
    let all = |w: f32, st: BorderStyle| {
        let top = s.border.width.top;
        s.border.width == Sides::all(top) && top <= w && top > w / 2.0 && s.border.style == Sides::all(st)
    };
    let grey = || {
        let c = convert::color(s, s.border.color.top);
        c.r == c.g && c.g == c.b && (100..=140).contains(&c.r)
    };
    match &b.kind {
        Kind::Control(Control::Text { .. }) => all(2.0, BorderStyle::Inset),
        Kind::Control(Control::TextArea { .. } | Control::Select(_) | Control::List { .. } | Control::Color) => all(1.0, BorderStyle::Solid) && grey(),
        _ => button && all(2.0, BorderStyle::Outset),
    }
}

impl Painter<'_> {
    pub(crate) fn dark(&self, b: &LBox) -> bool {
        let s = b.style.inherited.color_scheme;
        s.dark && (!s.light || self.opts.dark)
    }

    pub(crate) fn theme(&self, b: &LBox) -> Theme {
        let dark = self.dark(b);
        let accent = b.style.inherited.accent_color.map_or(if dark { Color::rgb(153, 200, 255) } else { ACCENT }, |c| convert::color(&b.style, c));
        let el = self.doc.element(b.node);
        let disabled = self.doc.is_disabled(b.node);
        let hover = !disabled && el.is_some_and(|e| e.state().contains(ElementState::HOVER));
        let active = !disabled && el.is_some_and(|e| e.state().contains(ElementState::ACTIVE));
        let pick = |l: u8, d: u8| if dark { Color::rgb(d, d, d) } else { Color::rgb(l, l, l) };
        let shade = |c: Color| match (active, hover) {
            (true, _) => c.lerp(if dark { Color::BLACK } else { Color::WHITE }, 0.2),
            (_, true) => c.lerp(if dark { Color::WHITE } else { Color::BLACK }, 0.2),
            _ => c,
        };
        let accent = if disabled { pick(203, 117) } else { shade(accent) };
        Theme {
            accent,
            on_accent: if !disabled && accent.luminance() > 0.55 { Color::rgb(16, 16, 16) } else { Color::WHITE },
            field: pick(255, 59),
            line: if disabled { pick(203, 98) } else { shade(pick(118, 133)) },
            track: pick(239, 59),
            track_line: pick(178, 133),
        }
    }

    pub(crate) fn frame_line(&mut self, r: RRect, w: f32, c: Color) {
        self.list.push(Cmd::Border(Box::new(Border { outer: r, widths: [w; 4], colors: [c; 4], styles: [BS::Solid; 4] })));
    }

    fn stroke(&mut self, points: &[(f32, f32)], w: f32, c: Color, close: bool) {
        if let Some(p) = path(points, close) {
            let stroke = Stroke { width: w, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Default::default() };
            self.list.push(Cmd::Stroke { path: p, stroke: Box::new(stroke), brush: Brush::Solid(c) });
        }
    }

    /// Everything in a control except its text. `r` is the border box.
    pub(crate) fn control(&mut self, id: BoxId, c: &Control, r: Rect) {
        let b = &self.t[id];
        let th = self.theme(b);
        let content = inset(r, &b.d.border.plus(&b.d.padding));
        let state = self.doc.element(b.node).map(|e| e.state()).unwrap_or_default();
        let native = b.style.misc.appearance != Appearance::None;
        match c {
            Control::Checkbox | Control::Radio => {
                let radio = *c == Control::Radio;
                let s = r.w.min(r.h);
                let q = Rect { x: r.x + (r.w - s) / 2.0, y: r.y + (r.h - s) / 2.0, w: s, h: s };
                let shape = RRect::uniform(q, if radio { s / 2.0 } else { (s * 0.19).min(5.0) });
                let on = state.contains(ElementState::CHECKED);
                let mixed = !radio && state.contains(ElementState::INDETERMINATE);
                let u = s / 13.0;
                let at = |x: f32, y: f32| (q.x + x * u, q.y + y * u);
                if radio {
                    self.list.fill_rrect(shape, th.field);
                    self.frame_line(shape, u.max(1.0), if on { th.accent } else { th.line });
                    if on {
                        let d = s * 0.23;
                        self.list.fill_rrect(RRect::uniform(q.inflate(-d, -d), s), th.accent);
                    }
                } else if on || mixed {
                    self.list.fill_rrect(shape, th.accent);
                    if mixed {
                        self.stroke(&[at(3.5, 6.5), at(9.5, 6.5)], 1.8 * u, th.on_accent, false);
                    } else {
                        self.stroke(&[at(3.1, 6.8), at(5.5, 9.1), at(9.9, 4.1)], 1.8 * u, th.on_accent, false);
                    }
                } else {
                    self.list.fill_rrect(shape, th.field);
                    self.frame_line(shape, u.max(1.0), th.line);
                }
            }
            Control::Range => {
                let f = fraction(self.doc, b.node).unwrap_or(0.5);
                let f = if b.style.text.direction == Direction::Rtl { 1.0 - f } else { f };
                let part = |p| self.styles.pseudo_style(b.node, p);
                let (track, knob) = (part(PseudoElement::SliderTrack), part(PseudoElement::SliderThumb));
                if track.is_some() || knob.is_some() {
                    return self.slider(content, f, track, knob, native, &th);
                }
                let thumb = 16f32.min(content.h.max(12.0));
                let cx = content.x + thumb / 2.0 + (content.w - thumb).max(0.0) * f;
                let cy = content.y + content.h / 2.0;
                if native {
                    let bar = Rect { x: content.x + 1.0, y: cy - 4.0, w: content.w - 2.0, h: 8.0 };
                    self.list.fill_rrect(RRect::uniform(bar, 4.0), th.track);
                    self.frame_line(RRect::uniform(bar, 4.0), 1.0, th.track_line);
                    let fill = if b.style.text.direction == Direction::Rtl { Rect { x: cx, w: bar.right() - cx, ..bar } } else { Rect { w: cx - bar.x, ..bar } };
                    self.list.fill_rrect(RRect::uniform(fill, 4.0), th.accent);
                }
                self.list.fill_rrect(RRect::uniform(Rect { x: cx - thumb / 2.0, y: cy - thumb / 2.0, w: thumb, h: thumb }, thumb), th.accent);
            }
            Control::Progress if self.styles.pseudo_style(b.node, PseudoElement::ProgressBar).is_some() || self.styles.pseudo_style(b.node, PseudoElement::ProgressValue).is_some() => {
                let part = |p| self.styles.pseudo_style(b.node, p);
                let (bar, value) = (part(PseudoElement::ProgressBar), part(PseudoElement::ProgressValue));
                match &bar {
                    Some(s) => self.part_box(s, content),
                    None if native => self.list.fill_rect(content, th.track),
                    None => {}
                }
                let fill = Rect { w: content.w * fraction(self.doc, b.node).unwrap_or(0.0), ..content };
                match &value {
                    Some(s) => self.part_box(s, fill),
                    None => self.list.fill_rect(fill, th.accent),
                }
            }
            Control::Progress | Control::Meter if native => {
                let f = fraction(self.doc, b.node);
                let h = if *c == Control::Progress { content.h.min(8.0).max(content.h / 2.0) } else { content.h / 2.0 };
                let bar = Rect { x: content.x, y: content.y + (content.h - h) / 2.0, w: content.w, h };
                let shape = RRect::uniform(bar, h / 2.0);
                self.list.fill_rrect(shape, th.track);
                let color = if *c == Control::Meter { self.meter_color(b) } else { th.accent };
                let fill = match f {
                    Some(f) => Rect { w: bar.w * f, ..bar },
                    None => Rect { x: bar.x + bar.w * 0.3, w: bar.w * 0.4, ..bar },
                };
                self.list.push_clip(shape);
                self.list.fill_rrect(RRect::uniform(fill, if f.is_some() { 0.0 } else { h / 2.0 }), color);
                self.list.push(Cmd::PopClip);
                self.frame_line(shape, 1.0, th.track_line);
            }
            Control::Progress | Control::Meter => {
                let f = fraction(self.doc, b.node).unwrap_or(0.0);
                let color = if *c == Control::Meter { self.meter_color(b) } else { th.accent };
                self.list.fill_rect(Rect { w: content.w * f, ..content }, color);
            }
            Control::Color => {
                let v = self.doc.value(b.node);
                let color = nw_gfx::svg::parse_color(&v).unwrap_or(Color::BLACK);
                let q = if native { content.inflate(-3.0, -4.0) } else { content };
                self.list.fill_rrect(RRect::uniform(q, 2.0), color);
                if native {
                    self.frame_line(RRect::uniform(q, 2.0), 1.0, Color::rgba(0, 0, 0, 60));
                }
            }
            Control::Select(_) if native => {
                let c = b.style.color();
                let c = convert::abs_color(c);
                let rtl = b.style.text.direction == Direction::Rtl;
                let pad = inset(r, &b.d.border);
                let x = if rtl { pad.x + 8.5 } else { pad.right() - 8.5 };
                let y = pad.y + pad.h / 2.0;
                self.stroke(&[(x - 3.5, y - 1.9), (x, y + 1.6), (x + 3.5, y - 1.9)], 2.0, c, false);
            }
            Control::Text { icon: Some(i), .. } if native => {
                let c = convert::abs_color(b.style.color());
                let (x, y) = (content.right() - 15.0, content.y + content.h / 2.0 - 6.5);
                match i {
                    Icon::Calendar => {
                        let q = Rect { x, y: y + 1.0, w: 13.0, h: 11.5 };
                        self.frame_line(RRect::uniform(q, 1.5), 1.2, c);
                        self.list.fill_rect(Rect { h: 3.6, ..q }, c);
                        self.list.fill_rect(Rect { x: x + 2.5, y: y - 0.5, w: 1.5, h: 2.0 }, c);
                        self.list.fill_rect(Rect { x: x + 9.0, y: y - 0.5, w: 1.5, h: 2.0 }, c);
                    }
                    Icon::Clock => {
                        self.frame_line(RRect::uniform(Rect { x, y, w: 13.0, h: 13.0 }, 6.5), 1.2, c);
                        self.stroke(&[(x + 6.5, y + 3.2), (x + 6.5, y + 6.8), (x + 9.0, y + 8.2)], 1.2, c, false);
                    }
                }
            }
            Control::TextArea { .. } => {
                let (rx, ry) = (b.style.misc.resize != Resize::None, true);
                if rx && ry {
                    let pad = inset(r, &b.d.border);
                    let (x, y) = (pad.right() - 2.5, pad.bottom() - 2.5);
                    let c = Color::rgb(128, 128, 128);
                    self.stroke(&[(x - 7.0, y), (x, y - 7.0)], 1.0, c, false);
                    self.stroke(&[(x - 3.0, y), (x, y - 3.0)], 1.0, c, false);
                }
            }
            _ => {}
        }
    }

    /// Shadows, background and border of a control's part that the page styled.
    fn part_box(&mut self, style: &ComputedStyle, rect: Rect) {
        if rect.is_empty() {
            return;
        }
        let shape = nw_gfx::RRect::from(rect);
        let shape = RRect { radii: rounded(style, shape.rect).radii, ..shape };
        let w = &style.border.width;
        let f = Frame { rect, border: Edges { top: w.top, right: w.right, bottom: w.bottom, left: w.left }, padding: Edges::default(), joined: None };
        self.shadows(style, &shape, false);
        self.background(style, &f);
        self.shadows(style, &shape.inset(w.top, w.right, w.bottom, w.left), true);
        self.border(style, &f, 15);
    }

    fn slider(&mut self, content: Rect, f: f32, track: Option<Rc<ComputedStyle>>, knob: Option<Rc<ComputedStyle>>, native: bool, th: &Theme) {
        // Parts are `border-box` by default.
        let size = |v: &Size, basis: f32| v.length().map(|l| l.resolve(basis));
        let styled = knob.as_ref().filter(|s| s.misc.appearance == Appearance::None);
        let (tw, thh) = styled.map_or((16.0, 16.0), |s| (size(&s.layout.width, content.w).unwrap_or(16.0), size(&s.layout.height, content.h).unwrap_or(16.0)));
        let bar_h = track.as_ref().and_then(|s| size(&s.layout.height, content.h)).unwrap_or(thh);
        let bar = Rect { x: content.x, y: content.y + (content.h - bar_h) / 2.0, w: content.w, h: bar_h };
        match &track {
            Some(s) => self.part_box(s, bar),
            None if native => {
                let q = Rect { y: bar.y + bar.h / 2.0 - 4.0, h: 8.0, ..bar };
                self.list.fill_rrect(RRect::uniform(q, 4.0), th.track);
                self.list.fill_rrect(RRect::uniform(Rect { w: tw / 2.0 + (bar.w - tw) * f, ..q }, 4.0), th.accent);
            }
            None => {}
        }
        // The thumb starts at the top of the track; pages center it with a negative margin.
        let dy = knob.as_ref().and_then(|s| s.layout.margin.top.resolve(content.w)).unwrap_or(0.0);
        let top = if track.is_some() { bar.y + track.as_ref().map_or(0.0, |s| s.border.width.top) } else { content.y + (content.h - thh) / 2.0 };
        let q = Rect { x: bar.x + (bar.w - tw).max(0.0) * f, y: top + dy, w: tw, h: thh };
        match styled {
            Some(s) => self.part_box(s, q),
            None => self.list.fill_rrect(RRect::uniform(q, 8.0), th.accent),
        }
    }

    fn meter_color(&self, b: &LBox) -> Color {
        let n = |a: &str| self.doc.attr(b.node, a).and_then(|v| v.trim().parse::<f32>().ok());
        let (min, max) = (n("min").unwrap_or(0.0), n("max").unwrap_or(1.0));
        let v = n("value").unwrap_or(0.0).clamp(min, max.max(min));
        let (low, high) = (n("low").unwrap_or(min), n("high").unwrap_or(max));
        let best = n("optimum").unwrap_or((min + max) / 2.0);
        let zone = |v: f32| if v < low { 0 } else if v > high { 2 } else { 1i32 };
        match (zone(v) - zone(best)).abs() {
            0 => Color::rgb(16, 124, 16),
            1 => Color::rgb(255, 185, 0),
            _ => Color::rgb(216, 59, 1),
        }
    }

    pub(crate) fn bullet(&mut self, k: Bullet, r: Rect, color: Color) {
        let s = r.w.min(r.h);
        let q = Rect { x: r.x + (r.w - s) / 2.0, y: r.y + (r.h - s) / 2.0, w: s, h: s };
        match k {
            Bullet::Disc => self.list.fill_rrect(RRect::uniform(q, s), color),
            Bullet::Circle => self.frame_line(RRect::uniform(q, s), 1.0, color),
            Bullet::Square => self.list.fill_rect(q, color),
            Bullet::Closed | Bullet::Open => {
                let pts = if k == Bullet::Closed {
                    [(q.x, q.y), (q.x + s * 0.85, q.y + s / 2.0), (q.x, q.bottom())]
                } else {
                    [(q.x, q.y + s * 0.05), (q.right(), q.y + s * 0.05), (q.x + s / 2.0, q.y + s * 0.95)]
                };
                if let Some(p) = path(&pts, true) {
                    self.list.push(Cmd::Fill { path: p, rule: nw_gfx::FillRule::NonZero, brush: Brush::Solid(color) });
                }
            }
        }
    }

    /// Track and thumb of the scrollbars of a box: (vertical, track, thumb).
    pub(crate) fn scrollbars(&self, id: BoxId) -> Vec<(bool, Rect, Rect)> {
        let b = &self.t[id];
        let g = &self.s.geo[id.ix()];
        let root = id == BoxId::ROOT;
        let (ox, oy) = if root { self.t.viewport_overflow } else { (b.style.layout.overflow_x, b.style.layout.overflow_y) };
        let style = if root { self.doc.document_element().and_then(|e| self.t.by_node.get(&e)).map_or(&b.style, |h| &self.t[*h].style) } else { &b.style };
        let width = match style.misc.scrollbar_width {
            ScrollbarWidth::Auto => 8.0,
            ScrollbarWidth::Thin => 6.0,
            ScrollbarWidth::None => return vec![],
        };
        // `::-webkit-scrollbar` may resize or hide them.
        let node = if root { self.doc.document_element() } else { Some(b.node) };
        let custom = node.and_then(|n| self.styles.pseudo_style(n, PseudoElement::Scrollbar));
        let size = |v: bool| -> f32 {
            let Some(s) = &custom else { return width };
            if s.layout.display == Display::None {
                return 0.0;
            }
            let l = if v { &s.layout.width } else { &s.layout.height };
            l.length().map_or(width, |l| l.resolve(16.0)).min(20.0)
        };
        let pad = if root {
            Rect { x: 0.0, y: 0.0, w: self.viewport.0, h: self.viewport.1 }
        } else {
            if !(b.scrolls() || matches!(b.kind, Kind::Control(Control::TextArea { .. } | Control::List { .. }))) {
                return vec![];
            }
            inset(Rect { x: g.x, y: g.y, w: b.d.w, h: b.d.h }, &b.d.border)
        };
        let mut out = Vec::new();
        let user = |o| matches!(o, Overflow::Auto | Overflow::Scroll);
        let (vy, vx) = (user(oy) && b.d.scroll_h > pad.h + 0.5, user(ox) && b.d.scroll_w > pad.w + 0.5);
        for v in [true, false] {
            let s = size(v).min(if v { pad.w } else { pad.h });
            if !(if v { vy } else { vx }) || s <= 0.0 {
                continue;
            }
            let m = if custom.is_some() { 0.0 } else { 2.0 };
            let corner = if vx && vy { s + m } else { 0.0 };
            let (len, view, total, at) = if v { (pad.h, pad.h, b.d.scroll_h, g.scroll.1) } else { (pad.w, pad.w, b.d.scroll_w, g.scroll.0.abs()) };
            let track = (len - 2.0 * m - corner).max(0.0);
            let thumb = (track * view / total).max(24f32.min(track));
            let mut t = m + (track - thumb) * (at / (total - view)).clamp(0.0, 1.0);
            if !v && self.t.scrolls_left(id) {
                t = m + track - thumb - (t - m);
            }
            let (tr, th) = if v {
                (Rect { x: pad.right() - s - m, y: pad.y + m, w: s, h: track }, Rect { x: pad.right() - s - m, y: pad.y + t, w: s, h: thumb })
            } else {
                (Rect { x: pad.x + m, y: pad.bottom() - s - m, w: track, h: s }, Rect { x: pad.x + t, y: pad.bottom() - s - m, w: thumb, h: s })
            };
            out.push((v, tr, th));
        }
        out
    }

    pub(crate) fn draw_scrollbars(&mut self, id: BoxId) {
        let bars = self.scrollbars(id);
        if bars.is_empty() {
            return;
        }
        let b = &self.t[id];
        let node = if id == BoxId::ROOT { self.doc.document_element() } else { Some(b.node) };
        let style = node.and_then(|n| self.t.by_node.get(&n)).map_or(b.style.clone(), |h| self.t[*h].style.clone());
        let custom = node.and_then(|n| self.styles.pseudo_style(n, PseudoElement::Scrollbar)).is_some();
        let part = |p| node.filter(|_| custom).and_then(|n| self.styles.pseudo_style(n, p));
        let (track, thumb) = (part(PseudoElement::ScrollbarTrack), part(PseudoElement::ScrollbarThumb));
        let light = node.and_then(|n| self.t.by_node.get(&n)).is_some_and(|h| self.dark(&self.t[*h])) || convert::abs_color(style.color()).luminance() > 0.6;
        for (_, tr, th) in bars {
            let plain = |r: Rect, c: Color, l: &mut nw_gfx::DisplayList| l.fill_rrect(RRect::uniform(r, r.w.min(r.h) / 2.0), c);
            if let Some(c) = style.inherited.scrollbar_color {
                plain(tr, convert::color(&style, c.track), &mut self.list);
                plain(th, convert::color(&style, c.thumb), &mut self.list);
                continue;
            }
            if let Some(s) = &track {
                let f = crate::background::Frame { rect: tr, border: convert::border_edges(s), padding: Edges::default(), joined: None };
                self.background(s, &f);
            }
            match &thumb {
                Some(s) => {
                    let f = crate::background::Frame { rect: th, border: convert::border_edges(s), padding: Edges::default(), joined: None };
                    self.background(s, &f);
                    self.border(s, &f, 15);
                }
                None => plain(th, if light { Color::rgba(255, 255, 255, 90) } else { Color::rgba(0, 0, 0, 80) }, &mut self.list),
            }
        }
    }

    /// Caret-shaped or dashed helpers share this: a line between two points on whole pixels.
    pub(crate) fn wave(&mut self, x: f32, y: f32, w: f32, t: f32, brush: Brush) {
        let step = (t * 2.0 + 1.0).max(3.0);
        let mut p = PathBuilder::new();
        let first = (x / (2.0 * step)).floor() * 2.0 * step;
        p.move_to(first, y);
        let mut cx = first;
        while cx < x + w {
            p.cubic_to(cx + step / 2.0, y - step, cx + step * 0.5, y - step, cx + step, y);
            p.cubic_to(cx + step * 1.5, y + step, cx + step * 1.5, y + step, cx + 2.0 * step, y);
            cx += 2.0 * step;
        }
        if let Some(p) = p.finish() {
            self.list.push(Cmd::PushClip(nw_gfx::ClipShape::Rect(Rect { x, y: y - 3.0 * step, w, h: 6.0 * step })));
            let stroke = Stroke { width: t, ..Default::default() };
            self.list.push(Cmd::Stroke { path: Arc::new(p), stroke: Box::new(stroke), brush });
            self.list.push(Cmd::PopClip);
        }
    }
}
