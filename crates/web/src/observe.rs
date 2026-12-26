//! `MutationObserver`, `ResizeObserver` and `IntersectionObserver`.

use crate::bind::*;
use crate::shared::*;
use crate::view::rect_object;
use nw_dom::{MutationRecord, NodeId, QualName};
use nw_gfx::Rect;
use nw_js::heap::Tracer;
use nw_js::{Args, Context, Host, JsResult, Object, Value};
use nw_node::event_loop::report_uncaught;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// Observers with something to watch. They stay alive until `disconnect()`.
#[derive(Default)]
pub struct State {
    mutation: RefCell<Vec<Object>>,
    geometry: RefCell<Vec<Object>>,
    scheduled: Cell<bool>,
}
impl State {
    pub fn clear(&self) {
        self.mutation.take();
        self.geometry.take();
    }
}
fn activate(list: &RefCell<Vec<Object>>, o: &Object) {
    let mut list = list.borrow_mut();
    if !list.contains(o) {
        list.push(o.clone());
    }
}

// ---------------------------------------------------------------------------------------------
// MutationObserver

#[derive(Clone, Default)]
struct Watch {
    child_list: bool,
    attributes: bool,
    character_data: bool,
    subtree: bool,
    attribute_old: bool,
    data_old: bool,
    filter: Option<Vec<String>>,
    /// For a tree that was taken out of an observed one: only until the observers have been told.
    transient: bool,
}
struct Record {
    ty: &'static str,
    target: Object,
    added: Vec<Object>,
    removed: Vec<Object>,
    previous: Option<Object>,
    next: Option<Object>,
    attribute: Option<QualName>,
    old: Option<String>,
}
struct Mutations {
    callback: Value,
    targets: RefCell<Vec<(Object, Watch)>>,
    queue: RefCell<Vec<Record>>,
}
impl Host for Mutations {
    fn trace(&self, t: &mut Tracer) {
        t.value(&self.callback);
        self.targets.borrow().iter().for_each(|x| t.object(&x.0));
        for r in self.queue.borrow().iter() {
            t.object(&r.target);
            r.added.iter().chain(&r.removed).chain(&r.previous).chain(&r.next).for_each(|o| t.object(o));
        }
    }
    fn clear(&self) {
        let old = (self.targets.take(), self.queue.take());
        drop(old);
    }
}

/// Hands new mutations to the observers interested in them, and keeps ranges valid.
pub fn queue_mutations(s: &Rc<Shared>, ctx: &mut Context) {
    let records = s.doc_mut().take_mutations();
    if records.is_empty() {
        return;
    }
    crate::range::adjust(s, &records);
    if let Some(d) = s.devtools.get() {
        d.note(&records);
    }
    let observers = s.observers.mutation.borrow().clone();
    if observers.is_empty() {
        return;
    }
    let mut any = false;
    for r in &records {
        let (target, ty) = match r {
            MutationRecord::ChildList { target, .. } => (*target, "childList"),
            MutationRecord::Attributes { target, .. } => (*target, "attributes"),
            MutationRecord::CharacterData { target, .. } => (*target, "characterData"),
        };
        for o in &observers {
            let m = o.host::<Mutations>().expect("only observers are registered");
            let mut above = Vec::new();
            let (wanted, old) = {
                let doc = s.doc();
                let (mut wanted, mut keep_old) = (false, false);
                for (node, w) in m.targets.borrow().iter() {
                    let h = node.host::<NodeHost>().unwrap();
                    let id = h.id;
                    if !Rc::ptr_eq(&h.s, s) || id != target && !(w.subtree && doc.contains(id, target)) {
                        continue;
                    }
                    if w.subtree {
                        above.push(Watch { transient: true, ..w.clone() });
                    }
                    let (hit, old) = match r {
                        MutationRecord::ChildList { .. } => (w.child_list, false),
                        MutationRecord::CharacterData { .. } => (w.character_data, w.data_old),
                        MutationRecord::Attributes { name, .. } => {
                            let listed = w.filter.as_ref().is_none_or(|f| name.ns.is_empty() && f.iter().any(|f| **f == *name.local));
                            (w.attributes && listed, w.attribute_old)
                        }
                    };
                    wanted |= hit;
                    keep_old |= hit && old;
                }
                (wanted, keep_old)
            };
            let alive = |id: &NodeId| s.doc().get(*id).is_some();
            if let MutationRecord::ChildList { removed, .. } = r {
                for (id, w) in removed.iter().filter(|i| alive(i)).flat_map(|id| above.iter().map(move |w| (*id, w))) {
                    m.targets.borrow_mut().push((s.wrap(id), w.clone()));
                    any = true;
                }
            }
            if !wanted {
                continue;
            }
            any = true;
            let wrap = |ids: &[NodeId]| ids.iter().filter(|i| alive(i)).map(|&i| s.wrap(i)).collect::<Vec<_>>();
            let one = |id: &Option<NodeId>| id.filter(alive).map(|i| s.wrap(i));
            let mut record = Record {
                ty,
                target: s.wrap(target),
                added: vec![],
                removed: vec![],
                previous: None,
                next: None,
                attribute: None,
                old: None,
            };
            match r {
                MutationRecord::ChildList { added, removed, previous_sibling, next_sibling, .. } => {
                    (record.added, record.removed) = (wrap(added), wrap(removed));
                    (record.previous, record.next) = (one(previous_sibling), one(next_sibling));
                }
                MutationRecord::Attributes { name, old_value, .. } => {
                    record.attribute = Some(name.clone());
                    record.old = old_value.clone().filter(|_| old);
                }
                MutationRecord::CharacterData { old_value, .. } => record.old = old.then(|| old_value.clone()),
            }
            m.queue.borrow_mut().push(record);
        }
    }
    if any && !s.observers.scheduled.replace(true) {
        let s = s.clone();
        ctx.enqueue_job(move |ctx| {
            deliver(ctx, &s);
            Ok(())
        });
    }
}

