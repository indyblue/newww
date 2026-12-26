//! `location` and `history`.

use crate::bind::*;
use crate::shared::*;
use crate::url::{Url, part};
use nw_js::{Args, Context, JsResult, Object, Value};
use nw_node::events::{EventInit, fire};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// One session history entry. All entries belong to the same page.
struct Entry {
    url: Url,
    state: Value,
}

pub struct Location {
    pub url: RefCell<Url>,
    entries: RefCell<Vec<Entry>>,
    index: Cell<usize>,
}

impl Location {
    pub fn new(url: Url) -> Location {
        let entries = RefCell::new(vec![Entry { url: url.clone(), state: Value::Null }]);
        Location { url: RefCell::new(url), entries, index: Cell::new(0) }
    }
    pub fn href(&self) -> String {
        self.url.borrow().href()
    }
    pub fn clear(&self) {
        self.entries.borrow_mut().clear();
    }
}

pub const PARTS: &[&str] = &["origin", "protocol", "username", "password", "host", "hostname", "port", "pathname", "search", "hash"];


impl Shared {
    /// Base for relative URLs: `<base href>` or the document URL.
    pub fn base_url(&self) -> String {
        let url = self.location.url.borrow();
        let doc = self.doc();
        let base = doc.head().and_then(|h| {
            doc.child_elements(h).find_map(|n| doc.element(n).filter(|e| e.is("base")).and_then(|e| e.attr("href")).map(str::to_owned))
        });
        base.and_then(|b| Url::parse(&b, Some(&url))).map_or_else(|| url.href(), |u| u.href())
    }
    /// Absolute form of a URL in the document; unchanged when it is invalid.
    pub fn resolve_url(&self, url: &str) -> String {
        Url::parse(&self.base_url(), None).and_then(|b| Url::parse(url, Some(&b))).map_or_else(|| url.to_owned(), |u| u.href())
    }

    /// Follows a link or an assignment to `location`. Fragments stay in the page, everything
    /// else is up to the shell.
    pub fn go_to(self: &Rc<Self>, ctx: &mut Context, url: &str, replace: bool) -> JsResult<()> {
        let absolute = self.resolve_url(url);
        let Some(new) = Url::parse(&absolute, None) else {
            return Err(exception(ctx, "SyntaxError", &format!("'{url}' is not a valid URL.")));
        };
        if new.scheme == "javascript" {
            let code = crate::url::percent_decode(&absolute["javascript:".len()..]);
            nw_node::event_loop::enter(ctx, |ctx| ctx.eval(&code, "javascript:").map(drop));
            return Ok(());
        }
        let old = self.location.url.borrow().clone();
        let page = |u: &Url| Url { fragment: None, ..u.clone() };
        let same_page = page(&new) == page(&old);
        if same_page && (url.contains('#') || new.fragment.is_some()) {
            if new != old {
                self.push_entry(new, Value::Null, replace);
                self.fragment_changed(ctx, &old);
            }
            return Ok(());
        }
        self.hooks.navigate(&crate::Navigation { url: absolute, target: String::new(), post_body: None });
        Ok(())
    }

    fn push_entry(&self, url: Url, state: Value, replace: bool) {
        *self.location.url.borrow_mut() = url.clone();
        let mut entries = self.location.entries.borrow_mut();
        let i = self.location.index.get();
        let old: Vec<Entry> = if replace {
            vec![std::mem::replace(&mut entries[i], Entry { url, state })]
        } else {
            let gone = entries.drain(i + 1..).collect();
            entries.push(Entry { url, state });
            self.location.index.set(i + 1);
            gone
        };
        drop(entries);
        drop(old);
    }

    /// `hashchange`, `:target` and scrolling after a fragment navigation.
    fn fragment_changed(self: &Rc<Self>, ctx: &mut Context, old: &Url) {
        self.apply_target(ctx);
        let new = self.location.href();
        let fields = [("oldURL", js_str(&old.href())), ("newURL", js_str(&new))];
        if old.fragment != self.location.url.borrow().fragment {
            nw_node::event_loop::EventLoop::of(ctx).add_timer(std::time::Duration::ZERO, false, move |ctx| {
                let g = ctx.global();
                fire(ctx, &g, "HashChangeEvent", "hashchange", EventInit::default(), &fields);
                Ok(())
            });
        }
    }
    /// Marks and scrolls to the element the URL fragment names.
    pub fn apply_target(self: &Rc<Self>, ctx: &mut Context) {
        let hash = self.location.url.borrow().fragment.clone().unwrap_or_default();
        let name = String::from_utf8_lossy(&crate::url::percent_decode(&hash)).into_owned();
        let target = if name.is_empty() { None } else { self.doc().get_element_by_id(&name) };
        let old = self.target.replace(target);
        let mut doc = self.doc_mut();
        for (id, on) in [(old, false), (target, true)] {
            if let Some(id) = id.filter(|&i| doc.get(i).is_some()) {
                doc.set_state(id, nw_dom::ElementState::TARGET, on);
            }
        }
        drop(doc);
        if let Some(t) = target {
            self.scroll_to_node(ctx, t, crate::view::Align::Start, crate::view::Align::Nearest);
        }
    }

