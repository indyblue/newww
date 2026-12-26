//! `<canvas>` with its 2D context, `Path2D`, `ImageData`, gradients and patterns.

use crate::bind::*;
use crate::shared::*;
use nw_dom::NodeId;
use nw_gfx::canvas::{image_pattern, parse_font};
use nw_gfx::{FontContext, Affine, BlendMode, Brush, Canvas2d, Color, FillRule, Gradient, GradientKind, Image, PathData, Pattern, RRect, Rect, Stop, TextAlign, TextBaseline, pt};
use nw_js::{Args, Context, Host, JsResult, Object, Value};
use nw_node::event_loop::EventLoop;
use rustc_hash::FxHashMap;
use std::cell::{Cell, OnceCell, RefCell, RefMut};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Larger canvases stay empty, as in browsers.
const MAX_PIXELS: u64 = 1 << 28;

/// What the getters return, saved along with the drawing state.
#[derive(Clone)]
struct Named {
    fill: Value,
    stroke: Value,
    font: String,
    filter: String,
}
impl Default for Named {
    fn default() -> Self {
        Named { fill: js_str("#000000"), stroke: js_str("#000000"), font: "10px sans-serif".into(), filter: "none".into() }
    }
}
/// What canvases need of their context, a page or a worker.
pub struct Kit {
    shared: FontContext,
    /// A worker gets its own copy when it draws text or anything else.
    fonts: OnceCell<FontContext>,
    protos: RefCell<FxHashMap<&'static str, Object>>,
}
impl Kit {
    fn of(ctx: &mut Context) -> JsResult<Rc<Kit>> {
        ctx.data::<Kit>().ok_or_else(|| ctx.type_error("The page is gone"))
    }
    fn fonts(&self) -> FontContext {
        self.fonts.get_or_init(|| self.shared.separate()).clone()
    }
}
/// For the start of a worker.
pub fn fonts_to_share(ctx: &Context) -> FontContext {
    ctx.data::<Kit>().map_or_else(FontContext::new, |k| k.shared.clone())
}
fn make<T: Host + 'static>(ctx: &mut Context, class: &str, host: T) -> R {
    let proto = Kit::of(ctx)?.protos.borrow().get(class).cloned();
    let proto = proto.unwrap_or_else(|| ctx.intr(nw_js::I::ObjectP));
    Ok(ctx.new_host(host, proto).into())
}

pub struct Context2d {
    /// The page, for a canvas element.
    s: Option<Rc<Shared>>,
    /// The element or `OffscreenCanvas`.
    canvas: Object,
    /// What `getContext` finds instead, if a script does not draw here itself: null, or the
    /// context for bitmaps.
    instead: Option<Value>,
    /// For an `OffscreenCanvas` that a page shows.
    watcher: Option<Watcher>,
    c: RefCell<Canvas2d>,
    named: RefCell<Named>,
    stack: RefCell<Vec<Named>>,
    /// Something was drawn since the page was painted.
    changed: Cell<bool>,
}
/// Gets called a moment after something was drawn, at most once per frame.
struct Watcher {
    event_loop: Rc<EventLoop>,
    call: Value,
    last: Cell<Option<Instant>>,
}
const FRAME: Duration = Duration::from_micros(16_667);
impl Host for Context2d {
    fn trace(&self, t: &mut nw_js::heap::Tracer) {
        t.object(&self.canvas);
        if let Some(v) = &self.instead {
            t.value(v);
        }
        if let Some(w) = &self.watcher {
            t.value(&w.call);
        }
        for n in std::iter::once(&*self.named.borrow()).chain(self.stack.borrow().iter()) {
            t.value(&n.fill);
            t.value(&n.stroke);
        }
    }
}
struct GradientHost(RefCell<Gradient>);
impl Host for GradientHost {}
struct PatternHost(RefCell<Pattern>);
impl Host for PatternHost {}
struct PathHost(RefCell<PathData>);
impl Host for PathHost {}

impl Context2d {
    fn new(ctx: &mut Context, canvas: &Object, s: Option<Rc<Shared>>, w: u32, h: u32) -> JsResult<Context2d> {
        Ok(Context2d {
            s,
            canvas: canvas.clone(),
            instead: None,
            watcher: None,
            c: RefCell::new(Canvas2d::new(w, h, Kit::of(ctx)?.fonts())),
            named: RefCell::default(),
            stack: RefCell::default(),
            changed: Cell::new(false),
        })
    }
    /// For drawing: the page needs painting afterwards.
    fn draw(&self) -> RefMut<'_, Canvas2d> {
        if !self.changed.replace(true) {
            if let Some(s) = &self.s {
                s.view.epoch.set(s.view.epoch.get() + 1);
                s.hooks.request_frame();
            }
            if let Some(w) = &self.watcher {
                let wait = w.last.get().map_or(Duration::ZERO, |t| FRAME.saturating_sub(t.elapsed()));
                w.last.set(Some(Instant::now() + wait));
                let f = w.call.clone();
                w.event_loop.add_timer(wait, false, move |ctx| ctx.call(&f, &U, &[]).map(drop));
            }
        }
        self.c.borrow_mut()
    }
    /// Gradients and patterns may have changed since they were assigned.
    fn use_brushes(&self) {
        let n = self.named.borrow();
        let mut c = self.c.borrow_mut();
        for (v, brush) in [(&n.fill, true), (&n.stroke, false)] {
            let Some(o) = v.as_object() else { continue };
            let b = if let Some(g) = o.host::<GradientHost>() {
                Brush::Gradient(Arc::new(g.0.borrow().clone()))
            } else if let Some(p) = o.host::<PatternHost>() {
                Brush::Pattern(Arc::new(p.0.borrow().clone()))
            } else {
                continue;
            };
            if brush { c.state.fill = b } else { c.state.stroke = b }
        }
    }
    /// The pixels, for painting the page.
    pub fn image(&self) -> Arc<Image> {
        self.changed.set(false);
        self.c.borrow_mut().image()
    }
    fn reset(&self) {
        let (w, h) = match &self.s {
            Some(s) => size(s, node_of(&(&self.canvas).into()).map(|h| h.id)),
            None => {
                let c = self.c.borrow();
                (c.width(), c.height())
            }
        };
        self.reset_to(w, h);
    }
    fn reset_to(&self, w: u32, h: u32) {
        self.draw().resize(w, h);
        *self.named.borrow_mut() = Named::default();
        self.stack.borrow_mut().clear();
    }
}

fn size(s: &Shared, id: Option<NodeId>) -> (u32, u32) {
    let get = |name: &str, default: u32| {
        let v = id.and_then(|id| s.attr(id, name)).and_then(|v| crate::reflect::parse_int(&v));
        v.and_then(|v| u32::try_from(v).ok()).unwrap_or(default)
    };
    let (w, h) = (get("width", 300), get("height", 150));
    if w as u64 * h as u64 > MAX_PIXELS { (0, 0) } else { (w, h) }
}