fn deliver(ctx: &mut Context, s: &Rc<Shared>) {
    s.observers.scheduled.set(false);
    let observers = s.observers.mutation.borrow().clone();
    for o in observers {
        let m = o.host::<Mutations>().expect("only observers are registered");
        m.targets.borrow_mut().retain(|t| !t.1.transient);
        let records = take_records(ctx, m);
        if records.array_len() != Some(0)
            && let Err(e) = ctx.call(&m.callback, &(&o).into(), &[records.into(), (&o).into()])
        {
            report_uncaught(ctx, &e);
        }
    }
}
fn take_records(ctx: &mut Context, m: &Mutations) -> Object {
    let queue = m.queue.take();
    let opt = |o: Option<Object>| o.map_or(Value::Null, Value::Object);
    let list = queue
        .into_iter()
        .map(|r| {
            let s = &r.target.host::<NodeHost>().unwrap().s.clone();
            let o = ctx.new_object_with_proto(Some(s.proto("MutationRecord")));
            let ids = |v: Vec<Object>| v.iter().map(|o| node_of(&o.into()).unwrap().id).collect();
            let old = r.old.as_deref().map_or(Value::Null, js_str);
            let name = r.attribute.as_ref().map_or(Value::Null, |n| js_str(&n.local));
            let ns = r.attribute.as_ref().filter(|n| !n.ns.is_empty()).map_or(Value::Null, |n| js_str(&n.ns));
            let fields = [
                ("type", js_str(r.ty)),
                ("target", r.target.into()),
                ("addedNodes", crate::collection::fixed(s, ids(r.added)).into()),
                ("removedNodes", crate::collection::fixed(s, ids(r.removed)).into()),
                ("previousSibling", opt(r.previous)),
                ("nextSibling", opt(r.next)),
                ("attributeName", name),
                ("attributeNamespace", ns),
                ("oldValue", old),
            ];
            for (k, v) in fields {
                ctx.def(&o, k, v, nw_js::ALL);
            }
            o.into()
        })
        .collect();
    ctx.new_array(list)
}

fn this<'a, T: Host>(ctx: &mut Context, v: &'a Value) -> JsResult<&'a T> {
    v.as_object().and_then(|o| o.host::<T>()).ok_or_else(|| ctx.type_error("Illegal invocation"))
}

