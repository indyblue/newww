//! HTML parsing (html5ever) and serialization.

use crate::shadow::ShadowOptions;
use crate::tree::{Attribute, Doctype, Document, Element, NodeId, NodeKind, QuirksMode};
use html5ever::interface::{ElemName, ElementFlags, NodeOrText, TreeSink};
use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::{LocalName, Namespace, ParseOpts, QualName, local_name, ns};
use std::borrow::Cow;
use std::cell::{Cell, Ref, RefCell};

struct Sink<'a> {
    doc: RefCell<&'a mut Document>,
    /// Document node being filled (not always the main one).
    root: NodeId,
    /// Whether `<template shadowrootmode>` makes shadow roots.
    shadows: bool,
    /// Templates that stand for a shadow root while parsing.
    templates: RefCell<Vec<NodeId>>,
    quirks: Cell<QuirksMode>,
}

#[derive(Debug)]
struct Name<'a>(Ref<'a, QualName>);

impl ElemName for Name<'_> {
    fn ns(&self) -> &Namespace {
        &self.0.ns
    }
    fn local_name(&self) -> &LocalName {
        &self.0.local
    }
}

fn convert(attrs: Vec<html5ever::Attribute>) -> Vec<Attribute> {
    attrs.into_iter().map(|a| Attribute { name: a.name, value: a.value.into() }).collect()
}

impl Sink<'_> {
    fn insert(&self, parent: NodeId, child: NodeOrText<NodeId>, before: Option<NodeId>) {
        let doc = &mut **self.doc.borrow_mut();
        match child {
            NodeOrText::AppendNode(n) => doc.insert_before(parent, n, before),
            NodeOrText::AppendText(text) => {
                let prev = match before {
                    Some(b) => doc.node(b).prev_sibling,
                    None => doc.node(parent).last_child,
                };
                if let Some(p) = prev
                    && let NodeKind::Text(t) = &mut doc.node_mut(p).kind
                {
                    t.push_str(&text);
                    return;
                }
                let n = doc.create_text(&text);
                doc.insert_before(parent, n, before);
            }
        }
    }
}

