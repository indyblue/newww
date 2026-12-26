//! State of one window, and the wrappers that connect JS objects to DOM nodes.

use crate::bind::*;
use crate::page::Embedder;
use nw_dom::{Document, LocalName, NodeId, NodeKind, StyleEngine, ns};
use nw_js::heap::{HostRoots, Tracer};
use nw_js::{Context, Exotic, Host, JsResult, Object, Prop, PropKey, Realm, Value};
use rustc_hash::FxHashMap;
use std::cell::{Cell, Ref, RefCell, RefMut};
use std::rc::{Rc, Weak};
use std::sync::Arc;

/// Payload of every node wrapper.
pub struct NodeHost {
    pub id: NodeId,
    pub s: Rc<Shared>,
    /// Forms and selects expose their controls as properties.
    pub collection: bool,
    pub extra: RefCell<Option<Box<Extra>>>,
}

/// Things few nodes have. All of them are kept for the sake of identity.
#[derive(Default)]
pub struct Extra {
    pub child_nodes: Option<Object>,
    pub children: Option<Object>,
    pub class_list: Option<Object>,
    pub dataset: Option<Object>,
    pub style: Option<Object>,
    pub attributes: Option<Object>,
    /// The `Attr` objects scripts asked for.
    pub attrs: Vec<Object>,
    /// `options` or `elements`
    pub list: Option<Object>,
    pub sheet: Option<Object>,
    pub implementation: Option<Object>,
    /// Chosen in an `<input type=file>`.
    pub files: Option<Object>,
    /// 2D context of a canvas.
    pub context: Option<Object>,
    /// Set with `popoverTargetElement` and `commandForElement`.
    pub refers: [Option<Object>; 2],
    /// Custom element state: set once the constructor ran.
    pub custom: Option<Rc<crate::custom::Definition>>,
    /// Whether `connectedCallback` was the last to run, not `disconnectedCallback`.
    pub custom_connected: bool,
    /// The form a custom element knows it belongs to, and whether it is disabled.
    pub form_state: (Option<NodeId>, bool),
    pub validity_message: String,
    /// A script with `async = false`.
    pub in_order: bool,
    /// `defaultValue` of an `<output>` whose value was set.
    pub default_value: Option<String>,
    /// A `toggle` event that is on its way: from open to open.
    pub toggling: Option<(bool, bool)>,
    /// `internals.setFormValue()`: names, unless that of the element, and values.
    pub form_value: Vec<(Option<String>, String)>,
    /// A script took over the shadow root.
    pub shadow_attached: bool,
    /// Between the validation of a form and the end of its `submit` event.
    pub submitting: bool,
    /// `returnValue` of a dialog.
    pub return_value: String,
}

impl Extra {
    fn objects(&self) -> impl Iterator<Item = &Object> {
        [&self.child_nodes, &self.children, &self.class_list, &self.dataset, &self.style, &self.attributes, &self.list, &self.sheet, &self.implementation, &self.files, &self.context]
            .into_iter()
            .chain(&self.refers)
            .flatten()
            .chain(&self.attrs)
    }
}

impl Host for NodeHost {
    fn trace(&self, t: &mut Tracer) {
        if let Some(e) = &*self.extra.borrow() {
            e.objects().for_each(|o| t.object(o));
        }
    }
    fn clear(&self) {
        drop(self.extra.take());
    }
    fn exotic(&self) -> Option<&dyn Exotic> {
        if self.collection { Some(self) } else { None }
    }
}

impl Exotic for NodeHost {
    fn get_own(&self, _: &mut Context, _: &Object, key: &PropKey) -> JsResult<Option<Prop>> {
        Ok(crate::forms::named_item(self, key).map(|o| Prop::data(o, nw_js::CONFIGURABLE | nw_js::ENUMERABLE)))
    }
}

impl NodeHost {
    pub fn extra(&self) -> RefMut<'_, Extra> {
        RefMut::map(self.extra.borrow_mut(), |e| &mut **e.get_or_insert_default())
    }
}

