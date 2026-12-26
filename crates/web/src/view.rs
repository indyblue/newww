//! What scripts can learn about the screen: geometry, computed values, scrolling, media
//! queries and animation frames.

use crate::bind::*;
use crate::input::Key;
use crate::shared::*;
use nw_dom::media::MediaQueryList;
use nw_dom::values::{Overflow, OverscrollBehavior};
use nw_dom::{Document, MediaContext, NodeId, PseudoElement, StyleEngine};
use nw_gfx::{DisplayList, PageBreaks, Rect};
use nw_layout::PaintOptions;
use nw_js::{Args, Context, Host, Object, Value};
use nw_node::event_loop::{EventLoop, enter};
use nw_node::events::{EventInit, fire, has_listeners};
pub use nw_layout::Used;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Duration;

/// What a point landed on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    pub node: NodeId,
    /// Text position, if the point is on text.
    pub text: Option<(NodeId, u32)>,
    pub scrollbar: Option<Scrollbar>,
}
/// The scrollbar under a point. Lengths are along the scrollbar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scrollbar {
    pub vertical: bool,
    /// Distance from the start of the track, and where the thumb begins and ends there.
    pub at: f32,
    pub thumb: (f32, f32),
    pub track: f32,
}

/// Layout as scripts and input handling need it. Rects are in viewport coordinates. The
/// defaults are those of a page that is never laid out.
pub trait Layout {
    /// Brings styles and geometry up to date.
    fn update(&mut self, doc: &mut Document, styles: &mut StyleEngine, media: &MediaContext) {
        styles.update(doc, media);
        doc.clear_all_layout_flags();
    }
    /// The `@font-face` rules in effect.
    fn font_faces(&self) -> Vec<(Rc<nw_dom::stylesheet::FontFace>, nw_layout::FaceState)> {
        Vec::new()
    }
    /// Loads the font of such a rule even if no text needs it.
    fn want_font(&self, _index: usize) {}
    /// Fonts were registered or removed.
    fn fonts_changed(&mut self) {}
    /// Whether geometry is real.
    fn works(&self) -> bool {
        false
    }
    /// The visible part of the page.
    fn paint(&self, _doc: &Document, _styles: &StyleEngine, _options: &PaintOptions) -> DisplayList {
        DisplayList::default()
    }
    /// All of the page, its size, and where it may be cut.
    fn paint_whole(&self, _doc: &Document, _styles: &StyleEngine, _options: &PaintOptions) -> (DisplayList, (f32, f32), PageBreaks) {
        Default::default()
    }
    fn hit_test(&self, _doc: &Document, _styles: &StyleEngine, _x: f32, _y: f32) -> Option<Hit> {
        None
    }
    /// Whether there is no layout at all.
    fn is_none(&self) -> bool {
        true
    }
    fn has_box(&self, _node: NodeId) -> bool {
        false
    }
    fn client_rects(&self, _doc: &Document, _node: NodeId) -> Vec<Rect> {
        vec![]
    }
    fn bounding_rect(&self, _doc: &Document, _node: NodeId) -> Rect {
        Rect::default()
    }
    /// The corners of the margin, border, padding and content box.
    fn quads(&self, _doc: &Document, _node: NodeId) -> Option<[[(f32, f32); 4]; 4]> {
        None
    }
    /// Names of the fonts that text is drawn with, and how many glyphs of each.
    fn fonts_for(&self, _style: &nw_dom::ComputedStyle, _text: &str) -> Vec<(String, usize)> {
        vec![]
    }
    /// Geometry inside an inline `<svg>`.
    fn svg_box(&self, _doc: &Document, _styles: &StyleEngine, _node: NodeId) -> Option<nw_layout::SvgBox> {
        None
    }
    fn offset_parent(&self, _doc: &Document, _node: NodeId) -> Option<NodeId> {
        None
    }
    fn offset_box(&self, _doc: &Document, _node: NodeId) -> Rect {
        Rect::default()
    }
    fn client_box(&self, _doc: &Document, _node: NodeId) -> Rect {
        Rect::default()
    }
    fn scroll_size(&self, _doc: &Document, _node: NodeId) -> (f32, f32) {
        (0.0, 0.0)
    }
    fn scroll_offset(&self, _doc: &Document, _node: NodeId) -> (f32, f32) {
        (0.0, 0.0)
    }
    /// The smallest and largest offsets on both axes that the user can scroll a node to, or
    /// scripts, which also move `overflow: hidden`.
    fn scroll_range(&self, _doc: &Document, _node: NodeId, _user: bool) -> ((f32, f32), (f32, f32)) {
        Default::default()
    }
    fn used(&self, _node: NodeId) -> Option<Used> {
        None
    }
    fn grid_tracks(&self, _node: NodeId, _columns: bool) -> Option<String> {
        None
    }
    /// Scroll offsets that bring `rect` into view; `align` is 0 for the start, 1 for the end.
    fn reveal(&self, _doc: &Document, _node: NodeId, _rect: Rect, _align: Option<f32>) -> Vec<(NodeId, f32, f32)> {
        vec![]
    }
    fn caret_rect(&self, _doc: &Document, _at: (NodeId, u32)) -> Option<Rect> {
        None
    }
    fn range_rects(&self, _doc: &Document, _start: (NodeId, u32), _end: (NodeId, u32)) -> Vec<Rect> {
        vec![]
    }
    /// The text position closest to a point.
    fn position_at(&self, _doc: &Document, _styles: &StyleEngine, _x: f32, _y: f32, _within: Option<NodeId>) -> Option<(NodeId, u32)> {
        None
    }
}
/// No geometry, for headless use.
pub struct NoLayout;
impl Layout for NoLayout {}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Align {
    Start,
    Center,
    End,
    Nearest,
}