impl Shared {
    /// The 2D context of a canvas, if a script asked for it.
    pub fn context_2d(&self, id: NodeId) -> Option<Object> {
        self.existing(id)?.host::<NodeHost>()?.extra().context.clone()
    }
    /// Setting `width` or `height` clears the canvas, even to the same value.
    pub fn canvas_resized(&self, id: NodeId) {
        if let Some(o) = self.context_2d(id)
            && let Some(c) = o.host::<Context2d>()
        {
            c.reset();
        }
    }
}

fn this_2d<'a>(ctx: &mut Context, v: &'a Value) -> JsResult<&'a Context2d> {
    v.as_object().and_then(|o| o.host::<Context2d>()).ok_or_else(|| ctx.type_error("Illegal invocation"))
}
/// `N` numbers. None if one is not finite, which makes most calls do nothing.
fn nums<const N: usize>(ctx: &mut Context, args: &[Value]) -> JsResult<Option<[f32; N]>> {
    need(ctx, args, N)?;
    let mut out = [0.0; N];
    for (o, v) in out.iter_mut().zip(args) {
        *o = ctx.to_number(v)? as f32;
    }
    Ok(out.iter().all(|n| n.is_finite()).then_some(out))
}
/// The shortest number that stands for `v`, so that 0.1 comes back as 0.1.
fn wide(v: f32) -> f64 {
    v.to_string().parse().unwrap_or(v as f64)
}
fn affine([a, b, c, d, e, f]: [f32; 6]) -> Affine {
    Affine::new(a, b, c, d, e, f)
}
/// A matrix from six numbers, or an object like `DOMMatrix`.
fn matrix_arg(ctx: &mut Context, args: &[Value]) -> JsResult<Option<Affine>> {
    let Some(o) = args.at(0).as_object() else {
        return if args.is_empty() { Ok(Some(Affine::IDENTITY)) } else { Ok(nums::<6>(ctx, args)?.map(affine)) };
    };
    let mut m = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    for (i, name) in ["a", "b", "c", "d", "e", "f"].into_iter().enumerate() {
        let v = ctx.get(o, name)?;
        if !v.is_undefined() {
            m[i] = ctx.to_number(&v)? as f32;
        }
    }
    Ok(m.iter().all(|n| n.is_finite()).then(|| affine(m)))
}
fn rule_arg(ctx: &mut Context, v: &Value) -> JsResult<FillRule> {
    Ok(if !v.is_undefined() && string(ctx, v)? == "evenodd" { FillRule::EvenOdd } else { FillRule::NonZero })
}
fn path_arg(v: &Value) -> Option<&PathHost> {
    v.as_object()?.host::<PathHost>()
}
pub fn css_color(c: Color) -> String {
    if c.a == 255 { format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b) } else { format!("rgba({}, {}, {}, {})", c.r, c.g, c.b, (c.a as f64 / 255.0 * 1000.0).round() / 1000.0) }
}

/// Runs `f` on the current path of a context, or on a `Path2D`.
fn build<const N: usize>(ctx: &mut Context, this: &Value, args: &[Value], f: impl FnOnce(&mut PathData, [f32; N])) -> R {
    let Some(n) = nums::<N>(ctx, args)? else { return Ok(U) };
    if let Some(p) = path_arg(this) {
        f(&mut p.0.borrow_mut(), n);
    } else {
        f(this_2d(ctx, this)?.c.borrow_mut().path(), n);
    }
    Ok(U)
}
fn radius(ctx: &mut Context, r: f32) -> JsResult<()> {
    if r < 0.0 { Err(exception(ctx, "IndexSizeError", &format!("The radius provided ({r}) is negative."))) } else { Ok(()) }
}
const PATH: Methods = &[
    ("moveTo", 2, |ctx, this, a| build::<2>(ctx, this, a, |p, [x, y]| p.move_to(x, y))),
    ("lineTo", 2, |ctx, this, a| build::<2>(ctx, this, a, |p, [x, y]| p.line_to(x, y))),
    ("quadraticCurveTo", 4, |ctx, this, a| build::<4>(ctx, this, a, |p, [a, b, x, y]| p.quad_to(a, b, x, y))),
    ("bezierCurveTo", 6, |ctx, this, a| build::<6>(ctx, this, a, |p, [a, b, c, d, x, y]| p.cubic_to(a, b, c, d, x, y))),
    ("closePath", 0, |ctx, this, a| build::<0>(ctx, this, a, |p, _| p.close())),
    ("rect", 4, |ctx, this, a| build::<4>(ctx, this, a, |p, [x, y, w, h]| p.rect(x, y, w, h))),
    ("arc", 5, |ctx, this, a| {
        let ccw = a.at(5).truthy();
        if let Some([.., r, _, _]) = nums::<5>(ctx, a)? {
            radius(ctx, r)?;
        }
        build::<5>(ctx, this, a, |p, [x, y, r, from, to]| p.arc(x, y, r, from, to, ccw))
    }),
    ("ellipse", 7, |ctx, this, a| {
        let ccw = a.at(7).truthy();
        if let Some([_, _, rx, ry, ..]) = nums::<7>(ctx, a)? {
            radius(ctx, rx.min(ry))?;
        }
        build::<7>(ctx, this, a, |p, [x, y, rx, ry, turn, from, to]| p.ellipse(x, y, rx, ry, turn, from, to, ccw))
    }),
    ("arcTo", 5, |ctx, this, a| {
        if let Some([.., r]) = nums::<5>(ctx, a)? {
            radius(ctx, r)?;
        }
        build::<5>(ctx, this, a, |p, [x1, y1, x2, y2, r]| p.arc_to(x1, y1, x2, y2, r))
    }),
    ("roundRect", 4, |ctx, this, a| {
        let list = match a.at(4) {
            Value::Undefined => vec![],
            v if v.as_object().is_some_and(|o| o.array_len().is_some()) => ctx.iterate_to_vec(v)?,
            v => vec![v.clone()],
        };
        let mut r = Vec::new();
        for v in &list {
            let n = match v.as_object() {
                Some(o) => ctx.get(o, "x")?,
                None => v.clone(),
            };
            r.push(ctx.to_number(&n)? as f32);
        }
        if r.iter().any(|r| *r < 0.0) {
            return Err(ctx.range_error("Radius value is negative."));
        }
        let at = |i: usize| r.get(i).copied();
        // As in CSS: top left, top right, bottom right, bottom left.
        let tl = at(0).unwrap_or(0.0);
        let tr = at(1).unwrap_or(tl);
        let radii = [tl, tr, at(2).unwrap_or(tl), at(3).unwrap_or(tr)];
        build::<4>(ctx, this, a, |p, [x, y, w, h]| p.round_rect(&RRect::new(Rect::new(x, y, w, h), nw_gfx::Radii(radii.map(|r| (r, r))))))
    }),
];