impl TreeSink for Sink<'_> {
    type Handle = NodeId;
    type Output = QuirksMode;
    type ElemName<'b>
        = Name<'b>
    where
        Self: 'b;

    fn finish(self) -> QuirksMode {
        let doc = self.doc.into_inner();
        if self.root == doc.root {
            doc.quirks = self.quirks.get();
        }
        for t in self.templates.into_inner() {
            doc.element_mut(t).template_content = None;
            doc.track.garbage.push(t);
        }
        self.quirks.get()
    }
    fn parse_error(&self, _msg: Cow<'static, str>) {}
    fn get_document(&self) -> NodeId {
        self.root
    }
    fn elem_name<'b>(&'b self, target: &'b NodeId) -> Name<'b> {
        Name(Ref::map(self.doc.borrow(), |d| d.element(*target).expect("element").name()))
    }
    fn create_element(&self, name: QualName, attrs: Vec<html5ever::Attribute>, _flags: ElementFlags) -> NodeId {
        self.doc.borrow_mut().create_element_with(name, convert(attrs))
    }
    fn create_comment(&self, text: StrTendril) -> NodeId {
        self.doc.borrow_mut().create_comment(&text)
    }
    fn create_pi(&self, target: StrTendril, data: StrTendril) -> NodeId {
        self.doc.borrow_mut().create_comment(&if data.is_empty() { format!("?{target}") } else { format!("?{target} {data}") })
    }
    fn append(&self, parent: &NodeId, child: NodeOrText<NodeId>) {
        self.insert(*parent, child, None);
    }
    fn append_based_on_parent_node(&self, element: &NodeId, prev_element: &NodeId, child: NodeOrText<NodeId>) {
        let parent = self.doc.borrow().parent(*element);
        match parent {
            Some(p) => self.insert(p, child, Some(*element)),
            None => self.insert(*prev_element, child, None),
        }
    }
    fn append_doctype_to_document(&self, name: StrTendril, public_id: StrTendril, system_id: StrTendril) {
        let mut doc = self.doc.borrow_mut();
        let n = doc.create_doctype(Doctype { name: name.into(), public_id: public_id.into(), system_id: system_id.into() });
        doc.append(self.root, n);
    }
    fn get_template_contents(&self, target: &NodeId) -> NodeId {
        self.doc.borrow().element(*target).and_then(Element::template_content).expect("template")
    }
    fn allow_declarative_shadow_roots(&self, _: &NodeId) -> bool {
        self.shadows
    }
    fn attach_declarative_shadow(&self, host: &NodeId, template: &NodeId, attrs: &[html5ever::Attribute]) -> bool {
        let get = |name: &str| attrs.iter().find(|a| &*a.name.local == name).map(|a| a.value.to_ascii_lowercase());
        let mode = get("shadowrootmode").unwrap_or_default();
        if mode != "open" && mode != "closed" {
            return false;
        }
        let options = ShadowOptions {
            closed: mode == "closed",
            delegates_focus: get("shadowrootdelegatesfocus").is_some(),
            manual: get("shadowrootslotassignment").as_deref() == Some("manual"),
            clonable: get("shadowrootclonable").is_some(),
            serializable: get("shadowrootserializable").is_some(),
        };
        let mut doc = self.doc.borrow_mut();
        let Some(root) = doc.attach_shadow(*host, options) else { return false };
        // What the parser puts into the template goes to the shadow root.
        if let Some(old) = doc.element_mut(*template).template_content.replace(root) {
            doc.track.garbage.push(old);
        }
        self.templates.borrow_mut().push(*template);
        true
    }
    fn same_node(&self, x: &NodeId, y: &NodeId) -> bool {
        x == y
    }
    fn set_quirks_mode(&self, mode: html5ever::interface::QuirksMode) {
        self.quirks.set(match mode {
            html5ever::interface::QuirksMode::Quirks => QuirksMode::Quirks,
            html5ever::interface::QuirksMode::LimitedQuirks => QuirksMode::LimitedQuirks,
            html5ever::interface::QuirksMode::NoQuirks => QuirksMode::NoQuirks,
        });
    }
    fn append_before_sibling(&self, sibling: &NodeId, new_node: NodeOrText<NodeId>) {
        let parent = self.doc.borrow().parent(*sibling).expect("sibling has a parent");
        self.insert(parent, new_node, Some(*sibling));
    }
    fn add_attrs_if_missing(&self, target: &NodeId, attrs: Vec<html5ever::Attribute>) {
        let mut doc = self.doc.borrow_mut();
        for a in convert(attrs) {
            if !doc.element(*target).unwrap().attributes().iter().any(|b| b.name == a.name) {
                doc.set_attribute_ns(*target, a.name, &a.value);
            }
        }
    }
    fn remove_from_parent(&self, target: &NodeId) {
        self.doc.borrow_mut().unlink(*target);
    }
    fn reparent_children(&self, node: &NodeId, new_parent: &NodeId) {
        let mut doc = self.doc.borrow_mut();
        while let Some(c) = doc.node(*node).first_child {
            doc.unlink(c);
            doc.insert_before(*new_parent, c, None);
        }
    }
    fn maybe_clone_an_option_into_selectedcontent(&self, option: &NodeId) {
        let mut doc = self.doc.borrow_mut();
        let is = |doc: &Document, n: NodeId, name: &str| doc.element(n).is_some_and(|e| e.is(name));
        let Some(select) = doc.ancestors_or_self(*option).find(|&n| is(&doc, n, "select")) else { return };
        let Some(target) = doc.descendants(select).find(|&n| is(&doc, n, "selectedcontent")) else { return };
        if doc.selected_option(select) == Some(*option) {
            let copy = doc.clone_node(*option, true);
            let children: Vec<_> = doc.children(copy).collect();
            doc.replace_children(target, None);
            children.into_iter().for_each(|c| doc.append(target, c));
            doc.track.garbage.push(copy);
        }
    }
    fn is_mathml_annotation_xml_integration_point(&self, handle: &NodeId) -> bool {
        self.doc
            .borrow()
            .attr(*handle, "encoding")
            .is_some_and(|v| v.eq_ignore_ascii_case("text/html") || v.eq_ignore_ascii_case("application/xhtml+xml"))
    }
}