pub struct State {
    pub layout: RefCell<Box<dyn Layout>>,
    pub media: Cell<MediaContext>,
    /// Geometry must be redone although the document did not change.
    pub stale: Cell<bool>,
    /// Counts layouts, to notice that something needs painting.
    pub epoch: Cell<u64>,
    /// Layout ran, so nodes without style are not rendered.
    pub laid_out: Cell<bool>,
    pub visible: Cell<bool>,
    pub focused: Cell<bool>,
    pub screen_position: Cell<(f64, f64)>,
    pub screen_size: Cell<(f64, f64)>,
    callbacks: RefCell<Vec<(u32, Value)>>,
    /// Those of this frame that are still to run.
    running: RefCell<VecDeque<(u32, Value)>>,
    next_id: Cell<u32>,
    queries: RefCell<Vec<Object>>,
    /// Nodes that scrolled since the last frame.
    scrolled: RefCell<Vec<NodeId>>,
    resized: Cell<bool>,
    /// Scripted animations are running.
    pub animating: Cell<bool>,
    /// Column to keep while moving the caret up and down: control, caret, x.
    pub goal: Cell<Option<(NodeId, u32, f32)>>,
}
impl State {
    pub fn new(layout: Box<dyn Layout>, media: MediaContext) -> State {
        State {
            layout: RefCell::new(layout),
            media: Cell::new(media),
            stale: Cell::new(true),
            epoch: Cell::new(0),
            laid_out: Cell::new(false),
            visible: Cell::new(true),
            focused: Cell::new(true),
            screen_position: Cell::default(),
            screen_size: Cell::new((1920.0, 1080.0)),
            callbacks: RefCell::default(),
            running: RefCell::default(),
            next_id: Cell::new(1),
            queries: RefCell::default(),
            scrolled: RefCell::default(),
            resized: Cell::new(false),
            animating: Cell::new(false),
            goal: Cell::default(),
        }
    }
    pub fn clear(&self) {
        self.callbacks.take();
        self.queries.take();
    }
}

// ---------------------------------------------------------------------------------------------
// Keeping up to date

impl Shared {
    /// A change outside the DOM affects styles.
    pub fn restyle_soon(&self) {
        self.view.stale.set(true);
        self.hooks.request_frame();
    }
    /// What media queries ask for. A frame is as large as the page around it says by now.
    pub fn media(&self) -> MediaContext {
        let own = self.view.media.get();
        let around = self.hooks.outer.as_ref().and_then(|o| o.s.upgrade()?.content_rect(o.element));
        let media = around.map_or(own, |r| MediaContext { width: r.w, height: r.h, ..own });
        self.set_media(media);
        media
    }
    pub fn fonts_changed(&self) {
        self.view.layout.borrow_mut().fonts_changed();
        self.restyle_soon();
    }
    pub fn update_styles(&self) {
        let media = self.media();
        let (mut doc, mut styles) = (self.doc_mut(), self.styles.borrow_mut());
        if self.view.stale.get() || styles.needs_update(&doc) {
            styles.update(&mut doc, &media);
        }
    }
    /// Whether the user or a script can focus the element now.
    pub fn can_focus(&self, id: NodeId) -> bool {
        if !crate::input::is_focusable(&self.doc(), id) || self.modal().is_some_and(|m| !self.doc().flat_ancestors(id).any(|n| n == m)) {
            return false;
        }
        self.update_styles();
        let styles = self.styles.borrow();
        styles.style_of(id).is_some_and(|s| s.layout.display != nw_dom::values::Display::None && s.inherited.visibility == nw_dom::values::Visibility::Visible)
    }
    /// Brings layout up to date if anything changed.
    pub fn update_layout(&self) {
        let media = self.media();
        let (mut doc, mut styles) = (self.doc_mut(), self.styles.borrow_mut());
        if self.view.stale.replace(false) {
            let root = doc.root();
            doc.mark_layout_dirty(root);
        }
        if styles.needs_update(&doc) || doc.needs_relayout() {
            let mut layout = self.view.layout.borrow_mut();
            self.view.epoch.set(self.view.epoch.get() + 1);
            layout.update(&mut doc, &mut styles, &media);
            self.view.laid_out.set(layout.works());
        }
    }
    /// Asks the current layout something.
    pub fn with_layout<T>(&self, f: impl FnOnce(&dyn Layout, &Document) -> T) -> T {
        self.update_layout();
        f(&**self.view.layout.borrow(), &self.doc())
    }

    pub fn svg_box(&self, id: NodeId) -> Option<nw_layout::SvgBox> {
        if !self.doc().element(id)?.is_svg() {
            return None;
        }
        self.update_layout();
        self.view.layout.borrow().svg_box(&self.doc(), &self.styles.borrow(), id)
    }
    /// `getClientRects`
    pub fn client_rects(&self, id: NodeId) -> Vec<Rect> {
        let boxed = self.with_layout(|l, doc| l.has_box(id).then(|| l.client_rects(doc, id)));
        boxed.unwrap_or_else(|| self.svg_box(id).map(|b| b.rect).into_iter().collect())
    }
    /// `getBoundingClientRect`
    pub fn bounding_rect(&self, id: NodeId) -> Rect {
        let boxed = self.with_layout(|l, doc| l.has_box(id).then(|| l.bounding_rect(doc, id)));
        boxed.or_else(|| self.svg_box(id).map(|b| b.rect)).unwrap_or_default()
    }

