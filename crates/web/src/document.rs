//! `Document`, `DOMImplementation`, `DOMParser` and `XMLSerializer`.

use crate::bind::*;
use crate::collection::{self, Query};
use crate::node::parent_node_mixin;
use crate::shared::*;
use nw_dom::{Doctype, Document, LocalName, NodeId, QualName, ns};
use nw_js::{Args, Context, Host, JsResult, Object, Value};
use nw_node::events::{self, EventInit};
use std::rc::Rc;

fn this_document<'a>(ctx: &mut Context, v: &'a Value) -> JsResult<&'a NodeHost> {
    match node_of(v) {
        Some(h) if matches!(h.s.doc().node(h.id).kind, nw_dom::NodeKind::Document) => Ok(h),
        _ => Err(ctx.type_error("Illegal invocation")),
    }
}

/// The wrapper of a node that a document just created.
fn created(h: &NodeHost, id: NodeId) -> R {
    h.s.set_owner(&[id], h.id);
    Ok(h.s.wrap(id).into())
}
fn new_element(ctx: &mut Context, h: &NodeHost, name: QualName, options: &Value) -> R {
    let is = if options.is_object() { opt(ctx, options, "is")? } else { U };
    let is = if is.is_undefined() { None } else { Some(string(ctx, &is)?) };
    if h.id == h.s.doc().root() {
        return Ok(h.s.create_element(ctx, name, is.as_deref()).into());
    }
    // Only the page has custom elements.
    let id = h.s.doc_mut().create_element_ns(name);
    created(h, id)
}
fn create_element(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_document(ctx, this)?;
    let name = str_arg(ctx, args, 0)?;
    if !crate::element::is_element_name(&name) {
        return Err(exception(ctx, "InvalidCharacterError", &format!("The tag name provided ('{name}') is not a valid name.")));
    }
    let xml = h.s.is_xml(h.id);
    let ns = if !xml || h.s.info(h.id).mime == "application/xhtml+xml" { ns!(html) } else { ns!() };
    let name = if !xml && name.bytes().any(|b| b.is_ascii_uppercase()) { name.to_ascii_lowercase() } else { name };
    new_element(ctx, h, QualName::new(None, ns, LocalName::from(name)), args.at(1))
}
fn create_element_ns(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_document(ctx, this)?;
    need(ctx, args, 2)?;
    let ns = crate::element::ns_arg(ctx, &args[0])?;
    let name = string(ctx, &args[1])?;
    let name = crate::element::qual_name(ctx, ns, &name, crate::element::is_element_name)?;
    new_element(ctx, h, name, args.at(2))
}
fn create_text(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_document(ctx, this)?;
    let text = str_arg(ctx, args, 0)?;
    let id = h.s.doc_mut().create_text(&text);
    created(h, id)
}
fn create_cdata(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_document(ctx, this)?;
    if !h.s.is_xml(h.id) {
        return Err(exception(ctx, "NotSupportedError", "This operation is not supported for HTML documents."));
    }
    if str_arg(ctx, args, 0)?.contains("]]>") {
        return Err(exception(ctx, "InvalidCharacterError", "String cannot contain ']]>' since that is the end delimiter of a CData section."));
    }
    create_text(ctx, this, args)
}
fn create_instruction(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_document(ctx, this)?;
    let (target, data) = (str_arg(ctx, args, 0)?, str_arg(ctx, args, 1)?);
    if !nw_dom::xml::is_name(&target) || data.contains("?>") {
        return Err(exception(ctx, "InvalidCharacterError", &format!("'{target}' with this data is not a valid processing instruction.")));
    }
    let id = h.s.doc_mut().create_instruction(&target, &data);
    created(h, id)
}
fn create_comment(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_document(ctx, this)?;
    let text = str_arg(ctx, args, 0)?;
    let id = h.s.doc_mut().create_comment(&text);
    created(h, id)
}
fn create_fragment(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_document(ctx, this)?;
    let id = h.s.doc_mut().create_fragment();
    created(h, id)
}
fn create_attribute(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_document(ctx, this)?;
    let name = str_arg(ctx, args, 0)?;
    let name = if h.s.is_xml(h.id) { name } else { name.to_ascii_lowercase() };
    if crate::element::invalid_name(&name) {
        return Err(exception(ctx, "InvalidCharacterError", &format!("'{name}' is not a valid attribute name.")));
    }
    Ok(crate::element::new_attr(&h.s, QualName::new(None, ns!(), LocalName::from(name)), None, String::new()).into())
}
fn create_attribute_ns(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_document(ctx, this)?;
    let ns = crate::element::ns_arg(ctx, args.at(0))?;
    let name = str_arg(ctx, args, 1)?;
    let name = crate::element::qual_name(ctx, ns, &name, |n| !crate::element::invalid_name(n))?;
    Ok(crate::element::new_attr(&h.s, name, None, String::new()).into())
}
/// `document.createEvent("MouseEvents")` and the like, to be followed by `initEvent`.
fn create_event(ctx: &mut Context, _: &Value, args: &[Value]) -> R {
    let name = str_arg(ctx, args, 0)?;
    let class = match name.to_ascii_lowercase().as_str() {
        "event" | "events" | "htmlevents" | "svgevents" => "Event",
        "customevent" => "CustomEvent",
        "uievent" | "uievents" => "UIEvent",
        "mouseevent" | "mouseevents" => "MouseEvent",
        "keyboardevent" => "KeyboardEvent",
        "focusevent" => "FocusEvent",
        "compositionevent" => "CompositionEvent",
        "messageevent" => "MessageEvent",
        "storageevent" => "StorageEvent",
        "hashchangeevent" => "HashChangeEvent",
        "dragevent" => "DragEvent",
        _ => return Err(exception(ctx, "NotSupportedError", &format!("The provided event type ('{name}') is invalid."))),
    };
    let e = events::new_event(ctx, class, "", EventInit::default(), &[]);
    if let Some(e) = e.host::<events::Event>() {
        e.blank.set(true);
    }
    Ok(e.into())
}

