//! Form controls and other elements whose content is not their DOM children.

use crate::boxes::*;
use crate::convert;
use crate::flow::{Flow, Layouter};
use nw_dom::style::ComputedStyle;
use nw_dom::values::*;
use nw_dom::{Document, Element, NodeId, PseudoElement};
use nw_gfx::Color;
use std::rc::Rc;
use taffy::tree::CollapsibleMarginSet;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Icon {
    Calendar,
    Clock,
}

#[derive(Clone, PartialEq, Debug)]
pub(crate) enum Control {
    /// Single-line field, `cols` characters wide.
    Text { cols: u32, icon: Option<Icon> },
    TextArea { rows: u32, cols: u32 },
    /// Drop-down; the labels decide the width.
    Select(Rc<[Rc<str>]>),
    List { rows: u32 },
    Checkbox,
    Radio,
    Range,
    Progress,
    Meter,
    Color,
    File,
}

impl Control {
    /// Shows a single line of text that stays vertically centered.
    pub fn is_line(&self) -> bool {
        matches!(self, Control::Text { .. } | Control::Select(_) | Control::File)
    }
}

/// Elements whose children never generate boxes directly.
pub(crate) fn is_atomic(el: &Element) -> bool {
    el.is_html()
        && matches!(
            &**el.local_name(),
            "input" | "textarea" | "select" | "img" | "canvas" | "video" | "audio" | "iframe" | "embed" | "object" | "progress" | "meter"
        )
}

pub(crate) fn is_button(el: &Element) -> bool {
    el.is("button") || el.is("input") && matches!(input_type(el), "submit" | "reset" | "button")
}

pub(crate) fn input_type(el: &Element) -> &'static str {
    let t = el.attr("type").unwrap_or("text").to_ascii_lowercase();
    const TYPES: [&str; 22] = [
        "hidden", "text", "search", "tel", "url", "email", "password", "date", "month", "week", "time", "datetime-local", "number", "range", "color",
        "checkbox", "radio", "file", "submit", "image", "reset", "button",
    ];
    TYPES.iter().find(|x| **x == t).copied().unwrap_or("text")
}

pub(crate) fn classify(doc: &Document, id: NodeId, el: &Element, style: &ComputedStyle) -> Option<Kind> {
    if el.is_svg() && &**el.local_name() == "svg" {
        return Some(Kind::Replaced(Replaced::Svg));
    }
    if !el.is_html() {
        return None;
    }
    let bare = style.misc.appearance == Appearance::None;
    let num = |a: &str, d: u32| el.attr(a).and_then(|v| v.trim().parse::<u32>().ok()).filter(|v| *v > 0).unwrap_or(d);
    Some(match &**el.local_name() {
        "img" => Kind::Replaced(Replaced::Image(el.attr("src").unwrap_or("").into(), 1.0)),
        "video" if el.attr("poster").is_some_and(|p| !p.trim().is_empty()) => Kind::Replaced(Replaced::Image(el.attr("poster").unwrap_or("").into(), 1.0)),
        "canvas" | "video" => Kind::Replaced(Replaced::Node),
        "embed" | "object" if is_picture(el) => Kind::Replaced(Replaced::Image(el.attr("data").or(el.attr("src")).unwrap_or("").into(), 1.0)),
        "iframe" | "embed" | "object" => Kind::Replaced(Replaced::Frame),
        "textarea" => Kind::Control(Control::TextArea { rows: num("rows", 2), cols: num("cols", 20) }),
        "select" => {
            if is_list_box(el) {
                Kind::Control(Control::List { rows: num("size", 4) })
            } else {
                Kind::Control(Control::Select(doc.options(id).into_iter().map(|o| option_label(doc, o).into()).collect()))
            }
        }
        "progress" => Kind::Control(Control::Progress),
        "meter" => Kind::Control(Control::Meter),
        "input" => {
            let cols = num("size", 20);
            match input_type(el) {
                // An ordinary box, which may even have `::before`.
                "checkbox" | "radio" if bare => return None,
                "checkbox" => Kind::Control(Control::Checkbox),
                "radio" => Kind::Control(Control::Radio),
                "range" => Kind::Control(Control::Range),
                "color" => Kind::Control(Control::Color),
                "file" => Kind::Control(Control::File),
                "submit" | "reset" | "button" => Kind::Block,
                "image" => Kind::Replaced(Replaced::Image(el.attr("src").unwrap_or("").into(), 1.0)),
                t @ ("date" | "month" | "week" | "datetime-local" | "time") => {
                    let icon = if t == "time" { Icon::Clock } else { Icon::Calendar };
                    Kind::Control(Control::Text { cols: date_text(t, "").0.len() as u32, icon: Some(icon) })
                }
                _ => Kind::Control(Control::Text { cols, icon: None }),
            }
        }
        _ => return None,
    })
}