    pub fn hit_test(&self, x: f64, y: f64) -> Option<Hit> {
        self.update_layout();
        self.view.layout.borrow().hit_test(&self.doc(), &self.styles.borrow(), x as f32, y as f32)
    }
    pub fn position_at(&self, x: f64, y: f64, within: Option<NodeId>) -> Option<(NodeId, u32)> {
        self.update_layout();
        self.view.layout.borrow().position_at(&self.doc(), &self.styles.borrow(), x as f32, y as f32, within)
    }
}

/// `getComputedStyle(el)[name]`: the used value where CSSOM asks for it.
pub fn computed_value(s: &Rc<Shared>, id: NodeId, pseudo: Option<PseudoElement>, name: &str) -> String {
    s.update_styles();
    let side = |n: &str| ["top", "right", "bottom", "left"].iter().position(|x| *x == n);
    let sized = matches!(name, "width" | "height" | "transform" | "perspective-origin" | "transform-origin");
    let edge = name.strip_prefix("margin-").or(name.strip_prefix("padding-")).and_then(side);
    if pseudo.is_none()
        && let "grid-template-columns" | "grid-template-rows" = name
        && let Some(tracks) = s.with_layout(|l, _| l.grid_tracks(id, name.ends_with("columns")))
    {
        return tracks;
    }
    let used = if pseudo.is_none() && (sized || edge.is_some()) { s.with_layout(|l, _| l.used(id)) } else { None };
    let doc = s.doc();
    if !doc.is_connected(id) {
        return String::new();
    }
    let style = s.styles.borrow_mut().computed_style(&doc, id, pseudo);
    let value = nw_dom::get_resolved_value(&style, name, used.as_ref().map(|u| (u.width, u.height)));
    let Some(u) = used else { return value };
    let px = |v: f32| format!("{}px", nw_js::convert::number_to_string((v as f64 * 1000.0).round() / 1000.0));
    if let Some(i) = edge {
        // Layout also puts what is left of a line into the right margin, which is not wanted here.
        if value.ends_with("px") {
            return value;
        }
        return px(if name.starts_with("margin") { u.margin[i] } else { u.padding[i] });
    }
    if matches!(name, "width" | "height") && nw_dom::get_property_value(&style, "display") != "inline" {
        let border_box = nw_dom::get_property_value(&style, "box-sizing") == "border-box";
        let (size, a, b) = if name == "width" { (u.width, 1, 3) } else { (u.height, 0, 2) };
        let inner = if border_box { 0.0 } else { u.border[a] + u.border[b] + u.padding[a] + u.padding[b] };
        return px((size - inner).max(0.0));
    }
    value
}

// ---------------------------------------------------------------------------------------------
// Scrolling and carets

impl Shared {
    /// Scrolls a node, clamped to its content. `scroll` fires in the next frame.
    pub fn scroll_node(&self, id: NodeId, x: f32, y: f32) -> bool {
        let (old, new) = self.with_layout(|l, doc| {
            let range = l.scroll_range(doc, id, false);
            (l.scroll_offset(doc, id), (x.clamp(range.0.0, range.0.1), y.clamp(range.1.0, range.1.1)))
        });
        if old == new {
            return false;
        }
        self.doc_mut().set_scroll(id, new.0, new.1);
        self.scrolled(id);
        true
    }
    /// Notes that events are due in the next frame.
    pub fn scrolled(&self, id: NodeId) {
        let mut list = self.view.scrolled.borrow_mut();
        if !list.contains(&id) {
            list.push(id);
        }
        drop(list);
        self.hooks.request_frame();
    }
    pub fn page_scroll(&self) -> (f32, f32) {
        self.with_layout(|l, doc| doc.document_element().map_or((0.0, 0.0), |r| l.scroll_offset(doc, r)))
    }

    /// Scrolls the innermost box around `id` that can still move in that direction.
    pub fn scroll_chain(self: &Rc<Self>, id: NodeId, dx: f32, dy: f32) -> bool {
        let found = self.with_layout(|l, doc| {
            let room = |at: f32, range: (f32, f32), d: f32| d > 0.0 && at < range.1 - 0.5 || d < 0.0 && at > range.0 + 0.5;
            let styles = self.styles.borrow();
            for n in doc.flat_ancestors(id).filter(|&n| doc.node(n).is_element()) {
                let (range, at) = (l.scroll_range(doc, n, true), l.scroll_offset(doc, n));
                let (x, y) = (room(at.0, range.0, dx), room(at.1, range.1, dy));
                if x || y {
                    return Some((n, at.0 + if x { dx } else { 0.0 }, at.1 + if y { dy } else { 0.0 }));
                }
                let stop = |s: &nw_dom::ComputedStyle| {
                    let kept = if dy == 0.0 { s.misc.overscroll_x } else { s.misc.overscroll_y };
                    s.layout.overflow_y != Overflow::Visible && kept != OverscrollBehavior::Auto
                };
                if styles.style_of(n).is_some_and(|s| stop(s)) {
                    return None;
                }
            }
            None
        });
        let Some((n, x, y)) = found else { return false };
        self.stop_glide(n);
        let moved = self.scroll_node(n, x, y);
        self.snap_soon(n);
        moved
    }
    pub fn scroll_key(self: &Rc<Self>, focused: Option<NodeId>, k: &Key) -> bool {
        let page = self.view.media.get().height * 0.875;
        let (dx, dy) = match k.key.as_str() {
            "ArrowUp" => (0.0, -40.0),
            "ArrowDown" => (0.0, 40.0),
            "ArrowLeft" => (-40.0, 0.0),
            "ArrowRight" => (40.0, 0.0),
            "PageUp" => (0.0, -page),
            "PageDown" => (0.0, page),
            " " if k.modifiers.shift => (0.0, -page),
            " " => (0.0, page),
            "Home" => (0.0, -1e9),
            "End" => (0.0, 1e9),
            _ => return false,
        };
        let from = focused.or_else(|| self.doc().body());
        !k.modifiers.ctrl && !k.modifiers.alt && !k.modifiers.meta && from.is_some_and(|f| self.scroll_chain(f, dx, dy))
    }