fn observe_mutations(ctx: &mut Context, v: &Value, args: &[Value]) -> R {
    let m: &Mutations = this(ctx, v)?;
    any_node_arg(ctx, args, 0)?;
    let o = args.at(1);
    let attributes = opt(ctx, o, "attributes")?;
    let data = opt(ctx, o, "characterData")?;
    let mut w = Watch {
        child_list: opt_bool(ctx, o, "childList")?,
        subtree: opt_bool(ctx, o, "subtree")?,
        attribute_old: opt_bool(ctx, o, "attributeOldValue")?,
        data_old: opt_bool(ctx, o, "characterDataOldValue")?,
        ..Default::default()
    };
    let filter = opt(ctx, o, "attributeFilter")?;
    if !filter.is_undefined() {
        let mut names = Vec::new();
        for v in ctx.iterate_to_vec(&filter)? {
            names.push(string(ctx, &v)?);
        }
        w.filter = Some(names);
    }
    // Asking for old values or names implies the kind of mutation.
    w.attributes = if attributes.is_undefined() { w.attribute_old || w.filter.is_some() } else { attributes.truthy() };
    w.character_data = if data.is_undefined() { w.data_old } else { data.truthy() };
    if !w.attributes && (w.attribute_old || w.filter.is_some()) || !w.character_data && w.data_old {
        return Err(ctx.type_error("The options object may not ask for details of mutations it rules out."));
    }
    if !w.child_list && !w.attributes && !w.character_data {
        return Err(ctx.type_error("The options object must set at least one of 'attributes', 'characterData', or 'childList' to true."));
    }
    // Scripts take the class from a frame and use it on their own page.
    let node = args[0].as_object().unwrap().clone();
    let s = node.host::<NodeHost>().unwrap().s.clone();
    let mut targets = m.targets.borrow_mut();
    targets.retain(|t| t.0 != node);
    targets.push((node, w));
    drop(targets);
    activate(&s.observers.mutation, v.as_object().unwrap());
    s.doc_mut().record_mutations(true);
    Ok(U)
}

// ---------------------------------------------------------------------------------------------
// ResizeObserver and IntersectionObserver

/// Target, whether to watch the border box, and the last size reported.
type SizeTarget = (Object, bool, Option<(f32, f32)>);
struct Sizes {
    callback: Value,
    targets: RefCell<Vec<SizeTarget>>,
}
impl Host for Sizes {
    fn trace(&self, t: &mut Tracer) {
        t.value(&self.callback);
        self.targets.borrow().iter().for_each(|x| t.object(&x.0));
    }
    fn clear(&self) {
        drop(self.targets.take());
    }
}

/// A margin in px or percent of the root.
#[derive(Clone, Copy, Default)]
struct Margin(f32, bool);
/// Target and the last threshold index and state reported.
type VisibleTarget = (Object, Option<(usize, bool)>);
struct Intersections {
    callback: Value,
    root: Option<Object>,
    margin: [Margin; 4],
    thresholds: Vec<f64>,
    targets: RefCell<Vec<VisibleTarget>>,
    queue: RefCell<Vec<Value>>,
}
impl Host for Intersections {
    fn trace(&self, t: &mut Tracer) {
        t.value(&self.callback);
        self.root.iter().for_each(|o| t.object(o));
        self.targets.borrow().iter().for_each(|x| t.object(&x.0));
        t.values(&self.queue.borrow());
    }
    fn clear(&self) {
        let old = (self.targets.take(), self.queue.take());
        drop(old);
    }
}

/// Reports changed sizes and intersections. Runs after layout in every frame.
pub fn after_layout(s: &Rc<Shared>, ctx: &mut Context, now: f64) {
    let all = s.observers.geometry.borrow().clone();
    if all.is_empty() {
        return;
    }
    // Callbacks may resize things again; a few rounds are enough for sane pages.
    for _ in 0..4 {
        let mut again = false;
        for o in &all {
            if let Some(r) = o.host::<Sizes>() {
                again |= report_sizes(s, ctx, o, r);
            }
        }
        if !again {
            break;
        }
    }
    for o in &all {
        if let Some(i) = o.host::<Intersections>() {
            report_intersections(s, ctx, o, i, now);
        }
    }
}

/// Whether an observed element is in this window. Each window reports its own ones.
fn lives_in(s: &Rc<Shared>, o: &Object) -> bool {
    o.host::<NodeHost>().is_some_and(|h| Rc::ptr_eq(&h.s, s))
}
/// The windows of the observed elements forget the observer.
fn retire(observer: &Value, targets: Vec<Object>) {
    for h in targets.iter().filter_map(|t| t.host::<NodeHost>()) {
        h.s.observers.geometry.borrow_mut().retain(|o| Some(o) != observer.as_object());
    }
}