/// Prototypes by node type; element prototypes are in [`Shared::tags`].
pub struct Protos {
    pub text: Object,
    pub comment: Object,
    pub instruction: Object,
    pub fragment: Object,
    pub shadow: Object,
    pub doctype: Object,
    pub document: Object,
    pub element: Object,
    pub html: Object,
    pub unknown: Object,
    pub svg: Object,
    pub math: Object,
}

/// A document other than an ordinary HTML page: XHTML, or one that `DOMParser` and the like made.
#[derive(Clone)]
pub struct DocInfo {
    pub mime: String,
    /// None for the address of the page.
    pub url: Option<String>,
    pub quirks: bool,
}

/// State shared by all objects of a window.
pub struct Shared {
    /// The page, and all other documents its scripts make.
    pub doc: Rc<RefCell<Document>>,
    pub infos: RefCell<FxHashMap<NodeId, DocInfo>>,
    /// Which of those the top nodes of detached trees belong to, unless it is the page.
    owners: RefCell<FxHashMap<NodeId, NodeId>>,
    /// By arena slot: generation and wrapper. Alive as long as the node's tree is, see
    /// `HostRoots`.
    wrappers: RefCell<Vec<Option<(u32, Object)>>>,
    pub protos: std::cell::OnceCell<Protos>,
    /// Element prototypes by tag name.
    pub html_tags: RefCell<FxHashMap<LocalName, Object>>,
    pub svg_tags: RefCell<FxHashMap<LocalName, Object>>,
    /// All class prototypes by class name.
    pub classes: RefCell<FxHashMap<&'static str, Object>>,
    /// Bumped by every DOM mutation, for live collections.
    pub version: Cell<u64>,
    pub custom: crate::custom::Registry,
    pub styles: RefCell<StyleEngine>,
    /// `slotchange` events are on their way.
    pub slots_queued: Cell<bool>,
    /// What a view transition shows instead of the page itself.
    pub moving: RefCell<Vec<NodeId>>,
    pub hooks: Rc<Embedder>,
    pub resources: Rc<crate::layout::Resources>,
    pub location: crate::location::Location,
    /// What scripts read as `origin`, and whose pages may use this one's objects.
    pub origin: String,
    pub site: String,
    /// May load `file:` URLs, see [`Shared::may_load`].
    pub local: bool,
    /// The global object, and what this page has instead of those of other sites.
    pub window: RefCell<Option<Object>>,
    pub remotes: RefCell<Vec<Object>>,
    pub realm: RefCell<Weak<Realm>>,
    pub frames: RefCell<Vec<Rc<crate::frame::Frame>>>,
    /// Frames that left the document, and those whose objects scripts may still use.
    pub closing: RefCell<Vec<Rc<crate::frame::Frame>>>,
    pub retired: RefCell<Vec<Rc<crate::frame::Frame>>>,
    pub loading: crate::loader::State,
    pub view: crate::view::State,
    pub input: crate::input::State,
    pub scroll: crate::scroll::State,
    pub drag: crate::drag::State,
    pub history: RefCell<crate::editing::History>,
    pub observers: crate::observe::State,
    pub selection: crate::range::State,
    pub search: RefCell<Option<crate::find::Search>>,
    pub local_storage: Arc<crate::storage::Store>,
    pub session_storage: Arc<crate::storage::Store>,
    pub cookies: RefCell<Vec<String>>,
    /// Element named by the URL fragment.
    pub target: Cell<Option<NodeId>>,
    /// Modal dialogs, topmost last, and what had focus before each.
    pub dialogs: RefCell<Vec<(NodeId, Option<NodeId>)>>,
    /// Open popovers, topmost last.
    pub popovers: RefCell<Vec<crate::popover::Popover>>,
    pub desktop: crate::desktop::State,
    /// Only if a debugger may attach.
    pub devtools: std::cell::OnceCell<Rc<crate::devtools::Devtools>>,
}

/// What a window needs from outside.
pub struct Setup {
    pub local: bool,
    pub hooks: Rc<Embedder>,
    pub resources: Rc<crate::layout::Resources>,
    pub url: crate::url::Url,
    pub origin: String,
    pub site: String,
    pub view: crate::view::State,
    pub local_storage: Arc<crate::storage::Store>,
    pub session_storage: Arc<crate::storage::Store>,
}