    /// `scrollIntoView`
    pub fn scroll_to_node(&self, id: NodeId, block: Align, smooth: Option<bool>) {
        let align = match block {
            Align::Start => Some(0.0),
            Align::Center => Some(0.5),
            Align::End => Some(1.0),
            Align::Nearest => None,
        };
        let steps = self.with_layout(|l, doc| l.reveal(doc, id, l.bounding_rect(doc, id), align));
        for (n, x, y) in steps {
            self.scroll_to(n, x, y, smooth);
        }
    }

    /// Text offset in a control closest to a point.
    pub fn caret_at(&self, control: NodeId, x: f64, y: f64) -> Option<u32> {
        self.position_at(x, y, Some(control)).filter(|p| p.0 == control).map(|p| p.1)
    }
    /// The caret position one line up or down in a text control.
    pub fn caret_vertical(&self, id: NodeId, caret: u32, lines: f32) -> Option<u32> {
        let r = self.with_layout(|l, doc| l.caret_rect(doc, (id, caret)))?;
        let x = self.view.goal.get().filter(|g| (g.0, g.1) == (id, caret)).map_or(r.x, |g| g.2);
        let y = r.y + r.h * (0.5 + lines);
        let to = self.caret_at(id, x as f64, y as f64)?;
        // On the first and last line the closest position is on the same line.
        let to = if self.with_layout(|l, doc| l.caret_rect(doc, (id, to))).is_some_and(|t| (t.y - r.y).abs() < 1.0) {
            if lines < 0.0 { 0 } else { utf16_len(&self.doc().value(id)) as u32 }
        } else {
            to
        };
        self.view.goal.set(Some((id, to, x)));
        Some(to)
    }
    /// Scrolls so that the caret of a text control is visible.
    pub fn reveal_caret(&self, id: NodeId) {
        let caret = {
            let doc = self.doc();
            let Some(f) = doc.element(id).and_then(|e| e.form()) else { return };
            if f.selection_direction == nw_dom::SelectionDirection::Backward { f.selection_start } else { f.selection_end }
        };
        let steps = self.with_layout(|l, doc| l.caret_rect(doc, (id, caret)).map(|r| l.reveal(doc, id, r, None)).unwrap_or_default());
        for (n, x, y) in steps {
            self.scroll_node(n, x, y);
        }
    }
    /// Padding box in viewport coordinates.
    pub fn padding_box(&self, id: NodeId) -> Option<Rect> {
        self.with_layout(|l, doc| {
            let (r, c) = (l.bounding_rect(doc, id), l.client_box(doc, id));
            l.has_box(id).then(|| Rect::new(r.x + c.x, r.y + c.y, c.w, c.h))
        })
    }
}

// ---------------------------------------------------------------------------------------------
// Frames

impl Shared {
    /// Everything that happens once per frame before painting.
    pub fn frame(self: &Rc<Self>, ctx: &mut Context) {
        let now = nw_node::events::now(ctx);
        enter(ctx, |ctx| {
            self.before_callbacks(ctx, now);
            Ok(())
        });
        let g = Value::from(&ctx.global());
        self.view.running.replace(self.view.callbacks.take().into());
        loop {
            let next = self.view.running.borrow_mut().pop_front();
            let Some((_, f)) = next else { break };
            enter(ctx, |ctx| ctx.call(&f, &g, &[now.into()]));
        }
        enter(ctx, |ctx| {
            self.after_callbacks(ctx, now);
            Ok(())
        });
    }
    fn before_callbacks(self: &Rc<Self>, ctx: &mut Context, now: f64) {
        let g = ctx.global();
        if self.view.resized.take() {
            fire(ctx, &g, "UIEvent", "resize", EventInit::default(), &[("view", (&g).into())]);
        }
        self.glide(now);
        let scrolled = self.view.scrolled.take();
        for id in scrolled {
            if self.doc().get(id).is_none() {
                continue;
            }
            let root = self.doc().document_element() == Some(id);
            let target = if root { self.document() } else { self.wrap(id) };
            fire(ctx, &target, "Event", "scroll", EventInit { bubbles: root, ..Default::default() }, &[]);
            if self.is_gliding(id) {
                continue;
            }
            fire(ctx, &target, "Event", "scrollend", EventInit { bubbles: root, ..Default::default() }, &[]);
        }
        self.media_changed(ctx);
        self.animation_events(ctx, now);
        self.animate(ctx, now);
    }
    fn after_callbacks(self: &Rc<Self>, ctx: &mut Context, now: f64) {
        self.update_layout();
        crate::input::rehover(ctx, self);
        let focused = self.doc().focused();
        if focused.is_some_and(|id| !self.can_focus(id)) {
            // It was hidden or disabled.
            self.set_focus(ctx, None, false);
        }
        self.update_images(ctx);
        crate::observe::after_layout(self, ctx, now);
        self.update_layout();
        let more = !self.view.callbacks.borrow().is_empty() || self.styles.borrow().animations().running();
        if more {
            self.hooks.request_frame();
        }
    }