fn report_sizes(s: &Rc<Shared>, ctx: &mut Context, o: &Object, r: &Sizes) -> bool {
    let mut entries = Vec::new();
    let targets: Vec<_> = r.targets.borrow().iter().filter(|t| lives_in(s, &t.0)).map(|t| (t.0.clone(), t.1, t.2)).collect();
    for (node, border, last) in targets {
        let id = node_of(&(&node).into()).unwrap().id;
        let u = s.with_layout(|l, _| l.used(id)).unwrap_or_default();
        let inner = |size: f32, a: usize, b: usize| (size - u.border[a] - u.border[b] - u.padding[a] - u.padding[b]).max(0.0);
        let content = Rect::new(u.padding[3], u.padding[0], inner(u.width, 1, 3), inner(u.height, 0, 2));
        let size = if border { (u.width, u.height) } else { (content.w, content.h) };
        // The first report comes even for nothing, unless the element is not rendered.
        if last == Some(size) || last.is_none() && size == (0.0, 0.0) && !s.doc().is_connected(id) {
            continue;
        }
        if let Some(t) = r.targets.borrow_mut().iter_mut().find(|t| t.0 == node) {
            t.2 = Some(size);
        }
        let entry = ctx.new_object();
        let box_size = |ctx: &mut Context, w: f32, h: f32| {
            let b = ctx.new_object();
            ctx.def(&b, "inlineSize", w as f64, nw_js::ALL);
            ctx.def(&b, "blockSize", h as f64, nw_js::ALL);
            Value::from(ctx.new_array(vec![b.into()]))
        };
        let scale = s.view.media.get().scale;
        let fields = [
            ("target", node.into()),
            ("contentRect", rect_object(ctx, s, content)),
            ("contentBoxSize", box_size(ctx, content.w, content.h)),
            ("borderBoxSize", box_size(ctx, u.width, u.height)),
            ("devicePixelContentBoxSize", box_size(ctx, (content.w * scale).round(), (content.h * scale).round())),
        ];
        for (k, v) in fields {
            ctx.def(&entry, k, v, nw_js::ALL);
        }
        entries.push(entry.into());
    }
    if entries.is_empty() {
        return false;
    }
    let list = ctx.new_array(entries);
    if let Err(e) = ctx.call(&r.callback, &o.into(), &[list.into(), o.into()]) {
        report_uncaught(ctx, &e);
    }
    true
}

fn intersect(a: Rect, b: Rect) -> Option<Rect> {
    let r = Rect::from_edges(a.x.max(b.x), a.y.max(b.y), a.right().min(b.right()), a.bottom().min(b.bottom()));
    (r.w >= 0.0 && r.h >= 0.0).then_some(r)
}