fn options(scripting: bool) -> ParseOpts {
    let mut opts = ParseOpts::default();
    opts.tree_builder.scripting_enabled = scripting;
    opts
}

impl Document {
    /// Parse a whole page, with scripting enabled (`<noscript>` content is text).
    pub fn parse_html(html: &str) -> Self {
        let mut doc = Self::new();
        let root = doc.root();
        doc.parse_into(root, html, true);
        doc
    }

    /// Parse a page into an empty document node, such as one from `create_document`.
    pub fn parse_into(&mut self, document: NodeId, html: &str, scripting: bool) -> QuirksMode {
        let shadows = document == self.root;
        let sink = Sink { doc: RefCell::new(self), root: document, shadows, templates: RefCell::default(), quirks: Cell::new(QuirksMode::NoQuirks) };
        html5ever::parse_document(sink, options(scripting)).one(StrTendril::from(html))
    }

    /// Parse `html` as the content of `context` and return a new fragment with the result.
    pub fn parse_fragment(&mut self, context: NodeId, html: &str) -> NodeId {
        self.parse_fragment_with(context, html, true, false)
    }

    /// `shadows` allows declarative shadow roots.
    pub fn parse_fragment_with(&mut self, context: NodeId, html: &str, scripting: bool, shadows: bool) -> NodeId {
        let (name, attrs) = match self.element(context) {
            Some(e) => (e.name.clone(), e.attrs.clone()),
            None => (QualName::new(None, ns!(html), local_name!("body")), vec![]),
        };
        let recording = std::mem::replace(&mut self.track.record_mutations, false);
        let scratch = self.create_document();
        let element = self.create_element_with(name, attrs);
        // Give the parser the form ancestor so nested `<form>` tags are ignored as specified.
        let form = self.ancestors_or_self(context).find(|&n| self.element(n).is_some_and(|e| e.is("form")));
        let sink = Sink { doc: RefCell::new(self), root: scratch, shadows, templates: RefCell::default(), quirks: Cell::new(QuirksMode::NoQuirks) };
        html5ever::driver::parse_fragment_for_element(sink, options(scripting), element, scripting, form).one(StrTendril::from(html));
        let fragment = self.create_fragment();
        // html5ever puts the result inside a synthetic <html> root.
        if let Some(root) = self.document_element_of(scratch) {
            let children: Vec<_> = self.children(root).collect();
            for c in children {
                self.append(fragment, c);
            }
        }
        self.track.garbage.push(scratch);
        self.track.garbage.push(element);
        self.track.record_mutations = recording;
        fragment
    }

    fn document_element_of(&self, document: NodeId) -> Option<NodeId> {
        self.child_elements(document).next()
    }

    /// `innerHTML` setter. Targets template content when called on a `<template>`.
    pub fn set_inner_html(&mut self, id: NodeId, html: &str) {
        let fragment = self.parse_fragment(id, html);
        let target = self.element(id).and_then(Element::template_content).unwrap_or(id);
        self.replace_children(target, Some(fragment));
        self.track.garbage.push(fragment);
    }

    pub fn inner_html(&self, id: NodeId) -> String {
        self.html_with_shadows(id, &|_| false)
    }
    /// The same with the shadow roots `shown` picks, as `<template shadowrootmode>`.
    pub fn html_with_shadows(&self, id: NodeId, shown: &dyn Fn(NodeId) -> bool) -> String {
        let mut out = String::new();
        self.write_children(id, &mut out, shown);
        out
    }

    pub fn outer_html(&self, id: NodeId) -> String {
        let mut out = String::new();
        self.write_node(id, &mut out, &|_| false);
        out
    }