    /// `history.go(delta)`: takes effect in a later task.
    pub fn history_go(self: &Rc<Self>, ctx: &mut Context, delta: i64) {
        if delta == 0 {
            self.hooks.navigate(&crate::Navigation { url: self.location.href(), target: String::new(), post_body: None });
            return;
        }
        let s = self.clone();
        nw_node::event_loop::EventLoop::of(ctx).add_timer(std::time::Duration::ZERO, false, move |ctx| {
            let i = s.location.index.get() as i64 + delta;
            let entry = usize::try_from(i).ok().and_then(|i| s.location.entries.borrow().get(i).map(|e| (e.url.clone(), e.state.clone())));
            let Some((url, state)) = entry else { return Ok(()) };
            s.location.index.set(i as usize);
            let old = s.location.url.replace(url);
            let g = ctx.global();
            fire(ctx, &g, "PopStateEvent", "popstate", EventInit::default(), &[("state", state)]);
            s.fragment_changed(ctx, &old);
            Ok(())
        });
    }
}

fn change_state(ctx: &mut Context, args: &[Value], replace: bool) -> R {
    let s = shared(ctx);
    let mut url = s.location.url.borrow().clone();
    if !args.at(2).is_nullish() {
        let text = string(ctx, &args[2])?;
        let new = Url::parse(&s.resolve_url(&text), None).filter(|n| n.origin() == url.origin() && n.scheme == url.scheme);
        match new {
            Some(n) => url = n,
            None => {
                return Err(exception(ctx, "SecurityError", &format!("A history state object with URL '{text}' cannot be created in this document.")));
            }
        }
    }
    let g = ctx.global();
    let state = match ctx.get(&g, "structuredClone")? {
        f if f.is_callable() => ctx.call(&f, &U, &[args.at(0).clone()])?,
        _ => args.at(0).clone(),
    };
    s.push_entry(url, state, replace);
    Ok(U)
}

fn location_ctor(ctx: &mut Context) -> Object {
    let c = class(ctx, "Location", None, 0, illegal);
    let o = ctx.new_object_with_proto(Some(c.1.clone()));
    for name in PARTS.iter().chain(&["href"]) {
        if matches!(*name, "username" | "password") {
            continue;
        }
        data_accessor(
            ctx,
            &o,
            name,
            |ctx, _, _, d| {
                let name = string(ctx, &d[0])?;
                Ok(js_str(&part(&shared(ctx).location.url.borrow(), &name)))
            },
            Some(|ctx, _, args, d| {
                let (name, v) = (string(ctx, &d[0])?, string(ctx, args.at(0))?);
                let s = shared(ctx);
                if name == "href" {
                    s.go_to(ctx, &v, false)?;
                    return Ok(U);
                }
                let mut u = s.location.url.borrow().clone();
                u.set(&name, &v);
                if u != *s.location.url.borrow() {
                    s.go_to(ctx, &u.href(), false)?;
                }
                Ok(U)
            }),
            vec![js_str(name)],
        );
    }
    methods(
        ctx,
        &o,
        &[
            ("assign", 1, |ctx, _, args| {
                let url = str_arg(ctx, args, 0)?;
                shared(ctx).go_to(ctx, &url, false)?;
                Ok(U)
            }),
            ("replace", 1, |ctx, _, args| {
                let url = str_arg(ctx, args, 0)?;
                shared(ctx).go_to(ctx, &url, true)?;
                Ok(U)
            }),
            ("reload", 0, |ctx, _, _| {
                shared(ctx).history_go(ctx, 0);
                Ok(U)
            }),
            ("toString", 0, |ctx, _, _| Ok(js_str(&shared(ctx).location.href()))),
        ],
    );
    o
}

pub fn setup(ctx: &mut Context) {
    let location = location_ctor(ctx);
    let g = ctx.global();
    data_accessor(
        ctx,
        &g,
        "location",
        |_, _, _, d| Ok(d[0].clone()),
        Some(|ctx, _, args, _| {
            let url = string(ctx, args.at(0))?;
            shared(ctx).go_to(ctx, &url, false)?;
            Ok(U)
        }),
        vec![location.into()],
    );
    let c = class(ctx, "History", None, 0, illegal);
    getters(
        ctx,
        &c.1,
        &[
            ("length", |ctx, _, _| Ok(shared(ctx).location.entries.borrow().len().into())),
            ("state", |ctx, _, _| {
                let s = shared(ctx);
                let entries = s.location.entries.borrow();
                Ok(entries.get(s.location.index.get()).map(|e| e.state.clone()).unwrap_or(Value::Null))
            }),
        ],
    );
    ctx.def(&c.1, "scrollRestoration", "auto", nw_js::ALL);
    methods(
        ctx,
        &c.1,
        &[
            ("pushState", 2, |ctx, _, args| change_state(ctx, args, false)),
            ("replaceState", 2, |ctx, _, args| change_state(ctx, args, true)),
            ("back", 0, |ctx, _, _| {
                shared(ctx).history_go(ctx, -1);
                Ok(U)
            }),
            ("forward", 0, |ctx, _, _| {
                shared(ctx).history_go(ctx, 1);
                Ok(U)
            }),
            ("go", 0, |ctx, _, args| {
                let n = num(ctx, args.at(0))?;
                shared(ctx).history_go(ctx, n as i64);
                Ok(U)
            }),
        ],
    );
    let history = ctx.new_object_with_proto(Some(c.1));
    ctx.def(&g, "history", history, nw_js::ALL);
}