impl Shared {
    pub fn new(doc: Document, setup: Setup) -> Rc<Shared> {
        Rc::new(Shared {
            doc: Rc::new(RefCell::new(doc)),
            infos: RefCell::default(),
            owners: RefCell::default(),
            wrappers: RefCell::default(),
            protos: std::cell::OnceCell::new(),
            html_tags: RefCell::default(),
            svg_tags: RefCell::default(),
            classes: RefCell::default(),
            version: Cell::new(1),
            custom: Default::default(),
            styles: RefCell::new(StyleEngine::new()),
            slots_queued: Cell::default(),
            moving: RefCell::default(),
            hooks: setup.hooks,
            resources: setup.resources,
            location: crate::location::Location::new(setup.url),
            origin: setup.origin,
            site: setup.site,
            local: setup.local,
            window: RefCell::default(),
            remotes: RefCell::default(),
            realm: RefCell::default(),
            frames: RefCell::default(),
            closing: RefCell::default(),
            retired: RefCell::default(),
            loading: Default::default(),
            view: setup.view,
            input: Default::default(),
            scroll: Default::default(),
            drag: Default::default(),
            history: Default::default(),
            observers: Default::default(),
            selection: Default::default(),
            search: RefCell::default(),
            local_storage: setup.local_storage,
            session_storage: setup.session_storage,
            cookies: RefCell::default(),
            target: Cell::default(),
            dialogs: RefCell::default(),
            popovers: RefCell::default(),
            desktop: Default::default(),
            devtools: Default::default(),
        })
    }