fn import_node(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    if let Some(r) = elsewhere(ctx, this, args, import_node) {
        return r;
    }
    let h = this_document(ctx, this)?;
    let node = any_node_arg(ctx, args, 0)?;
    if matches!(node.s.doc().node(node.id).kind, nw_dom::NodeKind::Document) {
        return Err(exception(ctx, "NotSupportedError", "The node provided is a document, which may not be imported."));
    }
    let id = if Rc::ptr_eq(&h.s, &node.s) { node.id } else { crate::frame::copy_foreign(ctx, &h.s, node) };
    let copy = h.s.doc_mut().clone_node(id, args.at(1).truthy());
    if h.id == h.s.doc().root() {
        h.s.upgrade_tree(ctx, copy);
    }
    created(h, copy)
}
fn adopt_node(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    if let Some(r) = elsewhere(ctx, this, args, adopt_node) {
        return r;
    }
    let h = this_document(ctx, this)?;
    let kind = any_node_arg(ctx, args, 0).map(|n| match n.s.doc().node(n.id).kind {
        nw_dom::NodeKind::Document => Some(("NotSupportedError", "The node provided is a document, which may not be adopted.")),
        nw_dom::NodeKind::Shadow(_) => Some(("HierarchyRequestError", "The node provided is a shadow root, which may not be adopted.")),
        _ => None,
    })?;
    if let Some((name, message)) = kind {
        return Err(exception(ctx, name, message));
    }
    let id = new_node_arg(ctx, args, 0)?;
    h.s.remove(ctx, id);
    h.s.set_owner(&[id], h.id);
    Ok(args[0].clone())
}

fn by_id(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_document(ctx, this)?;
    let id = str_arg(ctx, args, 0)?;
    let found = {
        let doc = h.s.doc();
        if h.id == doc.root() {
            doc.get_element_by_id(&id)
        } else {
            doc.descendants(h.id).find(|&n| doc.element(n).is_some_and(|e| e.id().is_some_and(|i| **i == *id)))
        }
    };
    Ok(node_value(&h.s, found))
}
fn by_name(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_document(ctx, this)?;
    let name = str_arg(ctx, args, 0)?;
    Ok(collection::live(&h.s, this, Query::Name(name)).into())
}