/// Whether an `<embed>` or `<object>` refers to a picture.
fn is_picture(el: &Element) -> bool {
    if let Some(t) = el.attr("type") {
        return t.trim().to_ascii_lowercase().starts_with("image/");
    }
    let url = el.attr(if el.is("object") { "data" } else { "src" }).unwrap_or("").trim().to_ascii_lowercase();
    let file = url.split(['?', '#']).next().unwrap_or("");
    url.starts_with("data:image/") || [".png", ".jpg", ".jpeg", ".gif", ".webp", ".svg", ".bmp", ".ico"].iter().any(|x| file.ends_with(x))
}

/// Whether a `<select>` shows its options all the time.
pub fn is_list_box(select: &Element) -> bool {
    select.has_attr("multiple") || select.attr("size").and_then(|v| v.trim().parse::<u32>().ok()).is_some_and(|v| v > 1)
}
/// What a text field shows while it is empty.
pub fn placeholder(field: &Element) -> Option<String> {
    let p = field.attr("placeholder")?;
    Some(if field.is("textarea") { p.to_owned() } else { p.replace(['\n', '\r'], "") })
}
pub fn option_label(doc: &Document, o: NodeId) -> String {
    match doc.attr(o, "label") {
        Some(l) if !l.is_empty() => l.to_string(),
        _ => doc.text_content(o).split_whitespace().collect::<Vec<_>>().join(" "),
    }
}

/// `2024-03-09` as `03/09/2024` and so on; empty fields show the pattern.
fn date_text(kind: &str, v: &str) -> (String, bool) {
    let empty = v.is_empty();
    let time = |t: &str| -> Option<String> {
        let mut p = t.split(':');
        let (h, m): (u32, u32) = (p.next()?.parse().ok()?, p.next()?.parse().ok()?);
        Some(format!("{:02}:{:02} {}", (h + 11) % 12 + 1, m, if h < 12 { "AM" } else { "PM" }))
    };
    let date = |d: &str| -> Option<String> {
        let mut p = d.split('-');
        let (y, m, d) = (p.next()?, p.next()?, p.next()?);
        Some(format!("{m}/{d}/{y}"))
    };
    let text = match kind {
        "date" if empty => "mm/dd/yyyy".into(),
        "time" if empty => "--:-- --".into(),
        "datetime-local" if empty => "mm/dd/yyyy, --:-- --".into(),
        "month" if empty => "--------- ----".into(),
        "week" if empty => "Week --, ----".into(),
        "date" => date(v).unwrap_or_else(|| v.into()),
        "time" => time(v).unwrap_or_else(|| v.into()),
        "datetime-local" => v.split_once('T').and_then(|(d, t)| Some(format!("{}, {}", date(d)?, time(t)?))).unwrap_or_else(|| v.into()),
        _ => v.into(),
    };
    (text, empty)
}