    #[inline]
    pub fn doc(&self) -> Ref<'_, Document> {
        self.doc.borrow()
    }
    #[inline]
    pub fn doc_mut(&self) -> RefMut<'_, Document> {
        self.doc.borrow_mut()
    }
    pub fn proto(&self, class: &str) -> Object {
        self.classes.borrow().get(class).cloned().unwrap_or_else(|| panic!("no class {class}"))
    }

    /// The prototype of a node, and whether it has others as properties.
    pub fn proto_of(&self, id: NodeId) -> (Object, bool) {
        let doc = self.doc.borrow();
        let p = self.protos.get().expect("classes are set up");
        let proto = match &doc.node(id).kind {
            NodeKind::Text(_) => &p.text,
            NodeKind::Comment(_) => &p.comment,
            NodeKind::Instruction(..) => &p.instruction,
            NodeKind::Fragment { .. } => &p.fragment,
            NodeKind::Shadow(_) => &p.shadow,
            NodeKind::Doctype(_) => &p.doctype,
            NodeKind::Document => &p.document,
            NodeKind::Element(e) => {
                let name = e.local_name();
                if e.is_html() {
                    if let Some(o) = self.html_tags.borrow().get(name) {
                        return (o.clone(), matches!(&**name, "form" | "select"));
                    }
                    if name.contains('-') { &p.html } else { &p.unknown }
                } else if e.is_svg() {
                    return (self.svg_tags.borrow().get(name).unwrap_or(&p.svg).clone(), false);
                } else if *e.namespace() == ns!(mathml) {
                    &p.math
                } else {
                    &p.element
                }
            }
        };
        (proto.clone(), false)
    }

    /// The wrapper of a node, if it exists.
    pub fn existing(&self, id: NodeId) -> Option<Object> {
        match self.wrappers.borrow().get(id.index()) {
            Some(Some((generation, o))) if *generation == id.generation() => Some(o.clone()),
            _ => None,
        }
    }

    /// The JS object of a node; the same one as long as the node is alive.
    pub fn wrap(self: &Rc<Self>, id: NodeId) -> Object {
        if let Some(o) = self.existing(id) {
            return o;
        }
        let (proto, collection) = self.proto_of(id);
        self.wrap_with(id, proto, collection)
    }
    pub fn wrap_with(self: &Rc<Self>, id: NodeId, proto: Object, collection: bool) -> Object {
        let host = NodeHost { id, s: self.clone(), collection, extra: RefCell::new(None) };
        let o = Object::new_host(host, Some(proto));
        self.doc.borrow_mut().retain(id);
        let mut w = self.wrappers.borrow_mut();
        if w.len() <= id.index() {
            w.resize_with((id.index() + 1).max(self.doc.borrow().node_count()), || None);
        }
        w[id.index()] = Some((id.generation(), o.clone()));
        o
    }

    /// The document wrapper.
    pub fn document(self: &Rc<Self>) -> Object {
        let root = self.doc.borrow().root();
        self.wrap(root)
    }

    /// The document node a node belongs to.
    pub fn owner_document(&self, id: NodeId) -> NodeId {
        let doc = self.doc.borrow();
        let root = lifetime_root(&doc, id);
        if matches!(doc.node(root).kind, NodeKind::Document) {
            return root;
        }
        self.owners.borrow().get(&root).filter(|o| doc.get(**o).is_some()).copied().unwrap_or(doc.root())
    }
    /// Notes whose the top nodes of detached trees are.
    pub fn set_owner(&self, nodes: &[NodeId], document: NodeId) {
        let mut owners = self.owners.borrow_mut();
        if document != self.doc.borrow().root() {
            owners.extend(nodes.iter().map(|n| (*n, document)));
        } else if !owners.is_empty() {
            owners.retain(|n, _| !nodes.contains(n));
        }
    }
    pub fn info(&self, document: NodeId) -> DocInfo {
        let known = self.infos.borrow().get(&document).cloned();
        known.unwrap_or_else(|| DocInfo { mime: "text/html".into(), url: None, quirks: self.doc.borrow().quirks_mode() == nw_dom::QuirksMode::Quirks })
    }
    /// Whether a document is one of XML, where names keep their case.
    pub fn is_xml(&self, document: NodeId) -> bool {
        self.infos.borrow().get(&document).is_some_and(|d| d.mime != "text/html")
    }
    /// As [`Self::is_xml`], for the document of a node.
    pub fn in_xml(&self, id: NodeId) -> bool {
        !self.infos.borrow().is_empty() && self.is_xml(self.owner_document(id))
    }

    /// Breaks the reference cycles through this struct.
    pub fn dispose(&self) {
        let w = self.wrappers.take();
        for (_, o) in w.iter().flatten() {
            if let Some(h) = o.host::<NodeHost>() {
                h.clear();
            }
        }
        drop(w);
        drop((self.window.take(), self.remotes.take()));
        self.html_tags.take();
        self.svg_tags.take();
        self.classes.take();
        self.custom.clear();
        self.location.clear();
        self.view.clear();
        self.observers.clear();
        self.selection.clear();
        self.input.clear();
    }
}

/// Top of the tree that lives and dies with `id`: through template content and shadow roots to
/// their hosts.
fn lifetime_root(doc: &Document, id: NodeId) -> NodeId {
    let mut top = doc.root_of(id);
    loop {
        top = match &doc.node(top).kind {
            NodeKind::Fragment { host: Some(h) } if doc.get(*h).is_some() => doc.root_of(*h),
            NodeKind::Shadow(s) if doc.get(s.host()).is_some() => doc.root_of(s.host()),
            _ => return top,
        }
    }
}

/// Wrappers are alive while the tree they belong to is: always for the document, otherwise as
/// long as any wrapper of the tree is referenced.
impl HostRoots for Shared {
    fn count(&self, t: &mut Tracer) {
        self.wrappers.borrow().iter().flatten().for_each(|(_, o)| t.object(o));
    }
    fn mark(&self, t: &mut Tracer) -> bool {
        let doc = self.doc.borrow();
        let mut detached: FxHashMap<NodeId, (bool, Vec<&Object>)> = FxHashMap::default();
        let wrappers = self.wrappers.borrow();
        for (_, o) in wrappers.iter().flatten() {
            let Some(id) = o.host::<NodeHost>().map(|h| h.id) else { continue };
            let root = if doc.is_connected(id) { doc.root() } else { lifetime_root(&doc, id) };
            if doc.is_connected(root) {
                t.object(o);
            } else {
                let group = detached.entry(root).or_default();
                group.0 |= t.is_marked(o);
                group.1.push(o);
            }
        }
        for (_, group) in detached.values().filter(|g| g.0) {
            group.iter().for_each(|o| t.object(o));
        }
        true
    }
    fn sweep(&self, t: &Tracer) {
        let mut doc = self.doc.borrow_mut();
        let mut dead = Vec::new();
        for w in self.wrappers.borrow_mut().iter_mut() {
            if w.as_ref().is_some_and(|(_, o)| !t.is_marked(o)) {
                dead.extend(w.take());
            }
        }
        for (_, o) in &dead {
            if let Some(h) = o.host::<NodeHost>() {
                doc.release(h.id);
            }
        }
        self.infos.borrow_mut().retain(|id, _| doc.get(*id).is_some());
        self.owners.borrow_mut().retain(|id, _| doc.get(*id).is_some());
    }
}