/// The root element and its children, for any document node.
fn root_element(doc: &Document, document: NodeId) -> Option<NodeId> {
    doc.child_elements(document).next()
}
fn part(ctx: &mut Context, this: &Value, tags: &[&str]) -> R {
    let h = this_document(ctx, this)?;
    let found = {
        let doc = h.s.doc();
        root_element(&doc, h.id).and_then(|r| doc.child_elements(r).find(|&c| tags.iter().any(|t| doc.element(c).unwrap().is(t))))
    };
    Ok(node_value(&h.s, found))
}
fn set_body(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    if let Some(r) = elsewhere(ctx, this, args, set_body) {
        return r;
    }
    let h = this_document(ctx, this)?;
    let new = new_node_arg(ctx, args, 0)?;
    let old = part(ctx, this, &["body", "frameset"])?;
    let root = root_element(&h.s.doc(), h.id);
    match (node_of(&old), root) {
        (Some(old), Some(root)) => h.s.replace(ctx, root, new, old.id)?,
        (None, Some(root)) => h.s.insert(ctx, root, new, None)?,
        _ => return Err(exception(ctx, "HierarchyRequestError", "No document element exists.")),
    }
    Ok(U)
}

fn title_element(doc: &Document, document: NodeId) -> Option<NodeId> {
    doc.descendants(document).find(|&n| doc.element(n).is_some_and(|e| e.is("title")))
}
fn title(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_document(ctx, this)?;
    let doc = h.s.doc();
    let text = title_element(&doc, h.id).map(|t| doc.text_content(t)).unwrap_or_default();
    Ok(js_str(&text.split_ascii_whitespace().collect::<Vec<_>>().join(" ")))
}
fn set_title(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_document(ctx, this)?;
    let text = string(ctx, args.at(0))?;
    let existing = title_element(&h.s.doc(), h.id);
    let id = match existing {
        Some(t) => t,
        None => {
            let head = part(ctx, this, &["head"])?;
            let Some(head) = node_of(&head) else { return Ok(U) };
            let t = h.s.doc_mut().create_element("title");
            h.s.insert(ctx, head.id, t, None)?;
            t
        }
    };
    h.s.set_text_content(ctx, id, &text);
    Ok(U)
}

fn is(tag: &'static str) -> impl Fn(&Document, NodeId) -> bool {
    move |d, n| d.element(n).is_some_and(|e| e.is(tag))
}
fn live(ctx: &mut Context, this: &Value, f: fn(&Document, NodeId) -> bool) -> R {
    let h = this_document(ctx, this)?;
    Ok(collection::live(&h.s, this, Query::Matching(f)).into())
}

fn active_element(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_document(ctx, this)?;
    let found = {
        let doc = h.s.doc();
        let focused = crate::shadow::active_element(&h.s, h.id);
        if h.id == doc.root() { focused.or_else(|| doc.body()).or_else(|| doc.document_element()) } else { None }
    };
    Ok(node_value(&h.s, found))
}

fn write(ctx: &mut Context, this: &Value, args: &[Value], new_line: bool) -> R {
    let h = this_document(ctx, this)?;
    let mut html = String::new();
    for a in args {
        html.push_str(&string(ctx, a)?);
    }
    if new_line {
        html.push('\n');
    }
    if h.s.hooks.outer.is_some() && h.id == h.s.doc().root() && h.s.loading.is_loaded() {
        crate::frame::open(ctx, &h.s);
    }
    if h.id != h.s.doc().root() || h.s.write_source(ctx, &html) {
        return Ok(U);
    }
    // Browsers ignore this from scripts that did not stop the parser.
    let current = h.s.loading.current_script.get();
    if current.is_some_and(|c| h.s.doc().attr(c, "src").is_some()) {
        return Ok(U);
    }
    // Instead of replacing the page, which nobody wants.
    let body = h.s.doc().body();
    if let Some(body) = body {
        let f = h.s.fragment(ctx, body, &html, false);
        h.s.insert(ctx, body, f, None)?;
    }
    Ok(U)
}

fn exec_command(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_document(ctx, this)?;
    let cmd = str_arg(ctx, args, 0)?.to_ascii_lowercase();
    let value = if args.at(2).is_nullish() { String::new() } else { string(ctx, &args[2])? };
    // A listener of the events it causes does not run another one, as in Chromium.
    if h.s.input.commanding.replace(true) {
        return Ok(false.into());
    }
    let done = crate::editing::command(ctx, &h.s, &cmd, &value);
    h.s.input.commanding.set(false);
    Ok(done.into())
}
fn command_arg(ctx: &mut Context, args: &[Value]) -> JsResult<String> {
    Ok(str_arg(ctx, args, 0)?.to_ascii_lowercase())
}
fn query_command(ctx: &mut Context, this: &Value, args: &[Value], value: bool) -> R {
    let (h, cmd) = (this_document(ctx, this)?, command_arg(ctx, args)?);
    crate::rich::query(ctx, &h.s, &cmd, value)
}