/// `fill`, `stroke` and `clip` take an optional path before the rule.
fn painted(ctx: &mut Context, this: &Value, args: &[Value], what: u8) -> R {
    let c = this_2d(ctx, this)?;
    let path = path_arg(args.at(0));
    let rule = rule_arg(ctx, args.at(path.is_some() as usize))?;
    c.use_brushes();
    let path = match path {
        Some(p) => match p.0.borrow().finish() {
            Some(p) => Some(p),
            None => return Ok(U),
        },
        None => None,
    };
    let mut c = if what == 2 { c.c.borrow_mut() } else { c.draw() };
    match (what, path) {
        (0, None) => c.fill(rule),
        (0, Some(p)) => c.fill_path(&p, rule),
        (1, None) => c.stroke(),
        (1, Some(p)) => c.stroke_path(&p),
        (_, None) => c.clip(rule),
        (_, Some(p)) => c.clip_path(&p, rule),
    }
    Ok(U)
}
fn draw_rect(ctx: &mut Context, this: &Value, args: &[Value], f: fn(&mut Canvas2d, f32, f32, f32, f32)) -> R {
    let c = this_2d(ctx, this)?;
    if let Some([x, y, w, h]) = nums::<4>(ctx, args)? {
        c.use_brushes();
        f(&mut c.draw(), x, y, w, h);
    }
    Ok(U)
}
fn draw_text(ctx: &mut Context, this: &Value, args: &[Value], f: fn(&mut Canvas2d, &str, f32, f32, Option<f32>)) -> R {
    let c = this_2d(ctx, this)?;
    let text = str_arg(ctx, args, 0)?;
    let Some([x, y]) = nums::<2>(ctx, &args[1..])? else { return Ok(U) };
    let max = if args.at(3).is_undefined() { None } else { Some(ctx.to_number(&args[3])? as f32) };
    if max.is_none_or(|m| m > 0.0) {
        c.use_brushes();
        f(&mut c.draw(), &text, x, y, max);
    }
    Ok(U)
}
fn with_state(ctx: &mut Context, this: &Value, f: impl FnOnce(&mut Canvas2d)) -> R {
    f(&mut this_2d(ctx, this)?.c.borrow_mut());
    Ok(U)
}

/// An `ImageBitmap`; empty once closed.
struct Bitmap(RefCell<Option<Arc<Image>>>);
impl Host for Bitmap {}
pub fn new_bitmap(ctx: &mut Context, image: Arc<Image>) -> Value {
    make(ctx, "ImageBitmap", Bitmap(Some(image).into())).unwrap_or(Value::Null)
}
/// (number, number) as the size of a canvas
fn size_args(ctx: &mut Context, args: &[Value], i: usize) -> JsResult<(u32, u32)> {
    let (w, h) = (ctx.to_u32(args.at(i))?, ctx.to_u32(args.at(i + 1))?);
    Ok(if w as u64 * h as u64 > MAX_PIXELS { (0, 0) } else { (w, h) })
}
/// The native half of `js/bitmap.js`.
pub const BITMAP: Methods = &[
    // The class of contexts of an `OffscreenCanvas`.
    ("contextClass", 0, |ctx, _, _| {
        let c = context_class(ctx, "OffscreenCanvasRenderingContext2D")?;
        Ok(c.into())
    }),
    // (OffscreenCanvas, width, height, what to call when something was drawn)
    ("context", 4, |ctx, _, args| {
        let Some(o) = args.at(0).as_object() else { return illegal(ctx, &[], None) };
        let (w, h) = size_args(ctx, args, 1)?;
        let mut c = Context2d::new(ctx, o, None, w, h)?;
        if args.at(3).is_callable() {
            c.watcher = Some(Watcher { event_loop: EventLoop::of(ctx), call: args[3].clone(), last: Cell::default() });
        }
        make(ctx, "OffscreenCanvasRenderingContext2D", c)
    }),
    // (context, width, height)
    ("resize", 3, |ctx, _, args| {
        let (w, h) = size_args(ctx, args, 1)?;
        this_2d(ctx, args.at(0))?.reset_to(w, h);
        Ok(U)
    }),
    // (context, type, quality) -> [bytes, type]
    ("encode", 3, |ctx, _, args| {
        let write = encoder(ctx, &args[1..])?;
        let (bytes, ty) = write(this_2d(ctx, args.at(0))?.c.borrow_mut().finished());
        let bytes = nw_node::util::uint8_array(ctx, bytes);
        Ok(ctx.new_array(vec![bytes, js_str(ty)]).into())
    }),
    // (context, whether to empty it) -> ImageBitmap
    ("shot", 2, |ctx, _, args| {
        let c = this_2d(ctx, args.at(0))?;
        let image = c.image();
        if args.at(1).truthy() {
            c.draw().clear();
        }
        Ok(new_bitmap(ctx, image))
    }),
    // Lets something else than a script's 2D context fill a canvas element: (canvas, what
    // `getContext` finds from now on)
    ("occupy", 2, |ctx, _, args| {
        let h = this_element(ctx, args.at(0))?;
        if h.extra().context.is_some() {
            return Err(exception(ctx, "InvalidStateError", "The canvas has a context already."));
        }
        let (w, height) = size(&h.s, Some(h.id));
        let mut c = Context2d::new(ctx, args[0].as_object().expect("an element"), Some(h.s.clone()), w, height)?;
        c.instead = Some(args.at(1).clone());
        let o = ctx.new_host(c, ctx.intr(nw_js::I::ObjectP));
        h.extra().context = Some(o);
        Ok(U)
    }),
    // (such a canvas, ImageBitmap)
    ("show", 2, |ctx, _, args| {
        let h = this_element(ctx, args.at(0))?;
        let Some((image, w, height)) = picture(ctx, args.at(1))? else { return Ok(U) };
        if let Some(c) = h.s.context_2d(h.id).as_ref().and_then(|o| o.host::<Context2d>()) {
            c.reset_to(image.w, image.h);
            let all = Rect::new(0.0, 0.0, w, height);
            c.draw().draw_image(&image, all, all);
        }
        Ok(U)
    }),
    // (width, height, bytes) -> ImageBitmap, after a clone
    ("received", 3, |ctx, _, args| {
        let (w, h) = size_args(ctx, args, 0)?;
        let data: Vec<u32> = nw_node::util::with_bytes(args.at(2), |b| b.as_chunks::<4>().0.iter().map(|p| u32::from_ne_bytes(*p)).collect()).unwrap_or_default();
        if data.len() as u64 != w as u64 * h as u64 {
            return Err(ctx.type_error("Not a picture"));
        }
        Ok(new_bitmap(ctx, Arc::new(Image::from_premul(w, h, data))))
    }),
    ("bitmap", 1, |ctx, _, args| {
        let found = picture(ctx, args.at(0))?;
        Ok(found.map_or(Value::Null, |(image, ..)| new_bitmap(ctx, image)))
    }),
    // (ArrayBuffer, callback) calls back with an ImageBitmap or null.
    ("decode", 2, |ctx, _, args| {
        let bytes = nw_node::util::with_bytes(args.at(0), <[u8]>::to_vec).unwrap_or_default();
        let done = args.at(1).clone();
        nw_node::event_loop::EventLoop::of(ctx).spawn_blocking(
            move || nw_gfx::image::decode(&bytes).ok(),
            move |ctx, image| {
                let v = image.map_or(Value::Null, |i| new_bitmap(ctx, Arc::new(i)));
                if let Err(e) = ctx.call(&done, &U, &[v]) {
                    nw_node::event_loop::report_uncaught(ctx, &e);
                }
            },
        );
        Ok(U)
    }),
];