    fn animation_events(self: &Rc<Self>, ctx: &mut Context, now: f64) {
        self.styles.borrow_mut().tick(&mut self.doc_mut(), now / 1000.0);
        // Finished animations change styles, and only the update reports new ones.
        self.update_layout();
        let events = self.styles.borrow_mut().take_animation_events();
        for e in events {
            if self.doc().get(e.target.node).is_none() {
                continue;
            }
            let ty = e.kind.name();
            let (class, field) = if ty.starts_with("transition") { ("TransitionEvent", "propertyName") } else { ("AnimationEvent", "animationName") };
            let pseudo = e.target.pseudo.map_or(String::new(), |p| p.name());
            let fields = [(field, js_str(&e.name)), ("elapsedTime", (e.elapsed as f64).into()), ("pseudoElement", js_str(&pseudo))];
            let init = EventInit { bubbles: true, cancelable: false, composed: false };
            fire(ctx, &self.wrap(e.target.node), class, ty, init, &fields);
        }
    }

    /// The window was resized, moved to another screen, or changed color scheme.
    pub fn set_media(&self, media: MediaContext) {
        let old = self.view.media.replace(media);
        if old == media {
            return;
        }
        if (old.width, old.height, old.scale) != (media.width, media.height, media.scale) {
            self.view.resized.set(true);
        }
        self.restyle_soon();
    }
    /// Runs `f` with the page laid out for something else than the window, which scripts do not notice.
    pub fn with_media<T>(&self, media: MediaContext, css: &str, f: impl FnOnce(&dyn Layout, &Document) -> T) -> T {
        let sheet = nw_dom::stylesheet::StyleSheet::parse(css, nw_dom::stylesheet::Origin::Author);
        let sheet = self.styles.borrow_mut().add_sheet(sheet);
        let old = self.view.media.replace(media);
        self.view.stale.set(true);
        let result = self.with_layout(f);
        self.view.media.set(old);
        self.view.stale.set(true);
        // While transitions are still off, so that none leads back.
        self.update_layout();
        self.styles.borrow_mut().remove_sheet(sheet);
        self.restyle_soon();
        result
    }
    fn media_changed(&self, ctx: &mut Context) {
        let media = self.view.media.get();
        let queries = self.view.queries.borrow().clone();
        for o in queries {
            let Some(q) = o.host::<Query>() else { continue };
            let now = q.list.matches(&media);
            if q.matched.replace(now) != now {
                let fields = [("media", js_str(q.list.css_text())), ("matches", now.into())];
                fire(ctx, &o, "MediaQueryListEvent", "change", EventInit::default(), &fields);
            }
        }
    }
}

fn request_frame(ctx: &mut Context, _: &Value, args: &[Value]) -> R {
    if !args.at(0).is_callable() {
        return Err(ctx.type_error("The callback must be a function"));
    }
    let s = shared(ctx);
    let id = s.view.next_id.replace(s.view.next_id.get() + 1);
    s.view.callbacks.borrow_mut().push((id, args[0].clone()));
    s.hooks.request_frame();
    Ok(id.into())
}
fn cancel_frame(ctx: &mut Context, _: &Value, args: &[Value]) -> R {
    let id = u32_arg(ctx, args, 0)?;
    let view = &shared(ctx).view;
    view.callbacks.borrow_mut().retain(|c| c.0 != id);
    view.running.borrow_mut().retain(|c| c.0 != id);
    Ok(U)
}

/// Runs the callback in a later task with a generous deadline.
fn request_idle(ctx: &mut Context, _: &Value, args: &[Value]) -> R {
    let f = args.at(0).clone();
    if !f.is_callable() {
        return Err(ctx.type_error("The callback must be a function"));
    }
    let id = EventLoop::of(ctx).add_timer(Duration::from_millis(1), false, move |ctx| {
        let deadline = ctx.new_object();
        let end = nw_node::events::now(ctx) + 10.0;
        ctx.def(&deadline, "didTimeout", false, nw_js::ALL);
        let left = ctx.new_data_function(
            "timeRemaining",
            0,
            |ctx, _, _, d| Ok((d[0].as_f64().unwrap_or(0.0) - nw_node::events::now(ctx)).max(0.0).into()),
            vec![end.into()],
        );
        ctx.def(&deadline, "timeRemaining", left, nw_js::ALL);
        ctx.call(&f, &U, &[deadline.into()]).map(drop)
    });
    Ok((id as f64).into())
}
fn cancel_idle(ctx: &mut Context, _: &Value, args: &[Value]) -> R {
    let id = num(ctx, args.at(0))?;
    EventLoop::of(ctx).clear_timer(id as u64);
    Ok(U)
}

// ---------------------------------------------------------------------------------------------
// matchMedia

struct Query {
    list: MediaQueryList,
    matched: Cell<bool>,
}
impl Host for Query {}