/// Parses a whole page into a new document node.
fn parse_document(ctx: &mut Context, s: &Rc<Shared>, text: &str, mime: &str, url: Option<&str>, shadows: bool) -> NodeId {
    let id = s.doc_mut().create_document();
    let quirks = if mime == "text/html" {
        s.doc_mut().parse_into_with(id, text, false, shadows) == nw_dom::QuirksMode::Quirks
    } else {
        s.doc_mut().parse_xml_into(id, text);
        false
    };
    s.infos.borrow_mut().insert(id, DocInfo { mime: mime.into(), url: url.map(str::to_owned), quirks });
    s.parsed(ctx, id);
    s.touch(ctx);
    id
}
/// `DOMImplementation`, for the document it is from.
struct Implementation(Object);
impl Host for Implementation {
    fn trace(&self, t: &mut nw_js::heap::Tracer) {
        t.object(&self.0);
    }
}
fn implementation(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_document(ctx, this)?;
    let known = h.extra().implementation.clone();
    Ok(known
        .unwrap_or_else(|| {
            let o = Object::new_host(Implementation(h.s.wrap(h.id)), Some(h.s.proto("DOMImplementation")));
            h.extra().implementation.insert(o).clone()
        })
        .into())
}

fn create_html_document(ctx: &mut Context, _: &Value, args: &[Value]) -> R {
    let s = shared(ctx);
    let title = if args.at(0).is_undefined() { None } else { Some(string(ctx, &args[0])?) };
    let html = format!("<!DOCTYPE html><html><head>{}</head><body></body></html>", if title.is_some() { "<title></title>" } else { "" });
    let id = parse_document(ctx, &s, &html, "text/html", Some("about:blank"), false);
    if let Some(title) = title {
        let mut doc = s.doc_mut();
        let text = doc.create_text(&title);
        if let Some(t) = title_element(&doc, id) {
            doc.append(t, text);
        }
    }
    Ok(s.wrap(id).into())
}
fn create_document(ctx: &mut Context, _: &Value, args: &[Value]) -> R {
    let s = shared(ctx);
    need(ctx, args, 2)?;
    let ns = crate::element::ns_arg(ctx, &args[0])?;
    let name = if args[1].is_null() { String::new() } else { string(ctx, &args[1])? };
    let doctype = opt_node_arg(ctx, args, 2)?;
    let mime = match &*ns {
        "http://www.w3.org/1999/xhtml" => "application/xhtml+xml",
        "http://www.w3.org/2000/svg" => "image/svg+xml",
        _ => "application/xml",
    };
    let root = match name.as_str() {
        "" => None,
        name => Some(crate::element::qual_name(ctx, ns, name, crate::element::is_element_name)?),
    };
    let id = s.doc_mut().create_document();
    s.infos.borrow_mut().insert(id, DocInfo { mime: mime.into(), url: Some("about:blank".into()), quirks: false });
    if let Some(d) = doctype {
        s.insert(ctx, id, d, None)?;
    }
    if let Some(name) = root {
        let root = s.doc_mut().create_element_ns(name);
        s.insert(ctx, id, root, None)?;
    }
    Ok(s.wrap_with(id, s.proto("XMLDocument"), false).into())
}
fn create_doctype(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let Some(document) = this.as_object().and_then(|o| o.host::<Implementation>()) else { return Err(ctx.type_error("Illegal invocation")) };
    let d = Doctype { name: str_arg(ctx, args, 0)?, public_id: str_arg(ctx, args, 1)?, system_id: str_arg(ctx, args, 2)? };
    if d.name.contains(|c: char| c.is_ascii_whitespace() || matches!(c, '>' | '\0')) {
        return Err(exception(ctx, "InvalidCharacterError", &format!("'{}' is not a valid name.", d.name)));
    }
    let h = document.0.host::<NodeHost>().expect("a document is a node");
    let id = h.s.doc_mut().create_doctype(d);
    created(h, id)
}

