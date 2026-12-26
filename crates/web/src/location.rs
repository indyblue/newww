//! `location` and `history`.

use crate::bind::*;
use crate::shared::*;
use crate::url::{Url, part};
use nw_dom::NodeId;
use nw_node::clone::Message;
use nw_js::{Args, Context, JsResult, Object, Value};
use nw_node::events::{EventInit, fire};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// One session history entry.
struct Entry {
    url: Url,
    /// Of entries that are not the current one.
    state: Option<Message>,
    /// Which loaded document it belongs to.
    document: u32,
    scroll: (f32, f32),
}
/// Where a page is in its session history.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Position {
    pub index: usize,
    pub length: usize,
    /// Counts loaded documents.
    pub document: u32,
    pub url: String,
}
/// The session history of a page, across the documents it shows.
#[derive(Default)]
pub struct Session {
    entries: RefCell<Vec<Entry>>,
    index: Cell<usize>,
    /// Counts loaded documents.
    document: Cell<u32>,
    /// An entry of another document to go to, for `Page::turn`.
    pub travel: Cell<Option<usize>>,
    /// Where `location.replace()` leads.
    replacing: RefCell<Option<String>>,
}
impl Session {
    pub fn len(&self) -> usize {
        self.entries.borrow().len()
    }
    fn at(&self, delta: i64) -> Option<usize> {
        usize::try_from(self.index.get() as i64 + delta).ok().filter(|&i| i < self.len())
    }
    pub fn can_go(&self, delta: i64) -> bool {
        self.at(delta).is_some()
    }
    pub fn url(&self, i: usize) -> Option<String> {
        self.entries.borrow().get(i).map(|e| e.url.href())
    }
    pub fn position(&self) -> Position {
        let (index, all) = (self.index.get(), self.entries.borrow());
        Position { index, length: all.len(), document: self.document.get(), url: all.get(index).map(|e| e.url.href()).unwrap_or_default() }
    }
    /// Forgets all entries but the current one.
    pub fn forget(&self) {
        let mut all = self.entries.borrow_mut();
        let i = self.index.replace(0);
        all.truncate(i + 1);
        let before = i.min(all.len());
        all.drain(..before);
    }
    /// A document was loaded, for a new entry or for the one at `entry`.
    pub fn loaded(&self, url: &Url, entry: Option<usize>) {
        let document = self.document.get() + 1;
        self.document.set(document);
        let mut all = self.entries.borrow_mut();
        let i = self.index.get();
        let replacing = self.replacing.take();
        if let Some(e) = entry.filter(|&e| e < all.len()) {
            // Entries that shared the document share the new one.
            let old = all[e].document;
            all.iter_mut().filter(|x| x.document == old).for_each(|x| x.document = document);
            self.index.set(e);
            return;
        }
        let new = Entry { url: url.clone(), state: None, document, scroll: (0.0, 0.0) };
        match all.get(i) {
            Some(e) if e.url != *url && e.url.scheme != "about" && replacing.is_none_or(|r| r != url.href()) => {
                all.truncate(i + 1);
                all.push(new);
                self.index.set(i + 1);
            }
            Some(_) => all[i] = new,
            None => all.push(new),
        }
    }
}

pub struct Location {
    pub url: RefCell<Url>,
    /// `history.state`
    state: RefCell<Value>,
    /// Forms about to be submitted.
    submissions: RefCell<Vec<crate::Navigation>>,
}

impl Location {
    pub fn new(url: Url) -> Location {
        Location { url: RefCell::new(url), state: RefCell::default(), submissions: RefCell::default() }
    }
    pub fn href(&self) -> String {
        self.url.borrow().href()
    }
    pub fn clear(&self) {
        self.state.take();
    }
}

pub const PARTS: &[&str] = &["origin", "protocol", "username", "password", "host", "hostname", "port", "pathname", "search", "hash"];