fn match_media(ctx: &mut Context, _: &Value, args: &[Value]) -> R {
    let css = str_arg(ctx, args, 0)?;
    let s = shared(ctx);
    let list = MediaQueryList::parse(&css);
    let matched = Cell::new(list.matches(&s.media()));
    let o = ctx.new_host(Query { list, matched }, s.proto("MediaQueryList"));
    // Queries nobody listens to and nobody holds can go.
    let mut all = s.view.queries.take();
    all.retain(|q| q.ref_count() > 1 || has_listeners(ctx, q, "change"));
    all.push(o.clone());
    *s.view.queries.borrow_mut() = all;
    Ok(o.into())
}
fn this_query<'a>(ctx: &mut Context, this: &'a Value) -> nw_js::JsResult<&'a Query> {
    this.as_object().and_then(|o| o.host::<Query>()).ok_or_else(|| ctx.type_error("Illegal invocation"))
}

// ---------------------------------------------------------------------------------------------
// Geometry on elements

pub fn rect_object(ctx: &mut Context, s: &Shared, r: Rect) -> Value {
    let o = ctx.new_object_with_proto(Some(s.proto("DOMRect")));
    for (name, v) in [("x", r.x), ("y", r.y), ("width", r.w), ("height", r.h)] {
        ctx.def(&o, name, v as f64, nw_js::ALL);
    }
    o.into()
}
pub fn rect_list(ctx: &mut Context, s: &Shared, rects: Vec<Rect>) -> Value {
    let list = rects.into_iter().map(|r| rect_object(ctx, s, r)).collect();
    let a = ctx.new_array(list);
    ctx.method(&a, "item", 1, |ctx, this, args| {
        let i = u32_arg(ctx, args, 0)?;
        let v = ctx.get_v(this, i)?;
        Ok(if v.is_undefined() { Value::Null } else { v })
    });
    a.into()
}

/// `getBBox()`
pub fn svg_bbox(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let r = h.s.svg_box(h.id).map(|b| b.bbox).unwrap_or_default();
    Ok(rect_object(ctx, &h.s, r))
}

/// `elementFromPoint` and `elementsFromPoint`
pub fn from_point_mixin(ctx: &mut Context, proto: &Object) {
    fn hit(ctx: &mut Context, args: &[Value]) -> nw_js::JsResult<(Rc<Shared>, Option<NodeId>)> {
        let (x, y) = (num(ctx, args.at(0))?, num(ctx, args.at(1))?);
        let s = shared(ctx);
        let id = s.hit_test(x, y).map(|h| h.node);
        Ok((s, id))
    }
    methods(
        ctx,
        proto,
        &[
            ("elementFromPoint", 2, |ctx, _, args| {
                let (s, id) = hit(ctx, args)?;
                Ok(node_value(&s, id))
            }),
            ("elementsFromPoint", 2, |ctx, _, args| {
                let (s, id) = hit(ctx, args)?;
                let all: Vec<_> = {
                    let doc = s.doc();
                    id.map(|id| doc.ancestors_or_self(id).filter(|&n| doc.node(n).is_element()).collect()).unwrap_or_default()
                };
                let all = all.into_iter().map(|n| s.wrap(n).into()).collect();
                Ok(ctx.new_array(all).into())
            }),
        ],
    );
}

/// Rounds the way the integer attributes do.
fn whole(v: f32) -> Value {
    (v.round() as i32).into()
}
fn offset(ctx: &mut Context, this: &Value, f: fn(Rect) -> f32) -> R {
    let h = this_element(ctx, this)?;
    Ok(whole(f(h.s.with_layout(|l, doc| l.offset_box(doc, h.id)))))
}
fn client(ctx: &mut Context, this: &Value, f: fn(Rect) -> f32) -> R {
    let h = this_element(ctx, this)?;
    Ok(whole(f(h.s.with_layout(|l, doc| l.client_box(doc, h.id)))))
}
fn scroll_top(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    Ok((h.s.with_layout(|l, doc| l.scroll_offset(doc, h.id)).1 as f64).into())
}
fn scroll_left(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    Ok((h.s.with_layout(|l, doc| l.scroll_offset(doc, h.id)).0 as f64).into())
}