fn parse_from_string(ctx: &mut Context, _: &Value, args: &[Value]) -> R {
    let s = shared(ctx);
    let (text, ty) = (str_arg(ctx, args, 0)?, str_arg(ctx, args, 1)?);
    match ty.as_str() {
        "text/html" | "text/xml" | "application/xml" | "application/xhtml+xml" | "image/svg+xml" => {
            let id = parse_document(ctx, &s, &text, &ty, None, false);
            let class = if ty == "text/html" { "Document" } else { "XMLDocument" };
            Ok(s.wrap_with(id, s.proto(class), false).into())
        }
        _ => Err(ctx.type_error(&format!("The provided value '{ty}' is not a valid enum value of type SupportedType."))),
    }
}

fn document_url(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_document(ctx, this)?;
    Ok(js_str(&h.s.info(h.id).url.unwrap_or_else(|| h.s.location.href())))
}

pub fn setup(ctx: &mut Context, s: &Rc<Shared>, node: (&Object, &Object)) {
    let document = class(ctx, "Document", Some(node), 0, |ctx, _, nt| {
        let proto = ctor_proto(ctx, nt)?;
        let s = shared(ctx);
        let id = s.doc_mut().create_document();
        s.infos.borrow_mut().insert(id, DocInfo { mime: "application/xml".into(), url: Some("about:blank".into()), quirks: false });
        Ok(s.wrap_with(id, proto, false).into())
    });
    methods(ctx, &document.0, &[("parseHTMLUnsafe", 1, |ctx, _, args| {
        let s = shared(ctx);
        let html = str_arg(ctx, args, 0)?;
        if !opt(ctx, args.at(1), "sanitizer")?.is_undefined() {
            return Err(exception(ctx, "NotSupportedError", "HTML sanitization is not supported."));
        }
        let id = parse_document(ctx, &s, &html, "text/html", Some("about:blank"), true);
        Ok(s.wrap(id).into())
    })]);
    let p = &document.1;
    crate::script::members(ctx, p, "platform", "", "lastModified");
    parent_node_mixin(ctx, p);
    crate::node::unscopables(ctx, p, "append prepend replaceChildren");
    getters(
        ctx,
        p,
        &[
            ("documentElement", |ctx, this, _| {
                let h = this_document(ctx, this)?;
                let root = root_element(&h.s.doc(), h.id);
                Ok(node_value(&h.s, root))
            }),
            ("head", |ctx, this, _| part(ctx, this, &["head"])),
            ("doctype", |ctx, this, _| {
                let h = this_document(ctx, this)?;
                let doc = h.s.doc();
                let found = doc.children(h.id).find(|&c| matches!(doc.node(c).kind, nw_dom::NodeKind::Doctype(_)));
                drop(doc);
                Ok(node_value(&h.s, found))
            }),
            ("implementation", implementation),
            ("defaultView", |ctx, this, _| {
                let h = this_document(ctx, this)?;
                Ok(if h.id == h.s.doc().root() { ctx.global().into() } else { Value::Null })
            }),
            ("activeElement", active_element),
            ("readyState", |ctx, this, _| {
                let h = this_document(ctx, this)?;
                Ok(js_str(if h.id == h.s.doc().root() { h.s.loading.ready_state.get() } else { "complete" }))
            }),
            ("currentScript", |ctx, this, _| {
                let h = this_document(ctx, this)?;
                Ok(node_value(&h.s, h.s.loading.current_script.get()))
            }),
            ("URL", document_url),
            ("documentURI", document_url),
            ("domain", |ctx, this, _| Ok(js_str(this_document(ctx, this)?.s.location.url.borrow().host.as_deref().unwrap_or("")))),
            ("referrer", |ctx, this, _| {
                let h = this_document(ctx, this)?;
                let referrer = h.s.loading.referrer.borrow();
                Ok(js_str(if h.id == h.s.doc().root() { &referrer } else { "" }))
            }),
            ("compatMode", |ctx, this, _| {
                let h = this_document(ctx, this)?;
                Ok(js_str(if h.s.info(h.id).quirks { "BackCompat" } else { "CSS1Compat" }))
            }),
            ("characterSet", |_, _, _| Ok(js_str("UTF-8"))),
            ("charset", |_, _, _| Ok(js_str("UTF-8"))),
            ("inputEncoding", |_, _, _| Ok(js_str("UTF-8"))),
            ("contentType", |ctx, this, _| {
                let h = this_document(ctx, this)?;
                Ok(js_str(&h.s.info(h.id).mime))
            }),
            ("hidden", |ctx, this, _| Ok((!this_document(ctx, this)?.s.view.visible.get()).into())),
            ("visibilityState", |ctx, this, _| Ok(js_str(if this_document(ctx, this)?.s.view.visible.get() { "visible" } else { "hidden" }))),
            ("fullscreenElement", |_, _, _| Ok(Value::Null)),
            ("fullscreenEnabled", |_, _, _| Ok(false.into())),
            ("pointerLockElement", |_, _, _| Ok(Value::Null)),
            ("scrollingElement", |ctx, this, _| {
                let h = this_document(ctx, this)?;
                let root = root_element(&h.s.doc(), h.id);
                Ok(node_value(&h.s, root))
            }),
            ("styleSheets", |ctx, this, _| {
                let h = this_document(ctx, this)?;
                crate::cssom::sheets(ctx, &h.s, h.id)
            }),
            ("forms", |ctx, this, _| live(ctx, this, |d, n| is("form")(d, n))),
            ("images", |ctx, this, _| live(ctx, this, |d, n| is("img")(d, n))),
            ("scripts", |ctx, this, _| live(ctx, this, |d, n| is("script")(d, n))),
            ("embeds", |ctx, this, _| live(ctx, this, |d, n| is("embed")(d, n))),
            ("links", |ctx, this, _| live(ctx, this, |d, n| (is("a")(d, n) || is("area")(d, n)) && d.attr(n, "href").is_some())),
            ("fonts", |ctx, this, _| {
                this_document(ctx, this)?;
                let part = crate::script::part(ctx, "fonts")?;
                ctx.get(&part, "fonts")
            }),
        ],
    );
    accessors(
        ctx,
        p,
        &[
            ("title", title, set_title),
            ("body", |ctx, this, _| part(ctx, this, &["body", "frameset"]), set_body),
            (
                "cookie",
                |ctx, this, _| {
                    let h = this_document(ctx, this)?;
                    Ok(js_str(&match h.s.cookie_url() {
                        Some(url) => nw_node::cookies::for_script(h.s.hooks.partition, &url),
                        None => h.s.cookies.borrow().join("; "),
                    }))
                },
                |ctx, this, args| {
                    let v = string(ctx, args.at(0))?;
                    let h = this_document(ctx, this)?;
                    if let Some(url) = h.s.cookie_url() {
                        nw_node::cookies::set_by_script(h.s.hooks.partition, &url, &v);
                        return Ok(U);
                    }
                    // Elsewhere name and value only, for the life of the page.
                    let pair = v.split(';').next().unwrap_or("").trim().to_owned();
                    let name = pair.split('=').next().unwrap_or("").to_owned();
                    let gone = v.to_ascii_lowercase().contains("max-age=0") || v.contains("1970");
                    let mut jar = h.s.cookies.borrow_mut();
                    jar.retain(|c| c.split('=').next() != Some(&name));
                    if !gone {
                        jar.push(pair);
                    }
                    Ok(U)
                },
            ),
            (
                "location",
                |ctx, this, _| {
                    let h = this_document(ctx, this)?;
                    if h.id != h.s.doc().root() {
                        return Ok(Value::Null);
                    }
                    let g = ctx.global();
                    ctx.get(&g, "location")
                },
                |ctx, _, args| {
                    let v = args.at(0).clone();
                    let g = ctx.global();
                    ctx.put(&g, "location", v)?;
                    Ok(U)
                },
            ),
            ("designMode", |_, _, _| Ok(js_str("off")), |_, _, _| Ok(U)),
            ("dir", |ctx, this, _| {
                let root = ctx.get_v(this, "documentElement")?;
                if root.is_null() { Ok(js_str("")) } else { ctx.get_v(&root, "dir") }
            }, |ctx, this, args| {
                if let Value::Object(root) = ctx.get_v(this, "documentElement")? {
                    ctx.put(&root, "dir", args.at(0).clone())?;
                }
                Ok(U)
            }),
            (
                "adoptedStyleSheets",
                |ctx, this, _| {
                    let h = this_document(ctx, this)?;
                    crate::shadow::adopted(ctx, h, this)
                },
                |ctx, this, args| {
                    let h = this_document(ctx, this)?;
                    crate::shadow::set_adopted(ctx, h, args.at(0))
                },
            ),
        ],
    );
    methods(
        ctx,
        p,
        &[
            ("createElement", 1, create_element),
            ("createElementNS", 2, create_element_ns),
            ("createTextNode", 1, create_text),
            ("createComment", 1, create_comment),
            ("createCDATASection", 1, create_cdata),
            ("createProcessingInstruction", 2, create_instruction),
            ("createDocumentFragment", 0, create_fragment),
            ("createAttribute", 1, create_attribute),
            ("createAttributeNS", 2, create_attribute_ns),
            ("createEvent", 1, create_event),
            ("importNode", 1, import_node),
            ("adoptNode", 1, adopt_node),
            ("getElementById", 1, by_id),
            ("getElementsByName", 1, by_name),
            ("hasFocus", 0, |ctx, this, _| Ok(this_document(ctx, this)?.s.view.focused.get().into())),
            ("write", 0, |ctx, this, args| write(ctx, this, args, false)),
            ("writeln", 0, |ctx, this, args| write(ctx, this, args, true)),
            ("open", 0, |ctx, this, _| {
                let s = this_document(ctx, this)?.s.clone();
                if s.hooks.outer.is_some() && s.loading.is_loaded() {
                    crate::frame::open(ctx, &s);
                }
                Ok(this.clone())
            }),
            ("close", 0, |ctx, this, _| {
                this_document(ctx, this)?.s.clone().close_source(ctx);
                Ok(U)
            }),
            ("execCommand", 1, exec_command),
            ("queryCommandSupported", 1, |ctx, _, args| {
                let cmd = command_arg(ctx, args)?;
                Ok([crate::editing::COMMANDS, crate::rich::FORMATS].iter().any(|l| l.contains(&cmd.as_str())).into())
            }),
            ("queryCommandEnabled", 1, |ctx, this, args| Ok(crate::rich::is_enabled(&this_document(ctx, this)?.s, &command_arg(ctx, args)?).into())),
            ("queryCommandState", 1, |ctx, this, args| Ok(query_command(ctx, this, args, false)?.truthy().into())),
            ("queryCommandIndeterm", 1, |ctx, this, args| Ok(query_command(ctx, this, args, false)?.is_null().into())),
            ("queryCommandValue", 1, |ctx, this, args| query_command(ctx, this, args, true)),
            ("exitFullscreen", 0, |ctx, _, _| {
                let p = ctx.new_promise();
                ctx.resolve_promise(&p, U);
                Ok(p.into())
            }),
        ],
    );
    methods(ctx, p, crate::element::LOOKUPS);
    crate::view::from_point_mixin(ctx, p);
    nw_node::events::define_handlers(ctx, p, crate::html::HANDLERS);
    nw_node::events::define_handlers(ctx, p, &["readystatechange", "visibilitychange", "fullscreenchange", "pointerlockchange"]);
    let html = class(ctx, "HTMLDocument", Some((&document.0, &document.1)), 0, illegal);
    let xml = class(ctx, "XMLDocument", Some((&document.0, &document.1)), 0, illegal);

    let implementation = class(ctx, "DOMImplementation", None, 0, illegal);
    methods(
        ctx,
        &implementation.1,
        &[
            ("createHTMLDocument", 0, create_html_document),
            ("createDocument", 2, create_document),
            ("createDocumentType", 3, create_doctype),
            ("hasFeature", 0, |_, _, _| Ok(true.into())),
        ],
    );
    let parser = class(ctx, "DOMParser", None, 0, |ctx, _, nt| {
        let proto = ctor_proto(ctx, nt)?;
        Ok(ctx.new_object_with_proto(Some(proto)).into())
    });
    methods(ctx, &parser.1, &[("parseFromString", 2, parse_from_string)]);
    let serializer = class(ctx, "XMLSerializer", None, 0, |ctx, _, nt| {
        let proto = ctor_proto(ctx, nt)?;
        Ok(ctx.new_object_with_proto(Some(proto)).into())
    });
    methods(
        ctx,
        &serializer.1,
        &[("serializeToString", 1, |ctx, _, args| {
            let h = any_node_arg(ctx, args, 0)?;
            Ok(js_str(&crate::xml::serialize(&h.s.doc(), h.id)))
        })],
    );
    let mut classes = s.classes.borrow_mut();
    classes.insert("Document", html.1);
    classes.insert("XMLDocument", xml.1);
    classes.insert("DOMImplementation", implementation.1);
}

/// Title of the main document.
pub fn title_text(doc: &Document) -> String {
    let text = title_element(doc, doc.root()).map(|t| doc.text_content(t)).unwrap_or_default();
    text.split_ascii_whitespace().collect::<Vec<_>>().join(" ")
}