fn report_intersections(s: &Rc<Shared>, ctx: &mut Context, o: &Object, i: &Intersections, now: f64) {
    let targets: Vec<_> = i.targets.borrow().iter().filter(|t| lives_in(s, &t.0)).map(|t| (t.0.clone(), t.1)).collect();
    let root = i.root.as_ref().filter(|r| lives_in(s, r)).and_then(|r| r.host::<NodeHost>()).map(|h| h.id);
    let media = s.view.media.get();
    for (node, last) in targets {
        let id = node_of(&(&node).into()).unwrap().id;
        let (target, view, visible) = s.with_layout(|l, doc| {
            let scrolls = |n: NodeId| doc.element(n).is_some_and(|e| !e.is("body")) && Some(n) != doc.document_element();
            let clip_of = |n: NodeId| {
                let (r, c) = (l.bounding_rect(doc, n), l.client_box(doc, n));
                Rect::new(r.x + c.x, r.y + c.y, c.w, c.h)
            };
            let mut view = root.filter(|&r| scrolls(r)).map_or(Rect::new(0.0, 0.0, media.width, media.height), clip_of);
            let px = |m: Margin, of: f32| if m.1 { m.0 * of / 100.0 } else { m.0 };
            let [t, r, b, left] = i.margin;
            view = Rect::from_edges(view.x - px(left, view.w), view.y - px(t, view.h), view.right() + px(r, view.w), view.bottom() + px(b, view.h));
            let target = l.bounding_rect(doc, id);
            let inside = root.is_none_or(|r| doc.contains(r, id));
            let mut visible = if l.has_box(id) && inside { Some(target) } else { None };
            for n in doc.flat_ancestors(id).skip(1).take_while(|&n| Some(n) != root) {
                // Boxes that can scroll clip what is in them.
                let (size, c) = (l.scroll_size(doc, n), l.client_box(doc, n));
                if scrolls(n) && (l.scroll_range(doc, n, true) != Default::default() || size.0 > c.w && size.1 > c.h) {
                    visible = visible.and_then(|v| intersect(v, clip_of(n)));
                }
            }
            (target, view, visible.and_then(|v| intersect(v, view)))
        });
        let area = |r: Rect| r.w as f64 * r.h as f64;
        let ratio = match visible {
            Some(v) if area(target) > 0.0 => area(v) / area(target),
            Some(_) => 1.0,
            None => 0.0,
        };
        let index = i.thresholds.iter().position(|&t| t > ratio).unwrap_or(i.thresholds.len());
        let state = (index, visible.is_some());
        if last == Some(state) {
            continue;
        }
        if let Some(t) = i.targets.borrow_mut().iter_mut().find(|t| t.0 == node) {
            t.1 = Some(state);
        }
        let entry = ctx.new_object();
        let fields = [
            ("target", Value::from(node)),
            ("time", now.into()),
            ("isIntersecting", visible.is_some().into()),
            ("intersectionRatio", ratio.into()),
            ("boundingClientRect", rect_object(ctx, s, target)),
            ("intersectionRect", rect_object(ctx, s, visible.unwrap_or_default())),
            ("rootBounds", rect_object(ctx, s, view)),
        ];
        for (k, v) in fields {
            ctx.def(&entry, k, v, nw_js::ALL);
        }
        i.queue.borrow_mut().push(entry.into());
    }
    let queue = i.queue.take();
    if !queue.is_empty() {
        let list = ctx.new_array(queue);
        if let Err(e) = ctx.call(&i.callback, &o.into(), &[list.into(), o.into()]) {
            report_uncaught(ctx, &e);
        }
    }
}

fn callback_arg(ctx: &mut Context, args: &[Value]) -> R {
    if args.at(0).is_callable() { Ok(args[0].clone()) } else { Err(ctx.type_error("The callback provided as parameter 1 is not a function.")) }
}
fn margins(ctx: &mut Context, v: &Value) -> JsResult<[Margin; 4]> {
    if v.is_undefined() {
        return Ok(Default::default());
    }
    let text = string(ctx, v)?;
    let mut list = Vec::new();
    for p in text.split_ascii_whitespace() {
        let (n, percent) = match p.strip_suffix('%') {
            Some(n) => (n, true),
            None => (p.strip_suffix("px").unwrap_or(p), false),
        };
        match n.parse() {
            Ok(n) if percent || p.ends_with("px") || n == 0.0 => list.push(Margin(n, percent)),
            _ => return Err(exception(ctx, "SyntaxError", "rootMargin must be specified in pixels or percent.")),
        }
    }
    Ok(match list[..] {
        [] => Default::default(),
        [a] => [a; 4],
        [a, b] => [a, b, a, b],
        [a, b, c] => [a, b, c, b],
        [a, b, c, d, ..] => [a, b, c, d],
    })
}