/// The pixels of something drawable: an image, or another canvas. None if it has none yet.
fn picture(ctx: &mut Context, v: &Value) -> JsResult<Option<(Arc<Image>, f32, f32)>> {
    if let Some(o) = v.as_object() {
        if let Some(b) = o.host::<Bitmap>() {
            let Some(i) = b.0.borrow().clone() else { return Err(exception(ctx, "InvalidStateError", "The image source is detached")) };
            let (w, h) = (i.w as f32, i.h as f32);
            return Ok(Some((i, w, h)));
        }
        if node_of(v).is_none() {
            // An `OffscreenCanvas` tells its context.
            let key = nw_js::PropKey::from(ctx.symbol_for("newww.pixels".into()));
            let inner = ctx.get(o, key)?;
            if let Some(c) = inner.as_object().and_then(|o| o.host::<Context2d>()) {
                let i = c.c.borrow_mut().image();
                return Ok((i.w > 0 && i.h > 0).then(|| (i.clone(), i.w as f32, i.h as f32)));
            }
        }
    }
    let Some(h) = node_of(v) else { return Err(ctx.type_error("The provided value is not of type 'CanvasImageSource'.")) };
    if let Some(o) = h.s.context_2d(h.id) {
        let image = o.host::<Context2d>().map(|c| c.c.borrow_mut().image());
        return Ok(image.filter(|i| i.w > 0 && i.h > 0).map(|i| (i.clone(), i.w as f32, i.h as f32)));
    }
    Ok(h.s.image_pixels(h.id))
}
fn draw_image(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let c = this_2d(ctx, this)?;
    need(ctx, args, 3)?;
    let Some((image, w, h)) = picture(ctx, &args[0])? else { return Ok(U) };
    let rest = &args[1..];
    // Source rectangles count in CSS pixels of the image, which may have more real ones.
    let k = (image.w as f32 / w, image.h as f32 / h);
    let all = Rect::new(0.0, 0.0, image.w as f32, image.h as f32);
    let places = match rest.len() {
        0..4 => nums::<2>(ctx, rest)?.map(|[x, y]| (all, Rect::new(x, y, w, h))),
        4..8 => nums::<4>(ctx, rest)?.map(|[x, y, w, h]| (all, Rect::new(x, y, w, h))),
        _ => nums::<8>(ctx, rest)?.map(|[sx, sy, sw, sh, x, y, w, h]| (Rect::new(sx * k.0, sy * k.1, sw * k.0, sh * k.1), Rect::new(x, y, w, h))),
    };
    if let Some((src, dst)) = places {
        c.draw().draw_image(&image, src, dst);
    }
    Ok(U)
}

fn gradient(ctx: &mut Context, kind: GradientKind) -> R {
    let g = Gradient { premultiplied: false, ..Gradient::new(kind, vec![]) };
    make(ctx, "CanvasGradient", GradientHost(RefCell::new(g)))
}
fn add_stop(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let Some(g) = this.as_object().and_then(|o| o.host::<GradientHost>()) else { return illegal(ctx, &[], None) };
    need(ctx, args, 2)?;
    let offset = ctx.to_number(&args[0])? as f32;
    let color = string(ctx, &args[1])?;
    if !(0.0..=1.0).contains(&offset) {
        return Err(exception(ctx, "IndexSizeError", &format!("The provided value ({offset}) is outside the range (0.0, 1.0).")));
    }
    let Some(color) = parse_color(&color) else {
        return Err(exception(ctx, "SyntaxError", &format!("The value provided ('{color}') could not be parsed as a color.")));
    };
    let mut g = g.0.borrow_mut();
    let at = g.stops.partition_point(|s| s.offset <= offset);
    g.stops.insert(at, Stop { offset, color });
    Ok(U)
}
pub fn parse_color(s: &str) -> Option<Color> {
    nw_gfx::svg::parse_color(s.trim())
}

fn style(ctx: &mut Context, this: &Value, fill: bool) -> R {
    let n = this_2d(ctx, this)?.named.borrow();
    Ok(if fill { n.fill.clone() } else { n.stroke.clone() })
}
fn set_style(ctx: &mut Context, this: &Value, args: &[Value], fill: bool) -> R {
    let c = this_2d(ctx, this)?;
    let v = args.at(0);
    let brush = v.as_object().is_some_and(|o| o.host::<GradientHost>().is_some() || o.host::<PatternHost>().is_some());
    let v = if brush {
        v.clone()
    } else {
        let Some(color) = parse_color(&string(ctx, v)?) else { return Ok(U) };
        let mut d = c.c.borrow_mut();
        *(if fill { &mut d.state.fill } else { &mut d.state.stroke }) = color.into();
        js_str(&css_color(color))
    };
    let mut n = c.named.borrow_mut();
    let old = std::mem::replace(if fill { &mut n.fill } else { &mut n.stroke }, v);
    drop(n);
    drop(old);
    Ok(U)
}

fn save(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let c = this_2d(ctx, this)?;
    c.c.borrow_mut().save();
    let n = c.named.borrow().clone();
    c.stack.borrow_mut().push(n);
    Ok(U)
}
fn restore(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let c = this_2d(ctx, this)?;
    c.c.borrow_mut().restore();
    let last = c.stack.borrow_mut().pop();
    if let Some(n) = last {
        let old = c.named.replace(n);
        drop(old);
    }
    Ok(U)
}