/// Target of `scrollTo(x, y)` or `scrollTo({top, left})`, given the current offset.
fn scroll_args(ctx: &mut Context, args: &[Value], now: (f32, f32), relative: bool) -> nw_js::JsResult<(f32, f32)> {
    let mut to = if relative { (0.0, 0.0) } else { now };
    if let Value::Object(_) = args.at(0) {
        for (key, slot) in [("left", &mut to.0), ("top", &mut to.1)] {
            let v = opt(ctx, &args[0], key)?;
            if !v.is_undefined() {
                *slot = num(ctx, &v)? as f32;
            }
        }
    } else if args.len() > 1 {
        to = (num(ctx, &args[0])? as f32, num(ctx, &args[1])? as f32);
    }
    Ok(if relative { (now.0 + to.0, now.1 + to.1) } else { to })
}
fn element_scroll(ctx: &mut Context, this: &Value, args: &[Value], relative: bool) -> R {
    let h = this_element(ctx, this)?;
    let now = h.s.with_layout(|l, doc| l.scroll_offset(doc, h.id));
    let to = scroll_args(ctx, args, now, relative)?;
    let smooth = behavior(ctx, args.at(0))?;
    h.s.scroll_to(h.id, to.0, to.1, smooth);
    Ok(U)
}
/// `behavior` in scroll options: smooth, or not, or as the style says.
fn behavior(ctx: &mut Context, options: &Value) -> nw_js::JsResult<Option<bool>> {
    if !matches!(options, Value::Object(_)) {
        return Ok(None);
    }
    Ok(match opt(ctx, options, "behavior")? {
        Value::Undefined => None,
        v => match string(ctx, &v)?.as_str() {
            "smooth" => Some(true),
            "instant" => Some(false),
            _ => None,
        },
    })
}
fn window_scroll(ctx: &mut Context, args: &[Value], relative: bool) -> R {
    let s = shared(ctx);
    let to = scroll_args(ctx, args, s.page_scroll(), relative)?;
    let smooth = behavior(ctx, args.at(0))?;
    let root = s.doc().document_element();
    if let Some(r) = root {
        s.scroll_to(r, to.0, to.1, smooth);
    }
    Ok(U)
}
fn scroll_into_view(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let align = match args.at(0) {
        v @ Value::Object(_) => match opt(ctx, v, "block")? {
            Value::Undefined => Align::Start,
            v => match string(ctx, &v)?.as_str() {
                "center" => Align::Center,
                "end" => Align::End,
                "nearest" => Align::Nearest,
                _ => Align::Start,
            },
        },
        v if v.is_undefined() || v.truthy() => Align::Start,
        _ => Align::End,
    };
    let smooth = behavior(ctx, args.at(0))?;
    h.s.scroll_to_node(h.id, align, smooth);
    Ok(U)
}
fn scroll_into_view_if_needed(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let hidden = !h.s.with_layout(|l, doc| l.reveal(doc, h.id, l.bounding_rect(doc, h.id), None)).is_empty();
    if hidden {
        let center = args.at(0).is_undefined() || args.at(0).truthy();
        h.s.scroll_to_node(h.id, if center { Align::Center } else { Align::Nearest }, None);
    }
    Ok(U)
}