pub fn setup(ctx: &mut Context, s: &Rc<Shared>) {
    let m = class(ctx, "MutationObserver", None, 1, |ctx, args, nt| {
        let proto = ctor_proto(ctx, nt)?;
        let callback = callback_arg(ctx, args)?;
        Ok(ctx.new_host(Mutations { callback, targets: Default::default(), queue: Default::default() }, proto).into())
    });
    methods(
        ctx,
        &m.1,
        &[
            ("observe", 1, observe_mutations),
            ("disconnect", 0, |ctx, v, _| {
                let m: &Mutations = this(ctx, v)?;
                let homes: Vec<_> = m.targets.borrow().iter().map(|t| t.0.host::<NodeHost>().unwrap().s.clone()).collect();
                m.clear();
                homes.iter().for_each(|s| s.observers.mutation.borrow_mut().retain(|o| Some(o) != v.as_object()));
                Ok(U)
            }),
            ("takeRecords", 0, |ctx, v, _| {
                let m: &Mutations = this(ctx, v)?;
                Ok(take_records(ctx, m).into())
            }),
        ],
    );
    let record = class(ctx, "MutationRecord", None, 0, illegal);
    s.classes.borrow_mut().insert("MutationRecord", record.1);

    let r = class(ctx, "ResizeObserver", None, 1, |ctx, args, nt| {
        let proto = ctor_proto(ctx, nt)?;
        let callback = callback_arg(ctx, args)?;
        Ok(ctx.new_host(Sizes { callback, targets: Default::default() }, proto).into())
    });
    methods(
        ctx,
        &r.1,
        &[
            ("observe", 1, |ctx, v, args| {
                let r: &Sizes = this(ctx, v)?;
                let h = this_element(ctx, args.at(0))?;
                let kind = opt(ctx, args.at(1), "box")?;
                let border = kind.as_str().is_some_and(|k| k.eq_str("border-box"));
                let mut targets = r.targets.borrow_mut();
                targets.retain(|t| Some(&t.0) != args[0].as_object());
                targets.push((args[0].as_object().unwrap().clone(), border, None));
                activate(&h.s.observers.geometry, v.as_object().unwrap());
                h.s.hooks.request_frame();
                Ok(U)
            }),
            ("unobserve", 1, |ctx, v, args| {
                this::<Sizes>(ctx, v)?.targets.borrow_mut().retain(|t| Some(&t.0) != args.at(0).as_object());
                Ok(U)
            }),
            ("disconnect", 0, |ctx, v, _| {
                let targets = this::<Sizes>(ctx, v)?.targets.take();
                retire(v, targets.into_iter().map(|t| t.0).collect());
                Ok(U)
            }),
        ],
    );

    let i = class(ctx, "IntersectionObserver", None, 1, |ctx, args, nt| {
        let proto = ctor_proto(ctx, nt)?;
        let callback = callback_arg(ctx, args)?;
        let root = opt(ctx, args.at(1), "root")?.as_object().cloned();
        let margin = opt(ctx, args.at(1), "rootMargin")?;
        let margin = margins(ctx, &margin)?;
        let mut thresholds = Vec::new();
        match opt(ctx, args.at(1), "threshold")? {
            Value::Undefined => thresholds.push(0.0),
            v @ Value::Object(_) => {
                for t in ctx.iterate_to_vec(&v)? {
                    thresholds.push(ctx.to_number(&t)?);
                }
            }
            v => thresholds.push(ctx.to_number(&v)?),
        }
        thresholds.sort_by(f64::total_cmp);
        let host = Intersections { callback, root, margin, thresholds, targets: Default::default(), queue: Default::default() };
        Ok(ctx.new_host(host, proto).into())
    });
    methods(
        ctx,
        &i.1,
        &[
            ("observe", 1, |ctx, v, args| {
                let i: &Intersections = this(ctx, v)?;
                let h = this_element(ctx, args.at(0))?;
                let node = args[0].as_object().unwrap();
                let mut targets = i.targets.borrow_mut();
                if !targets.iter().any(|t| t.0 == *node) {
                    targets.push((node.clone(), None));
                }
                activate(&h.s.observers.geometry, v.as_object().unwrap());
                h.s.hooks.request_frame();
                Ok(U)
            }),
            ("unobserve", 1, |ctx, v, args| {
                this::<Intersections>(ctx, v)?.targets.borrow_mut().retain(|t| Some(&t.0) != args.at(0).as_object());
                Ok(U)
            }),
            ("disconnect", 0, |ctx, v, _| {
                let i: &Intersections = this(ctx, v)?;
                drop(i.queue.take());
                retire(v, i.targets.take().into_iter().map(|t| t.0).collect());
                Ok(U)
            }),
            ("takeRecords", 0, |ctx, v, _| {
                let list = this::<Intersections>(ctx, v)?.queue.take();
                Ok(ctx.new_array(list).into())
            }),
        ],
    );
    getters(
        ctx,
        &i.1,
        &[
            ("root", |ctx, v, _| Ok(this::<Intersections>(ctx, v)?.root.clone().map_or(Value::Null, Value::Object))),
            ("thresholds", |ctx, v, _| {
                let list = this::<Intersections>(ctx, v)?.thresholds.iter().map(|&t| t.into()).collect();
                Ok(ctx.new_array(list).into())
            }),
        ],
    );
}