fn image_data(ctx: &mut Context, w: u32, h: u32, data: Object) -> R {
    let proto = Kit::of(ctx)?.protos.borrow().get("ImageData").cloned();
    let o = Object::new(nw_js::Kind::Ordinary, proto);
    ctx.def(&o, "width", w, nw_js::ENUMERABLE);
    ctx.def(&o, "height", h, nw_js::ENUMERABLE);
    ctx.def(&o, "data", data, nw_js::ENUMERABLE);
    ctx.def(&o, "colorSpace", js_str("srgb"), nw_js::ENUMERABLE);
    Ok(o.into())
}
fn clamped(ctx: &mut Context, bytes: Vec<u8>) -> Object {
    ctx.new_typed_array(nw_js::typed::ElemType::U8C, bytes)
}
/// Width and height of new pixels, which may be negative in calls.
fn pixel_size(ctx: &mut Context, w: &Value, h: &Value) -> JsResult<(i32, i32)> {
    let (w, h) = (ctx.to_i32(w)?, ctx.to_i32(h)?);
    if w == 0 || h == 0 {
        return Err(exception(ctx, "IndexSizeError", "The source width or height is 0."));
    }
    if w.unsigned_abs() as u64 * h.unsigned_abs() as u64 > MAX_PIXELS {
        return Err(ctx.range_error("Out of memory at ImageData creation"));
    }
    Ok((w, h))
}
fn new_image_data(ctx: &mut Context, args: &[Value], _: Option<&Object>) -> R {
    need(ctx, args, 2)?;
    if let Some(data) = args[0].as_object() {
        let len = nw_node::util::with_bytes(&args[0], <[u8]>::len).unwrap_or(0) as u64;
        let w = ctx.to_u32(&args[1])?;
        if len == 0 || w == 0 || !len.is_multiple_of(w as u64 * 4) {
            return Err(exception(ctx, "InvalidStateError", "The input data length is not a multiple of (4 * width)."));
        }
        return image_data(ctx, w, (len / (w as u64 * 4)) as u32, data.clone());
    }
    let (w, h) = pixel_size(ctx, &args[0], &args[1])?;
    let (w, h) = (w.unsigned_abs(), h.unsigned_abs());
    let data = clamped(ctx, vec![0; w as usize * h as usize * 4]);
    image_data(ctx, w, h, data)
}
fn put_image_data(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let c = this_2d(ctx, this)?;
    need(ctx, args, 3)?;
    let Some(o) = args[0].as_object() else { return Err(ctx.type_error("parameter 1 is not of type 'ImageData'.")) };
    let (w, data) = (ctx.get(o, "width")?, ctx.get(o, "data")?);
    let w = ctx.to_u32(&w)?;
    let mut n = [0i32; 6];
    for (n, v) in n.iter_mut().zip(&args[1..]) {
        *n = ctx.to_i32(v)?;
    }
    let [x, y, dx, dy, dw, dh] = n;
    let dirty = (args.len() >= 7).then(|| {
        let (x0, x1) = (dx.min(dx.saturating_add(dw)), dx.max(dx.saturating_add(dw)));
        let (y0, y1) = (dy.min(dy.saturating_add(dh)), dy.max(dy.saturating_add(dh)));
        nw_gfx::IRect::new(x0, y0, x1, y1)
    });
    nw_node::util::with_bytes(&data, |b| c.draw().put_image_data(b, w, x, y, dirty));
    Ok(U)
}

/// A string property of the state with a fixed set of values.
macro_rules! keyword {
    ($name:literal, $field:ident, $($text:literal => $value:expr),+) => {
        ($name, |ctx, this, _| {
            let c = this_2d(ctx, this)?.c.borrow();
            $(if c.state.$field == $value { return Ok(js_str($text)); })+
            Ok(js_str(""))
        }, |ctx, this, args| {
            let v = string(ctx, args.at(0))?;
            let mut c = this_2d(ctx, this)?.c.borrow_mut();
            match v.as_str() {
                $($text => c.state.$field = $value,)+
                _ => {}
            }
            Ok(U)
        })
    };
}
/// A number of the state. Values that do not pass the check are ignored.
macro_rules! number {
    ($name:literal, $($field:tt).+, $check:expr) => {
        ($name, |ctx, this, _| Ok(wide(this_2d(ctx, this)?.c.borrow().state.$($field).+).into()), |ctx, this, args| {
            let v = ctx.to_number(args.at(0))? as f32;
            let check: fn(f32) -> bool = $check;
            if v.is_finite() && check(v) {
                this_2d(ctx, this)?.c.borrow_mut().state.$($field).+ = v;
            }
            Ok(U)
        })
    };
}

const STATE: Accessors = &[
    ("fillStyle", |ctx, this, _| style(ctx, this, true), |ctx, this, args| set_style(ctx, this, args, true)),
    ("strokeStyle", |ctx, this, _| style(ctx, this, false), |ctx, this, args| set_style(ctx, this, args, false)),
    number!("lineWidth", line_width, |v| v > 0.0),
    number!("miterLimit", miter_limit, |v| v > 0.0),
    number!("lineDashOffset", dash_offset, |_| true),
    number!("globalAlpha", alpha, |v| (0.0..=1.0).contains(&v)),
    number!("shadowBlur", shadow_blur, |v| v >= 0.0),
    number!("shadowOffsetX", shadow_offset.0, |_| true),
    number!("shadowOffsetY", shadow_offset.1, |_| true),
    keyword!("lineCap", line_cap, "butt" => nw_gfx::LineCap::Butt, "round" => nw_gfx::LineCap::Round, "square" => nw_gfx::LineCap::Square),
    keyword!("lineJoin", line_join, "miter" => nw_gfx::LineJoin::Miter, "round" => nw_gfx::LineJoin::Round, "bevel" => nw_gfx::LineJoin::Bevel),
    keyword!("textAlign", align, "start" => TextAlign::Start, "end" => TextAlign::End, "left" => TextAlign::Left, "right" => TextAlign::Right, "center" => TextAlign::Center),
    keyword!("textBaseline", baseline, "alphabetic" => TextBaseline::Alphabetic, "top" => TextBaseline::Top, "hanging" => TextBaseline::Hanging, "middle" => TextBaseline::Middle, "ideographic" => TextBaseline::Ideographic, "bottom" => TextBaseline::Bottom),
    keyword!("direction", rtl, "ltr" => false, "rtl" => true),
    ("imageSmoothingEnabled", |ctx, this, _| Ok(this_2d(ctx, this)?.c.borrow().state.smoothing.into()), |ctx, this, args| {
        let on = args.at(0).truthy();
        with_state(ctx, this, |c| c.state.smoothing = on)
    }),
    ("shadowColor", |ctx, this, _| Ok(js_str(&css_color(this_2d(ctx, this)?.c.borrow().state.shadow_color))), |ctx, this, args| {
        let color = parse_color(&string(ctx, args.at(0))?);
        with_state(ctx, this, |c| c.state.shadow_color = color.unwrap_or(c.state.shadow_color))
    }),
    ("globalCompositeOperation", |ctx, this, _| {
        let blend = this_2d(ctx, this)?.c.borrow().state.blend;
        Ok(js_str(COMPOSITE.iter().find(|n| BlendMode::parse(n) == Some(blend)).unwrap_or(&"source-over")))
    }, |ctx, this, args| {
        let name = string(ctx, args.at(0))?;
        let known = COMPOSITE.contains(&name.as_str()).then(|| BlendMode::parse(&name)).flatten();
        with_state(ctx, this, |c| c.state.blend = known.unwrap_or(c.state.blend))
    }),
    ("font", |ctx, this, _| Ok(js_str(&this_2d(ctx, this)?.named.borrow().font)), |ctx, this, args| {
        let text = string(ctx, args.at(0))?;
        let c = this_2d(ctx, this)?;
        if let Some(f) = parse_font(&text) {
            c.c.borrow_mut().state.font = f;
            c.named.borrow_mut().font = text.trim().to_owned();
        }
        Ok(U)
    }),
    ("filter", |ctx, this, _| Ok(js_str(&this_2d(ctx, this)?.named.borrow().filter)), |ctx, this, args| {
        let text = string(ctx, args.at(0))?;
        let c = this_2d(ctx, this)?;
        let mut d = c.c.borrow_mut();
        if let Some(f) = nw_layout::parse_filter(&text, d.state.font.size) {
            d.state.filters = f;
            c.named.borrow_mut().filter = text;
        }
        Ok(U)
    }),
];
const COMPOSITE: &[&str] = &[
    "source-over", "source-in", "source-out", "source-atop", "destination-over", "destination-in", "destination-out", "destination-atop", "lighter",
    "copy", "xor", "multiply", "screen", "overlay", "darken", "lighten", "color-dodge", "color-burn", "hard-light", "soft-light", "difference",
    "exclusion", "hue", "saturation", "color", "luminosity",
];