fn absolute(base: &str, url: &str) -> String {
    Url::parse(base, None).and_then(|b| Url::parse(url, Some(&b))).map_or_else(|| url.to_owned(), |u| u.href())
}
impl Shared {
    /// Whose cookies scripts see, for pages from the network.
    pub fn cookie_url(&self) -> Option<Url> {
        let url = self.location.url.borrow();
        if !self.origin.starts_with("http") {
            return None;
        }
        if url.scheme.starts_with("http") { Some(url.clone()) } else { Url::parse(&self.origin, None) }
    }
    /// Base for relative URLs: `<base href>` or the document URL.
    pub fn base_url(&self) -> String {
        let root = self.doc().root();
        self.base_of(root)
    }
    /// What relative URLs in a document start from.
    pub fn base_of(&self, document: NodeId) -> String {
        let doc = self.doc();
        let own = self.infos.borrow().get(&document).and_then(|d| d.url.as_deref().and_then(|u| Url::parse(u, None)));
        let page = self.location.url.borrow();
        // Documents without an address of their own use the one around them.
        let outer = self.hooks.outer.as_ref().filter(|_| own.is_none() && page.scheme == "about").and_then(|o| o.s.upgrade());
        let around = outer.and_then(|s| Url::parse(&s.base_url(), None));
        let url = own.as_ref().or(around.as_ref()).unwrap_or(&page);
        let head = doc.child_elements(document).next().and_then(|r| doc.child_elements(r).find(|&c| doc.element(c).is_some_and(|e| e.is("head"))));
        let base = head.and_then(|h| {
            doc.child_elements(h).find_map(|n| doc.element(n).filter(|e| e.is("base")).and_then(|e| e.attr("href")).map(str::to_owned))
        });
        let base = base.and_then(|b| Url::parse(&b, Some(url))).filter(|b| !matches!(b.scheme.as_str(), "data" | "javascript"));
        base.map_or_else(|| url.href(), |u| u.href())
    }
    /// Where a link or form leads: the first of its attributes that is there, else what `<base>` says.
    pub fn target_of(&self, own: [Option<String>; 2]) -> String {
        let doc = self.doc();
        let base = || doc.child_elements(doc.head()?).filter_map(|n| doc.element(n)).filter(|e| e.is("base")).find_map(|e| e.attr("target")).map(str::to_owned);
        own.into_iter().flatten().next().or_else(base).unwrap_or_default()
    }
    /// Submits a form in a later task. Of several submissions to one place, as from `form.submit()` in the listener of
    /// a button, only the last one counts.
    pub fn submit_later(self: &Rc<Self>, ctx: &mut Context, n: crate::Navigation) {
        let mut planned = self.location.submissions.borrow_mut();
        if planned.is_empty() {
            let s = self.clone();
            nw_node::event_loop::EventLoop::of(ctx).add_timer(std::time::Duration::ZERO, false, move |_| {
                for n in s.location.submissions.take() {
                    s.navigate(&n);
                }
                Ok(())
            });
        }
        planned.retain(|p| p.target != n.target);
        planned.push(n);
    }
    /// Absolute form of a URL in the page; unchanged when it is invalid.
    pub fn resolve_url(&self, url: &str) -> String {
        absolute(&self.base_url(), url)
    }
    /// As [`Self::resolve_url`], in the document of a node.
    pub fn resolve_at(&self, id: NodeId, url: &str) -> String {
        absolute(&self.base_of(self.owner_document(id)), url)
    }

    /// Follows a link or an assignment to `location`. Fragments stay in the page, everything
    /// else is up to the shell.
    pub fn go_to(self: &Rc<Self>, ctx: &mut Context, url: &str, replace: bool) -> JsResult<()> {
        let absolute = self.resolve_url(url);
        let Some(new) = Url::parse(&absolute, None) else {
            return Err(exception(ctx, "SyntaxError", &format!("'{url}' is not a valid URL.")));
        };
        if new.scheme == "javascript" {
            self.run_url(ctx, &absolute);
            return Ok(());
        }
        let old = self.location.url.borrow().clone();
        let page = |u: &Url| Url { fragment: None, ..u.clone() };
        let same_page = page(&new) == page(&old);
        if same_page && (url.contains('#') || new.fragment.is_some()) {
            if new != old {
                self.push_entry(ctx, new, Value::Null, replace);
                self.fragment_changed(ctx, &old);
            }
            return Ok(());
        }
        self.hooks.session.replacing.replace(replace.then(|| absolute.clone()));
        self.navigate(&crate::Navigation { url: absolute, target: String::new(), post: None });
        Ok(())
    }