/// The node behind `this` or an argument.
pub fn node_of(v: &Value) -> Option<&NodeHost> {
    v.as_object()?.host::<NodeHost>()
}
pub fn this_node<'a>(ctx: &mut Context, v: &'a Value) -> JsResult<&'a NodeHost> {
    node_of(v).ok_or_else(|| ctx.type_error("Illegal invocation"))
}
pub fn this_element<'a>(ctx: &mut Context, v: &'a Value) -> JsResult<&'a NodeHost> {
    match node_of(v) {
        Some(h) if h.s.doc().node(h.id).is_element() => Ok(h),
        _ => Err(ctx.type_error("Illegal invocation")),
    }
}
/// Calls `f` in the window of `this` if that is another one, because its arguments are for the document there:
/// `Node.prototype.appendChild.call(nodeOfAFrame, child)`.
pub fn elsewhere(ctx: &mut Context, this: &Value, args: &[Value], f: fn(&mut Context, &Value, &[Value]) -> R) -> Option<R> {
    let h = node_of(this)?;
    if Rc::ptr_eq(&h.s, &shared(ctx)) {
        return None;
    }
    let realm = h.s.realm.borrow().upgrade()?;
    Some(ctx.with_realm(&realm, |ctx| f(ctx, this, args)))
}

/// The node behind an argument that becomes part of the document of `ctx`. One of another window leaves its place there.
pub fn adopted(ctx: &mut Context, h: &NodeHost) -> NodeId {
    let s = shared(ctx);
    if Rc::ptr_eq(&h.s, &s) { h.id } else { crate::frame::import_foreign(ctx, &s, h) }
}
/// A required `Node` argument, of any window.
pub fn any_node_arg<'a>(ctx: &mut Context, args: &'a [Value], i: usize) -> JsResult<&'a NodeHost> {
    args.get(i).and_then(node_of).ok_or_else(|| ctx.type_error(&format!("parameter {} is not of type 'Node'", i + 1)))
}
/// A required `Node` argument that gets inserted.
pub fn new_node_arg(ctx: &mut Context, args: &[Value], i: usize) -> JsResult<NodeId> {
    let h = any_node_arg(ctx, args, i)?;
    Ok(adopted(ctx, h))
}
/// A required `Node` argument of this window.
pub fn node_arg(ctx: &mut Context, args: &[Value], i: usize) -> JsResult<NodeId> {
    let h = any_node_arg(ctx, args, i)?;
    if Rc::ptr_eq(&h.s, &shared(ctx)) { Ok(h.id) } else { Err(exception(ctx, "NotFoundError", "The node belongs to another window.")) }
}
/// A `Node?` argument.
pub fn opt_node_arg(ctx: &mut Context, args: &[Value], i: usize) -> JsResult<Option<NodeId>> {
    match args.get(i) {
        None | Some(Value::Undefined | Value::Null) => Ok(None),
        Some(_) => node_arg(ctx, args, i).map(Some),
    }
}
/// `throw new DOMException(message, name)`
#[cold]
pub fn exception(ctx: &mut Context, name: &str, message: &str) -> Value {
    let g = ctx.global();
    match ctx.get(&g, "DOMException") {
        Ok(Value::Object(c)) => ctx.construct(&c, &[js_str(message), js_str(name)], None).unwrap_or_else(|e| e),
        _ => ctx.error(&format!("{name}: {message}")),
    }
}