const DRAWING: Methods = &[
    ("save", 0, save),
    ("restore", 0, restore),
    ("reset", 0, |ctx, this, _| {
        this_2d(ctx, this)?.reset();
        Ok(U)
    }),
    ("scale", 2, |ctx, this, a| nums::<2>(ctx, a)?.map_or(Ok(U), |[x, y]| with_state(ctx, this, |c| c.scale(x, y)))),
    ("rotate", 1, |ctx, this, a| nums::<1>(ctx, a)?.map_or(Ok(U), |[r]| with_state(ctx, this, |c| c.rotate(r)))),
    ("translate", 2, |ctx, this, a| nums::<2>(ctx, a)?.map_or(Ok(U), |[x, y]| with_state(ctx, this, |c| c.translate(x, y)))),
    ("transform", 6, |ctx, this, a| nums::<6>(ctx, a)?.map_or(Ok(U), |m| with_state(ctx, this, |c| c.transform(affine(m))))),
    ("setTransform", 0, |ctx, this, a| matrix_arg(ctx, a)?.map_or(Ok(U), |m| with_state(ctx, this, |c| c.set_transform(m)))),
    ("resetTransform", 0, |ctx, this, _| with_state(ctx, this, |c| c.set_transform(Affine::IDENTITY))),
    ("getTransform", 0, |ctx, this, _| {
        let m = this_2d(ctx, this)?.c.borrow().state.transform;
        let o = ctx.new_object();
        for (n, v) in [("a", m.a), ("b", m.b), ("c", m.c), ("d", m.d), ("e", m.e), ("f", m.f)] {
            ctx.def(&o, n, wide(v), nw_js::ALL);
        }
        ctx.def(&o, "isIdentity", m == Affine::IDENTITY, nw_js::ENUMERABLE);
        ctx.def(&o, "is2D", true, nw_js::ENUMERABLE);
        Ok(o.into())
    }),
    ("beginPath", 0, |ctx, this, _| with_state(ctx, this, Canvas2d::begin_path)),
    ("fill", 0, |ctx, this, args| painted(ctx, this, args, 0)),
    ("stroke", 0, |ctx, this, args| painted(ctx, this, args, 1)),
    ("clip", 0, |ctx, this, args| painted(ctx, this, args, 2)),
    ("isPointInPath", 2, |ctx, this, args| {
        let path = path_arg(args.at(0));
        let rest = &args[(path.is_some() as usize).min(args.len())..];
        let Some([x, y]) = nums::<2>(ctx, rest)? else { return Ok(false.into()) };
        let rule = rule_arg(ctx, rest.at(2))?;
        let p = path.map(|p| p.0.borrow().finish());
        let c = this_2d(ctx, this)?.c.borrow();
        Ok(match &p {
            Some(None) => false,
            Some(Some(p)) => c.is_point_in_path(Some(p), x, y, rule),
            None => c.is_point_in_path(None, x, y, rule),
        }
        .into())
    }),
    ("isPointInStroke", 2, |ctx, this, args| {
        let path = path_arg(args.at(0));
        let rest = &args[(path.is_some() as usize).min(args.len())..];
        let Some([x, y]) = nums::<2>(ctx, rest)? else { return Ok(false.into()) };
        let p = path.map(|p| p.0.borrow().finish());
        let c = this_2d(ctx, this)?.c.borrow();
        Ok(match &p {
            Some(None) => false,
            Some(Some(p)) => c.is_point_in_stroke(Some(p), x, y),
            None => c.is_point_in_stroke(None, x, y),
        }
        .into())
    }),
    ("fillRect", 4, |ctx, this, args| draw_rect(ctx, this, args, Canvas2d::fill_rect)),
    ("strokeRect", 4, |ctx, this, args| draw_rect(ctx, this, args, Canvas2d::stroke_rect)),
    ("clearRect", 4, |ctx, this, args| draw_rect(ctx, this, args, Canvas2d::clear_rect)),
    ("fillText", 3, |ctx, this, args| draw_text(ctx, this, args, Canvas2d::fill_text)),
    ("strokeText", 3, |ctx, this, args| draw_text(ctx, this, args, Canvas2d::stroke_text)),
    ("measureText", 1, |ctx, this, args| {
        let text = str_arg(ctx, args, 0)?;
        let m = this_2d(ctx, this)?.c.borrow().measure_text(&text);
        let o = ctx.new_object();
        for (n, v) in [
            ("width", m.width),
            ("actualBoundingBoxLeft", m.left),
            ("actualBoundingBoxRight", m.right),
            ("actualBoundingBoxAscent", m.ascent),
            ("actualBoundingBoxDescent", m.descent),
            ("fontBoundingBoxAscent", m.font_ascent),
            ("fontBoundingBoxDescent", m.font_descent),
        ] {
            ctx.def(&o, n, wide(v), nw_js::ENUMERABLE);
        }
        Ok(o.into())
    }),
    ("drawImage", 3, draw_image),
    ("createLinearGradient", 4, |ctx, _, args| match nums::<4>(ctx, args)? {
        Some([x0, y0, x1, y1]) => gradient(ctx, GradientKind::Linear { p0: pt(x0, y0), p1: pt(x1, y1) }),
        None => Err(ctx.type_error("The provided double value is non-finite.")),
    }),
    ("createRadialGradient", 6, |ctx, _, args| match nums::<6>(ctx, args)? {
        Some([x0, y0, r0, x1, y1, r1]) => {
            radius(ctx, r0.min(r1))?;
            gradient(ctx, GradientKind::Radial { c0: pt(x0, y0), r0, c1: pt(x1, y1), r1 })
        }
        None => Err(ctx.type_error("The provided double value is non-finite.")),
    }),
    ("createConicGradient", 3, |ctx, _, args| match nums::<3>(ctx, args)? {
        // Canvas counts from the right, the renderer from the top.
        Some([start, x, y]) => gradient(ctx, GradientKind::Conic { center: pt(x, y), start: start + std::f32::consts::FRAC_PI_2 }),
        None => Err(ctx.type_error("The provided double value is non-finite.")),
    }),
    ("createPattern", 2, |ctx, _, args| {
        need(ctx, args, 2)?;
        let repeat = string_or_empty(ctx, &args[1])?;
        let Some((image, ..)) = picture(ctx, &args[0])? else { return Ok(Value::Null) };
        let Some(p) = image_pattern(image, &repeat) else {
            return Err(exception(ctx, "SyntaxError", &format!("The provided type ('{repeat}') is not one of 'repeat', 'no-repeat', 'repeat-x', or 'repeat-y'.")));
        };
        make(ctx, "CanvasPattern", PatternHost(RefCell::new(p)))
    }),
    ("createImageData", 1, |ctx, _, args| {
        let (w, h) = match args.at(0).as_object() {
            Some(o) => (ctx.get(o, "width")?, ctx.get(o, "height")?),
            None => (args.at(0).clone(), args.at(1).clone()),
        };
        new_image_data(ctx, &[w, h], None)
    }),
    ("getImageData", 4, |ctx, this, args| {
        need(ctx, args, 4)?;
        let (x, y) = (ctx.to_i32(&args[0])?, ctx.to_i32(&args[1])?);
        let (w, h) = pixel_size(ctx, &args[2], &args[3])?;
        // Negative sizes extend to the left and up.
        let (x, y) = (if w < 0 { x.saturating_add(w) } else { x }, if h < 0 { y.saturating_add(h) } else { y });
        let (w, h) = (w.unsigned_abs(), h.unsigned_abs());
        let bytes = this_2d(ctx, this)?.c.borrow_mut().get_image_data(x, y, w, h);
        let data = clamped(ctx, bytes);
        image_data(ctx, w, h, data)
    }),
    ("putImageData", 3, put_image_data),
    ("setLineDash", 1, |ctx, this, args| {
        let mut dash = Vec::new();
        for v in ctx.iterate_to_vec(args.at(0))? {
            dash.push(ctx.to_number(&v)? as f32);
        }
        if dash.iter().any(|d| !d.is_finite() || *d < 0.0) {
            return Ok(U);
        }
        if dash.len() % 2 == 1 {
            dash.extend_from_within(..);
        }
        with_state(ctx, this, |c| c.state.dash = dash)
    }),
    ("getLineDash", 0, |ctx, this, _| {
        let dash = this_2d(ctx, this)?.c.borrow().state.dash.iter().map(|d| wide(*d).into()).collect();
        Ok(ctx.new_array(dash).into())
    }),
    ("getContextAttributes", 0, |ctx, _, _| {
        let o = ctx.new_object();
        ctx.def(&o, "alpha", true, nw_js::ALL);
        Ok(o.into())
    }),
];