pub fn setup(ctx: &mut Context, s: &Rc<Shared>) {
    let new: nw_js::function::NativeCtor = |ctx, args, nt| {
        let o = ctor_proto(ctx, nt).map(|p| ctx.new_object_with_proto(Some(p)))?;
        for (i, name) in ["x", "y", "width", "height"].into_iter().enumerate() {
            let v = if args.at(i).is_undefined() { 0.0 } else { num(ctx, &args[i])? };
            ctx.def(&o, name, v, nw_js::ALL);
        }
        Ok(o.into())
    };
    let base = class(ctx, "DOMRectReadOnly", None, 0, new);
    methods(
        ctx,
        &base.0,
        &[("fromRect", 0, |ctx, this, args| {
            let mut v = Vec::new();
            for name in ["x", "y", "width", "height"] {
                v.push(opt(ctx, args.at(0), name)?);
            }
            let Some(class) = this.as_object() else { return Err(ctx.type_error("Illegal invocation")) };
            ctx.construct(class, &v, None)
        })],
    );
    let rect = class(ctx, "DOMRect", Some((&base.0, &base.1)), 0, new);
    fn edge(ctx: &mut Context, this: &Value, at: &str, size: Option<&str>) -> R {
        let a = ctx.get_v(this, at)?.as_f64().unwrap_or(0.0);
        let Some(size) = size else { return Ok(a.into()) };
        Ok((a + ctx.get_v(this, size)?.as_f64().unwrap_or(0.0)).into())
    }
    getters(
        ctx,
        &base.1,
        &[
            ("left", |ctx, this, _| edge(ctx, this, "x", None)),
            ("top", |ctx, this, _| edge(ctx, this, "y", None)),
            ("right", |ctx, this, _| edge(ctx, this, "x", Some("width"))),
            ("bottom", |ctx, this, _| edge(ctx, this, "y", Some("height"))),
        ],
    );
    methods(
        ctx,
        &base.1,
        &[("toJSON", 0, |ctx, this, _| {
            let o = ctx.new_object();
            for name in ["x", "y", "width", "height", "top", "right", "bottom", "left"] {
                let v = ctx.get_v(this, name)?;
                ctx.put(&o, name, v)?;
            }
            Ok(o.into())
        })],
    );
    s.classes.borrow_mut().insert("DOMRect", rect.1);

    let target = event_target(ctx);
    let query = class(ctx, "MediaQueryList", Some((&target.0, &target.1)), 0, illegal);
    getters(
        ctx,
        &query.1,
        &[
            ("matches", |ctx, this, _| {
                let media = shared(ctx).media();
                Ok(this_query(ctx, this)?.list.matches(&media).into())
            }),
            ("media", |ctx, this, _| Ok(js_str(this_query(ctx, this)?.list.css_text()))),
        ],
    );
    methods(
        ctx,
        &query.1,
        &[
            ("addListener", 1, |ctx, this, args| ctx.invoke(this, "addEventListener", &[js_str("change"), args.at(0).clone()])),
            ("removeListener", 1, |ctx, this, args| ctx.invoke(this, "removeEventListener", &[js_str("change"), args.at(0).clone()])),
        ],
    );
    nw_node::events::define_handlers(ctx, &query.1, &["change"]);
    s.classes.borrow_mut().insert("MediaQueryList", query.1);

    let protos = s.protos.get().expect("classes are set up");
    let (element, html) = (protos.element.clone(), protos.html.clone());
    getters(
        ctx,
        &html,
        &[
            ("offsetLeft", |ctx, this, _| offset(ctx, this, |r| r.x)),
            ("offsetTop", |ctx, this, _| offset(ctx, this, |r| r.y)),
            ("offsetWidth", |ctx, this, _| offset(ctx, this, |r| r.w)),
            ("offsetHeight", |ctx, this, _| offset(ctx, this, |r| r.h)),
            ("offsetParent", |ctx, this, _| {
                let h = this_element(ctx, this)?;
                let p = h.s.with_layout(|l, doc| l.offset_parent(doc, h.id));
                Ok(node_value(&h.s, p))
            }),
        ],
    );
    getters(
        ctx,
        &element,
        &[
            ("clientLeft", |ctx, this, _| client(ctx, this, |r| r.x)),
            ("clientTop", |ctx, this, _| client(ctx, this, |r| r.y)),
            ("clientWidth", |ctx, this, _| client(ctx, this, |r| r.w)),
            ("clientHeight", |ctx, this, _| client(ctx, this, |r| r.h)),
            ("scrollWidth", |ctx, this, _| {
                let h = this_element(ctx, this)?;
                Ok(whole(h.s.with_layout(|l, doc| l.scroll_size(doc, h.id)).0))
            }),
            ("scrollHeight", |ctx, this, _| {
                let h = this_element(ctx, this)?;
                Ok(whole(h.s.with_layout(|l, doc| l.scroll_size(doc, h.id)).1))
            }),
        ],
    );
    accessors(
        ctx,
        &element,
        &[
            ("scrollTop", scroll_top, |ctx, this, args| {
                let (h, v) = (this_element(ctx, this)?, num(ctx, args.at(0))?);
                let now = h.s.with_layout(|l, doc| l.scroll_offset(doc, h.id));
                h.s.scroll_to(h.id, now.0, v as f32, None);
                Ok(U)
            }),
            ("scrollLeft", scroll_left, |ctx, this, args| {
                let (h, v) = (this_element(ctx, this)?, num(ctx, args.at(0))?);
                let now = h.s.with_layout(|l, doc| l.scroll_offset(doc, h.id));
                h.s.scroll_to(h.id, v as f32, now.1, None);
                Ok(U)
            }),
        ],
    );
    methods(
        ctx,
        &element,
        &[
            ("getBoundingClientRect", 0, |ctx, this, _| {
                let h = this_element(ctx, this)?;
                let r = h.s.bounding_rect(h.id);
                Ok(rect_object(ctx, &h.s, r))
            }),
            ("getClientRects", 0, |ctx, this, _| {
                let h = this_element(ctx, this)?;
                let r = h.s.client_rects(h.id);
                Ok(rect_list(ctx, &h.s, r))
            }),
            ("scroll", 0, |ctx, this, args| element_scroll(ctx, this, args, false)),
            ("scrollTo", 0, |ctx, this, args| element_scroll(ctx, this, args, false)),
            ("scrollBy", 0, |ctx, this, args| element_scroll(ctx, this, args, true)),
            ("scrollIntoView", 0, scroll_into_view),
            ("scrollIntoViewIfNeeded", 0, scroll_into_view_if_needed),
            ("checkVisibility", 0, |ctx, this, _| {
                let h = this_element(ctx, this)?;
                h.s.update_styles();
                let shown = h.s.styles.borrow().style_of(h.id).is_some();
                Ok(shown.into())
            }),
            ("setPointerCapture", 1, |ctx, this, _| {
                let h = this_element(ctx, this)?;
                h.s.input.capture.set(Some(h.id));
                Ok(U)
            }),
            ("releasePointerCapture", 1, |ctx, this, _| {
                let h = this_element(ctx, this)?;
                h.s.input.capture.set(None);
                Ok(U)
            }),
            ("hasPointerCapture", 1, |ctx, this, _| {
                let h = this_element(ctx, this)?;
                Ok((h.s.input.capture.get() == Some(h.id)).into())
            }),
        ],
    );

    let g = ctx.global();
    methods(
        ctx,
        &g,
        &[
            ("matchMedia", 1, match_media),
            ("requestAnimationFrame", 1, request_frame),
            ("cancelAnimationFrame", 1, cancel_frame),
            ("requestIdleCallback", 1, request_idle),
            ("cancelIdleCallback", 1, cancel_idle),
            ("scroll", 0, |ctx, _, args| window_scroll(ctx, args, false)),
            ("scrollTo", 0, |ctx, _, args| window_scroll(ctx, args, false)),
            ("scrollBy", 0, |ctx, _, args| window_scroll(ctx, args, true)),
        ],
    );
}

// ---------------------------------------------------------------------------------------------
// For the shell

impl Shared {
    /// Where the focused control or editor has its caret.
    pub fn caret(&self) -> Option<Rect> {
        let at = {
            let doc = self.doc();
            let id = doc.focused()?;
            if doc.element(id).is_some_and(crate::forms::is_text_control) {
                (id, crate::editing::selection(self, id).1)
            } else if crate::editing::is_editable(&doc, id) {
                self.selected_range()?.1
            } else {
                return None;
            }
        };
        self.view.layout.borrow().caret_rect(&self.doc(), at)
    }
    /// CSS cursor under the pointer.
    pub fn cursor(&self) -> String {
        if let Some(c) = self.drag_cursor() {
            return c.into();
        }
        let doc = self.doc();
        let Some(id) = doc.hovered() else { return "default".into() };
        let styles = self.styles.borrow();
        let Some(style) = styles.style_of(id) else { return "default".into() };
        match nw_dom::get_property_value(style, "cursor") {
            c if c == "auto" => if self.input.over_text.get() { "text" } else { "default" }.into(),
            c => c,
        }
    }
}