    fn write_children(&self, id: NodeId, out: &mut String, shown: &dyn Fn(NodeId) -> bool) {
        if let Some(root) = self.shadow_root(id).filter(|&r| shown(r)) {
            let o = self.as_shadow(root).unwrap().options();
            out.push_str(if o.closed { "<template shadowrootmode=\"closed\"" } else { "<template shadowrootmode=\"open\"" });
            let attrs = [
                (o.delegates_focus, " shadowrootdelegatesfocus=\"\""),
                (o.manual, " shadowrootslotassignment=\"manual\""),
                (o.serializable, " shadowrootserializable=\"\""),
                (o.clonable, " shadowrootclonable=\"\""),
            ];
            attrs.iter().filter(|a| a.0).for_each(|a| out.push_str(a.1));
            out.push('>');
            self.write_children(root, out, shown);
            out.push_str("</template>");
        }
        let id = self.element(id).and_then(Element::template_content).unwrap_or(id);
        for c in self.children(id) {
            self.write_node(c, out, shown);
        }
    }

    fn write_node(&self, id: NodeId, out: &mut String, shown: &dyn Fn(NodeId) -> bool) {
        match &self.node(id).kind {
            NodeKind::Document | NodeKind::Fragment { .. } | NodeKind::Shadow(_) => self.write_children(id, out, shown),
            NodeKind::Doctype(d) => {
                out.push_str("<!DOCTYPE ");
                out.push_str(&d.name);
                out.push('>');
            }
            NodeKind::Comment(t) => {
                out.push_str("<!--");
                out.push_str(t);
                out.push_str("-->");
            }
            NodeKind::Instruction(target, data) => {
                out.push_str("<?");
                out.push_str(target);
                out.push(' ');
                out.push_str(data);
                out.push('>');
            }
            NodeKind::Text(t) => {
                let raw = self.parent_element(id).is_some_and(|p| {
                    let e = self.element(p).unwrap();
                    e.is_html()
                        && matches!(
                            e.local_name().as_ref(),
                            "style" | "script" | "xmp" | "iframe" | "noembed" | "noframes" | "plaintext" | "noscript"
                        )
                });
                if raw { out.push_str(t) } else { escape(t, false, out) }
            }
            NodeKind::Element(e) => {
                let name = if e.is_html() || e.is_svg() || e.name.ns == ns!(mathml) { e.name.local.to_string() } else { qualified(&e.name) };
                out.push('<');
                out.push_str(&name);
                for a in &e.attrs {
                    out.push(' ');
                    out.push_str(&serialized(&a.name));
                    out.push_str("=\"");
                    escape(&a.value, true, out);
                    out.push('"');
                }
                out.push('>');
                if e.is_html() && is_void(&e.name.local) {
                    return;
                }
                self.write_children(id, out, shown);
                out.push_str("</");
                out.push_str(&name);
                out.push('>');
            }
        }
    }
}

/// `prefix:local`
pub fn qualified(name: &QualName) -> String {
    match name.prefix.as_deref() {
        Some(p) if !p.is_empty() => format!("{p}:{}", name.local),
        _ => name.local.to_string(),
    }
}
/// The name of an attribute in HTML text, with the conventional prefixes for the well-known namespaces.
fn serialized(name: &QualName) -> String {
    match name.ns {
        ns!(xlink) => format!("xlink:{}", name.local),
        ns!(xml) => format!("xml:{}", name.local),
        ns!(xmlns) if name.local != local_name!("xmlns") => format!("xmlns:{}", name.local),
        _ => qualified(name),
    }
}

/// Elements serialized without content or an end tag.
pub fn is_void(local: &str) -> bool {
    matches!(
        local,
        "area"
            | "base"
            | "basefont"
            | "bgsound"
            | "br"
            | "col"
            | "embed"
            | "frame"
            | "hr"
            | "img"
            | "input"
            | "keygen"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn escape(text: &str, attribute: bool, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '\u{a0}' => out.push_str("&nbsp;"),
            '"' if attribute => out.push_str("&quot;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            c => out.push(c),
        }
    }
}