    /// Runs a `javascript:` URL. In a frame, text that it results in becomes the document. Returns
    /// whether it did.
    pub fn run_url(self: &Rc<Self>, ctx: &mut Context, url: &str) -> bool {
        let code = crate::url::percent_decode(url.strip_prefix("javascript:").unwrap_or_default());
        self.runs_scripts() && nw_node::event_loop::enter(ctx, |ctx| {
            let result = ctx.eval(&code, "javascript:")?;
            let Some(html) = result.as_str().filter(|_| self.hooks.outer.is_some()) else { return Ok(false) };
            crate::frame::open(ctx, self);
            self.write_source(ctx, &html.to_string());
            self.close_source(ctx);
            Ok(true)
        })
    }
    /// Stores what belongs to the current entry before another one becomes current.
    pub fn leave_entry(&self, ctx: &mut Context) {
        let state = self.location.state.take();
        let state = nw_node::clone::serialize(ctx, &state, &[]).ok();
        let root = self.doc().document_element();
        let scroll = root.and_then(|r| self.doc().element(r).map(|e| e.scroll())).unwrap_or_default();
        let session = &self.hooks.session;
        if let Some(e) = session.entries.borrow_mut().get_mut(session.index.get()) {
            (e.state, e.scroll) = (state, scroll);
        }
    }
    /// Takes over what was stored for the entry that is current now.
    pub fn enter_entry(&self, ctx: &mut Context) {
        let session = &self.hooks.session;
        let (state, scroll) = match session.entries.borrow_mut().get_mut(session.index.get()) {
            Some(e) => (e.state.take(), e.scroll),
            None => return,
        };
        let state = state.and_then(|m| m.deserialize(ctx).ok()).map_or(Value::Null, |v| v.0);
        self.location.state.replace(state);
        if scroll != (0.0, 0.0)
            && let Some(root) = self.doc().document_element()
        {
            self.doc_mut().set_scroll(root, scroll.0, scroll.1);
        }
    }
    fn push_entry(&self, ctx: &mut Context, url: Url, state: Value, replace: bool) {
        let session = &self.hooks.session;
        *self.location.url.borrow_mut() = url.clone();
        if !replace {
            self.leave_entry(ctx);
        }
        let old = self.location.state.replace(state);
        drop(old);
        let mut entries = session.entries.borrow_mut();
        let i = session.index.get();
        if let Some(e) = entries.get_mut(i).filter(|_| replace) {
            e.url = url;
            return;
        }
        entries.truncate(i + 1);
        entries.push(Entry { url, state: None, document: session.document.get(), scroll: (0.0, 0.0) });
        session.index.set(entries.len() - 1);
    }

    /// `hashchange`, `:target` and scrolling after a fragment navigation.
    fn fragment_changed(self: &Rc<Self>, ctx: &mut Context, old: &Url) {
        self.apply_target();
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
    pub fn apply_target(&self) {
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
            self.scroll_to_node(t, crate::view::Align::Start, None);
        }
    }

    /// `history.go(delta)`: takes effect in a later task.
    pub fn history_go(self: &Rc<Self>, ctx: &mut Context, delta: i64) {
        if delta == 0 {
            self.hooks.navigate(&crate::Navigation { url: self.location.href(), target: String::new(), post: None });
            return;
        }
        let s = self.clone();
        nw_node::event_loop::EventLoop::of(ctx).add_timer(std::time::Duration::ZERO, false, move |ctx| {
            let session = &s.hooks.session;
            let Some(i) = session.at(delta) else { return Ok(()) };
            let (url, same) = {
                let e = &session.entries.borrow()[i];
                (e.url.clone(), e.document == session.document.get())
            };
            if !same {
                session.travel.set(Some(i));
                return Ok(());
            }
            s.leave_entry(ctx);
            session.index.set(i);
            let old = s.location.url.replace(url);
            s.enter_entry(ctx);
            let state = s.location.state.borrow().clone();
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
    s.push_entry(ctx, url, state, replace);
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
            ("length", |ctx, _, _| Ok(shared(ctx).hooks.session.len().into())),
            ("state", |ctx, _, _| {
                Ok(match &*shared(ctx).location.state.borrow() {
                    Value::Undefined => Value::Null,
                    v => v.clone(),
                })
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