impl Builder<'_> {
    /// Boxes inside a control: the text it shows.
    pub(crate) fn control_content(&mut self, b: BoxId, id: NodeId, style: &Rc<ComputedStyle>, kids: &mut Vec<BoxId>) {
        let Some(el) = self.doc.element(id) else { return };
        match self.tree[b].kind.clone() {
            Kind::Block if is_button(el) => {
                let ty = input_type(el);
                let label = match self.doc.value(id) {
                    v if !v.is_empty() || el.has_attr("value") => v,
                    _ if ty == "submit" => "Submit".into(),
                    _ if ty == "reset" => "Reset".into(),
                    _ => String::new(),
                };
                kids.push(self.text(id, Part::Value, &label, style));
            }
            Kind::Control(Control::Text { icon, .. }) => {
                let ty = input_type(el);
                let mut v = self.doc.value(id);
                let mut part = Part::Value;
                if ty == "password" {
                    v = "\u{2022}".repeat(v.encode_utf16().count());
                } else if icon.is_some() {
                    v = date_text(ty, &v).0;
                }
                if v.is_empty()
                    && let Some(p) = placeholder(el)
                {
                    v = p;
                    part = Part::Placeholder;
                }
                self.field(b, id, style, &v, part, false, kids);
            }
            Kind::Control(Control::TextArea { .. }) => {
                let mut v = self.doc.value(id);
                let mut part = Part::Value;
                if v.is_empty()
                    && let Some(p) = placeholder(el)
                {
                    v = p;
                    part = Part::Placeholder;
                }
                self.field(b, id, style, &v, part, true, kids);
            }
            Kind::Control(Control::Select(_)) => {
                let label = self.doc.selected_option(id).map(|o| option_label(self.doc, o)).unwrap_or_default();
                self.field(b, id, style, &label, Part::Value, false, kids);
            }
            Kind::Control(Control::List { .. }) => {
                for o in self.doc.options(id) {
                    let mut s = style.inherit();
                    if let Some(os) = self.styles.style_of(o) {
                        s = (**os).clone();
                    }
                    let l = Rc::make_mut(&mut s.layout);
                    l.display = Display::Block;
                    let px = LengthPercentage::Px;
                    let pad = Sides { left: px(2.0), right: px(2.0), bottom: px(1.0), top: px(0.0) };
                    l.padding = pad;
                    Rc::make_mut(&mut s.text).wrap_mode = TextWrapMode::NoWrap;
                    if self.doc.element(o).is_some_and(|e| e.state().contains(nw_dom::ElementState::CHECKED)) {
                        Rc::make_mut(&mut s.background).color = convert::css_rgb(206, 206, 206);
                    }
                    let s = Rc::new(s);
                    let k = self.push(o, Part::Main, Kind::Block, s.clone());
                    self.tree.by_node.insert(o, k);
                    let label = option_label(self.doc, o);
                    let t = self.text(o, Part::Value, if label.is_empty() { "\u{200b}" } else { &label }, &s);
                    self.finish(k, vec![t]);
                    kids.push(k);
                }
            }
            Kind::Control(Control::File) => {
                let bs = self.styles.pseudo_style(id, PseudoElement::FileSelectorButton).unwrap_or_else(|| {
                    let mut s = style.inherit();
                    let l = Rc::make_mut(&mut s.layout);
                    l.display = Display::InlineBlock;
                    let px = |v| LengthPercentage::Px(v);
                    l.padding = Sides { top: px(1.0), right: px(6.0), bottom: px(1.0), left: px(6.0) };
                    l.margin.right = LengthPercentageAuto::Length(px(4.0));
                    let bd = Rc::make_mut(&mut s.border);
                    bd.width = Sides::all(1.0);
                    bd.style = Sides::all(BorderStyle::Solid);
                    bd.color = Sides::all(convert::css_rgb(118, 118, 118));
                    let r = Radius { x: px(4.0), y: px(4.0) };
                    bd.radius = Corners { top_left: r.clone(), top_right: r.clone(), bottom_right: r.clone(), bottom_left: r };
                    Rc::make_mut(&mut s.background).color = convert::css_rgb(239, 239, 239);
                    Rc::new(s)
                });
                let btn = self.push(id, Part::Value, Kind::Block, bs.clone());
                self.tree[btn].inline_level = true;
                let t = self.text(id, Part::Value, if el.has_attr("multiple") { "Choose Files" } else { "Choose File" }, &bs);
                self.finish(btn, vec![t]);
                let v = self.doc.value(id);
                let name = v.rsplit(['/', '\\']).next().unwrap_or("");
                let t = self.text(id, Part::Value, if name.is_empty() { "No file chosen" } else { name }, style);
                let s = self.field_style(style, false);
                let inner = self.push(id, Part::Anon, Kind::Block, s);
                self.finish(inner, vec![btn, t]);
                kids.push(inner);
            }
            _ => {}
        }
        for &k in kids.iter() {
            self.tree[k].parent = b;
        }
    }

    fn field_style(&self, style: &Rc<ComputedStyle>, multiline: bool) -> Rc<ComputedStyle> {
        let mut s = style.inherit();
        Rc::make_mut(&mut s.layout).display = Display::Block;
        let t = Rc::make_mut(&mut s.text);
        if multiline {
            if t.white_space_collapse == WhiteSpaceCollapse::Collapse {
                t.white_space_collapse = WhiteSpaceCollapse::Preserve;
            }
            t.overflow_wrap = OverflowWrap::BreakWord;
        } else {
            t.white_space_collapse = WhiteSpaceCollapse::Preserve;
            t.wrap_mode = TextWrapMode::NoWrap;
        }
        Rc::new(s)
    }

    #[allow(clippy::too_many_arguments)]
    fn field(&mut self, b: BoxId, id: NodeId, style: &Rc<ComputedStyle>, text: &str, part: Part, multiline: bool, kids: &mut Vec<BoxId>) {
        let s = self.field_style(style, multiline);
        let mut ts = s.clone();
        if part == Part::Placeholder {
            let p = self.styles.pseudo_style(id, PseudoElement::Placeholder);
            let mut x = (*s).clone();
            match p {
                Some(p) => {
                    let (collapse, mode, wrap) = (x.text.white_space_collapse, x.text.wrap_mode, x.text.overflow_wrap);
                    x.font = p.font.clone();
                    x.text = p.text.clone();
                    let t = Rc::make_mut(&mut x.text);
                    (t.white_space_collapse, t.wrap_mode, t.overflow_wrap) = (collapse, mode, wrap);
                    // `opacity` is commonly used to tone placeholders.
                    if p.effects.opacity < 1.0 {
                        let c = p.color();
                        t.color = nw_dom::color::Color::Absolute(nw_dom::color::AbsoluteColor { alpha: c.alpha * p.effects.opacity, ..c });
                    }
                }
                None => Rc::make_mut(&mut x.text).color = convert::css_rgb(117, 117, 117),
            }
            ts = Rc::new(x);
        }
        let inner = self.push(id, Part::Anon, Kind::Block, s);
        // Keep a line for the caret after a final newline and in empty fields.
        let padded;
        let text = if text.is_empty() || text.ends_with('\n') {
            padded = format!("{text}\u{200b}");
            &padded
        } else {
            text
        };
        let t = self.text(id, part, text, &ts);
        self.finish(inner, vec![t]);
        self.tree[inner].parent = b;
        kids.push(inner);
    }
}