fn get_context(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let kind = str_arg(ctx, args, 0)?;
    let known = h.extra().context.clone();
    if let Some(o) = known {
        let Some(c) = o.host::<Context2d>() else { return Ok(Value::Null) };
        return match &c.instead {
            None => Ok(if kind == "2d" { o.into() } else { Value::Null }),
            Some(Value::Null) => Err(exception(ctx, "InvalidStateError", "The canvas belongs to an OffscreenCanvas.")),
            Some(v) => Ok(if kind == "2d" { Value::Null } else { v.clone() }),
        };
    }
    if kind == "bitmaprenderer" {
        let part = crate::script::part(ctx, "bitmap")?;
        return ctx.invoke(&part.into(), "renderer", std::slice::from_ref(this));
    }
    if kind != "2d" {
        return Ok(Value::Null);
    }
    let (w, height) = size(&h.s, Some(h.id));
    let c = Context2d::new(ctx, this.as_object().expect("an element"), Some(h.s.clone()), w, height)?;
    let o = make(ctx, "CanvasRenderingContext2D", c)?;
    h.extra().context = o.as_object().cloned();
    Ok(o)
}
type Encoder = Box<dyn Fn(&nw_gfx::Canvas) -> (Vec<u8>, &'static str)>;
/// Makes files of the asked type and quality: PNG unless JPEG is asked for.
fn encoder(ctx: &mut Context, args: &[Value]) -> JsResult<Encoder> {
    let jpeg = matches!(args.at(0), Value::String(t) if t.to_string().eq_ignore_ascii_case("image/jpeg"));
    let quality = if args.at(1).is_number() { ctx.to_number(args.at(1))? as f32 } else { 0.92 };
    let quality = if (0.0..=1.0).contains(&quality) { quality } else { 0.92 };
    Ok(Box::new(move |c| if jpeg { (c.to_jpeg(quality), "image/jpeg") } else { (c.to_png(), "image/png") }))
}
/// The canvas as a file, and its type. None if it is empty.
fn encode(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Option<(Vec<u8>, &'static str)>> {
    let write = encoder(ctx, args)?;
    let h = this_element(ctx, this)?;
    let (w, height) = size(&h.s, Some(h.id));
    if w == 0 || height == 0 {
        return Ok(None);
    }
    Ok(Some(match h.s.context_2d(h.id).as_ref().and_then(|o| o.host::<Context2d>()) {
        Some(c) => write(c.c.borrow_mut().finished()),
        None => write(&nw_gfx::Canvas::new(w, height)),
    }))
}

fn context_class(ctx: &mut Context, name: &'static str) -> JsResult<Object> {
    let c = class(ctx, name, None, 0, illegal);
    methods(ctx, &c.1, PATH);
    methods(ctx, &c.1, DRAWING);
    accessors(ctx, &c.1, STATE);
    getters(ctx, &c.1, &[("canvas", |ctx, this, _| Ok((&this_2d(ctx, this)?.canvas).into()))]);
    Kit::of(ctx)?.protos.borrow_mut().insert(name, c.1);
    Ok(c.0)
}

/// For a worker, with the fonts of the page.
pub fn setup_worker(ctx: &mut Context, fonts: FontContext) {
    install(ctx, Kit { shared: fonts, fonts: OnceCell::new(), protos: RefCell::default() });
}
/// The classes that pages and workers have.
fn install(ctx: &mut Context, kit: Kit) {
    let kit = Rc::new(kit);
    ctx.set_data(kit.clone());
    let path = class(ctx, "Path2D", None, 0, |ctx, args, nt| {
        let proto = ctor_proto(ctx, nt)?;
        let data = match args.at(0) {
            Value::Undefined => PathData::new(),
            v => match path_arg(v) {
                Some(p) => p.0.borrow().clone(),
                None => PathData::from_svg(&string(ctx, v)?),
            },
        };
        Ok(ctx.new_host(PathHost(RefCell::new(data)), proto).into())
    });
    methods(ctx, &path.1, PATH);
    methods(
        ctx,
        &path.1,
        &[("addPath", 1, |ctx, this, args| {
            let (Some(to), Some(from)) = (path_arg(this), path_arg(args.at(0))) else {
                return Err(ctx.type_error("parameter 1 is not of type 'Path2D'."));
            };
            let m = if args.at(1).is_undefined() { Some(Affine::IDENTITY) } else { matrix_arg(ctx, &args[1..])? };
            let added = from.0.borrow().finish();
            if let (Some(p), Some(m)) = (added, m) {
                let mut to = to.0.borrow_mut();
                to.transform = m;
                to.add_path(&p);
                to.transform = Affine::IDENTITY;
            }
            Ok(U)
        })],
    );

    let gradient = class(ctx, "CanvasGradient", None, 0, illegal);
    methods(ctx, &gradient.1, &[("addColorStop", 2, add_stop)]);
    let pattern = class(ctx, "CanvasPattern", None, 0, illegal);
    methods(
        ctx,
        &pattern.1,
        &[("setTransform", 0, |ctx, this, args| {
            let Some(p) = this.as_object().and_then(|o| o.host::<PatternHost>()) else { return illegal(ctx, &[], None) };
            if let Some(m) = matrix_arg(ctx, args)? {
                p.0.borrow_mut().transform = m;
            }
            Ok(U)
        })],
    );
    let bitmap = class(ctx, "ImageBitmap", None, 0, illegal);
    fn side(ctx: &mut Context, this: &Value, f: fn(&Image) -> u32) -> R {
        let Some(b) = this.as_object().and_then(|o| o.host::<Bitmap>()) else { return Err(ctx.type_error("Illegal invocation")) };
        Ok(b.0.borrow().as_ref().map_or(0, |i| f(i)).into())
    }
    getters(ctx, &bitmap.1, &[("width", |ctx, this, _| side(ctx, this, |i| i.w)), ("height", |ctx, this, _| side(ctx, this, |i| i.h))]);
    methods(
        ctx,
        &bitmap.1,
        &[("close", 0, |_, this, _| {
            if let Some(b) = this.as_object().and_then(|o| o.host::<Bitmap>()) {
                b.0.take();
            }
            Ok(U)
        })],
    );
    let data = class(ctx, "ImageData", None, 2, new_image_data);
    let key = nw_js::PropKey::from(ctx.symbol_for("newww.clone".into()));
    let clone = ctx.new_function("clone", 1, |ctx, this, args| {
        let Some(b) = this.as_object().and_then(|o| o.host::<Bitmap>()) else { return illegal(ctx, &[], None) };
        let image = if args.at(0).truthy() { b.0.take() } else { b.0.borrow().clone() };
        let Some(i) = image else { return Err(exception(ctx, "DataCloneError", "The ImageBitmap is closed.")) };
        let bytes = nw_node::util::uint8_array(ctx, i.data.iter().flat_map(|p| p.to_ne_bytes()).collect());
        Ok(ctx.new_array(vec![js_str("bitmap"), js_str("image"), i.w.into(), i.h.into(), bytes]).into())
    });
    ctx.def(&bitmap.1, key.clone(), clone, nw_js::HIDDEN);
    let clone = ctx.new_function("clone", 1, |ctx, this, _| {
        let mut l = vec![js_str("bitmap"), js_str("data")];
        for name in ["data", "width", "height"] {
            l.push(ctx.get_v(this, name)?);
        }
        Ok(ctx.new_array(l).into())
    });
    ctx.def(&data.1, key, clone, nw_js::HIDDEN);
    {
        let mut classes = kit.protos.borrow_mut();
        classes.insert("CanvasGradient", gradient.1);
        classes.insert("CanvasPattern", pattern.1);
        classes.insert("ImageData", data.1);
        classes.insert("ImageBitmap", bitmap.1);
    }
}

pub fn setup(ctx: &mut Context, s: &Rc<Shared>) {
    let fonts = s.resources.fonts.clone();
    install(ctx, Kit { shared: fonts.clone(), fonts: fonts.into(), protos: RefCell::default() });
    let _ = context_class(ctx, "CanvasRenderingContext2D");

    let canvas = s.proto("HTMLCanvasElement");
    methods(
        ctx,
        &canvas,
        &[
            ("getContext", 1, get_context),
            ("toDataURL", 0, |ctx, this, args| {
                let file = encode(ctx, this, args)?;
                Ok(js_str(&file.map_or("data:,".into(), |(b, ty)| format!("data:{ty};base64,{}", nw_node::encoding::base64_encode(&b, false)))))
            }),
            ("toBlob", 1, |ctx, this, args| {
                let f = args.at(0).clone();
                if !f.is_callable() {
                    return Err(ctx.type_error("The callback provided as parameter 1 is not a function."));
                }
                let blob = match encode(ctx, this, args.get(1..).unwrap_or_default())? {
                    Some((bytes, ty)) => {
                        let g = ctx.global();
                        let class = ctx.get(&g, "Blob")?;
                        let Some(class) = class.as_object() else { return Ok(U) };
                        let options = ctx.new_object();
                        ctx.def(&options, "type", js_str(ty), nw_js::ALL);
                        let part = ctx.new_array_buffer(bytes);
                        let parts = ctx.new_array(vec![part.into()]);
                        ctx.construct(class, &[parts.into(), options.into()], None)?
                    }
                    None => Value::Null,
                };
                nw_node::event_loop::EventLoop::of(ctx).add_timer(std::time::Duration::ZERO, false, move |ctx| ctx.call(&f, &U, std::slice::from_ref(&blob)).map(drop));
                Ok(U)
            }),
        ],
    );
}