/// Space that drop-downs keep around their label on top of the author's padding.
fn select_pad(style: &ComputedStyle) -> (f32, f32) {
    if style.misc.appearance == Appearance::None { (0.0, 0.0) } else { (4.0, 1.0) }
}

/// Room for the arrow of a drop-down or the icon of a date field.
pub(crate) fn trailing_room(c: &Control, style: &ComputedStyle) -> f32 {
    match c {
        Control::Select(_) if style.misc.appearance != Appearance::None => 12.0,
        Control::Text { icon: Some(_), .. } => 22.0,
        _ => 0.0,
    }
}

impl Layouter<'_> {
    /// Preferred content-box width.
    pub(crate) fn control_width(&mut self, id: BoxId, c: &Control) -> f32 {
        let style = self.t[id].style.clone();
        let size = style.font.size;
        let by_content = style.misc.field_sizing == FieldSizing::Content;
        match c {
            Control::Text { .. } | Control::TextArea { .. } if by_content => self.contribution(self.t[id].children[0], None).1 + trailing_room(c, &style) + 1.0,
            // The characters shown, spacing between the fields and the icon.
            Control::Text { cols, icon: Some(i) } => *cols as f32 * self.average_char(&style) + if *i == Icon::Clock { 27.0 } else { 36.0 },
            Control::Text { cols, .. } => {
                let (a, max) = (self.average_char(&style), self.font(&style).metrics.max_width.round());
                (*cols as f32 * a + if max > 0.0 { max - a } else { 0.0 }).ceil()
            }
            Control::TextArea { cols, .. } => (*cols as f32 * self.average_char(&style)).ceil() + 15.0,
            Control::Select(labels) => {
                let font = self.font(&style);
                let w = labels.iter().map(|l| nw_gfx::shape_line(self.fonts, &font, l, None).1).fold(0.0, f32::max);
                w.ceil() + trailing_room(c, &style) + 2.0 * select_pad(&style).0
            }
            Control::List { .. } => self.t[id].children.clone().into_iter().map(|k| self.contribution(k, None).1).fold(20.0, f32::max) + 11.0,
            Control::Checkbox | Control::Radio => 13.0,
            Control::Range => 129.0,
            Control::Progress => size * 10.0,
            Control::Meter => size * 5.0,
            Control::Color => 44.0,
            Control::File => self.contribution(self.t[id].children[0], None).1.max(size * 17.0),
        }
    }

    fn average_char(&mut self, style: &ComputedStyle) -> f32 {
        // Chrome only rounds up.
        let a = self.font(style).metrics.average_width;
        a.max(a.round())
    }

    pub(crate) fn control_layout(&mut self, id: BoxId, c: &Control, w: f32, h: Option<f32>, perform: bool) -> Flow {
        let style = self.t[id].style.clone();
        let off = self.content_offset;
        let plain = |h| Flow { h, first: None, last: None, trailing: CollapsibleMarginSet::ZERO };
        if perform {
            self.t[id].d.shift = 0.0;
        }
        match c {
            Control::Text { .. } | Control::Select(_) | Control::File | Control::TextArea { .. } => {
                let k = self.t[id].children[0];
                let room = trailing_room(c, &style).min(w);
                let rtl = style.text.direction == Direction::Rtl;
                let (px, py) = if matches!(c, Control::Select(_)) { select_pad(&style) } else { (0.0, 0.0) };
                let cw = (w - room - 2.0 * px).max(0.0);
                let out = self.sized(k, cw, None, (w, h), perform);
                if perform {
                    let d = &mut self.t[k].d;
                    (d.x, d.y) = (off.0 + px + if rtl { room } else { 0.0 }, off.1 + py);
                }
                let height = match c {
                    Control::TextArea { rows, .. } if style.misc.field_sizing != FieldSizing::Content => *rows as f32 * self.line_height(&style),
                    _ => out.size.height + 2.0 * py,
                };
                // A text area scrolls, so it stands on its bottom edge.
                let base = |b: Option<f32>| b.filter(|_| !matches!(c, Control::TextArea { .. })).map(|b| b + py);
                Flow { h: height, first: base(out.baselines.first), last: base(out.baselines.last), trailing: CollapsibleMarginSet::ZERO }
            }
            Control::List { rows } => {
                let mut y = 0.0;
                let mut row = self.line_height(&style);
                for k in self.t[id].children.clone() {
                    let out = self.sized(k, w, None, (w, None), perform);
                    if perform {
                        let d = &mut self.t[k].d;
                        (d.x, d.y) = (off.0, off.1 + y);
                    }
                    y += out.size.height;
                    row = out.size.height;
                }
                plain(row * *rows as f32)
            }
            Control::Checkbox | Control::Radio => plain(13.0),
            Control::Range => {
                let h = self.t[id].natural.h.filter(|_| style.misc.appearance == Appearance::None).unwrap_or(16.0);
                plain(h)
            }
            Control::Progress | Control::Meter => plain(style.font.size),
            // The baseline is the bottom of the color swatch.
            Control::Color => Flow { first: Some(19.0), last: Some(19.0), ..plain(21.0) },
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Appearance

/// Default accent, matching Chrome's blue.
pub(crate) const ACCENT: Color = Color { r: 0, g: 117, b: 255, a: 255 };

/// Fraction of a range input or progress bar that is filled.
pub(crate) fn fraction(doc: &Document, id: NodeId) -> Option<f32> {
    let el = doc.element(id)?;
    let n = |a: &str| el.attr(a).and_then(|v| v.trim().parse::<f32>().ok());
    if el.is("progress") {
        let max = n("max").filter(|m| *m > 0.0).unwrap_or(1.0);
        return n("value").map(|v| (v / max).clamp(0.0, 1.0));
    }
    let (min, max) = (n("min").unwrap_or(0.0), n("max").unwrap_or(if el.is("meter") { 1.0 } else { 100.0 }));
    let v = if el.is("meter") { n("value").unwrap_or(0.0) } else { doc.value(id).trim().parse().unwrap_or((min + max) / 2.0) };
    Some(if max > min { ((v - min) / (max - min)).clamp(0.0, 1.0) } else { 0.0 })
}
