//! Namespaces: writing trees as XML, and `lookupNamespaceURI()` with its relatives.

use nw_dom::{Document, NodeId, NodeKind, html::is_void, ns};

const XML: &str = "http://www.w3.org/XML/1998/namespace";
const XMLNS: &str = "http://www.w3.org/2000/xmlns/";

/// The element that knows the namespaces at a node.
fn context(doc: &Document, id: NodeId) -> Option<NodeId> {
    match doc.node(id).kind {
        NodeKind::Element(_) => Some(id),
        NodeKind::Document => doc.child_elements(id).next(),
        NodeKind::Doctype(_) | NodeKind::Fragment { .. } | NodeKind::Shadow(_) => None,
        _ => doc.parent_element(id),
    }
}
/// The prefix and namespace an attribute declares. The default namespace has an empty prefix.
fn declaration(a: &nw_dom::Attribute) -> Option<(&str, &str)> {
    let prefix = if a.name.prefix.is_some() { &*a.name.local } else { "" };
    (a.name.ns == ns!(xmlns)).then_some((prefix, &*a.value))
}
/// `lookupNamespaceURI()`; the prefix is empty for the default namespace.
pub fn namespace_at(doc: &Document, id: NodeId, prefix: &str) -> Option<String> {
    let start = context(doc, id)?;
    match prefix {
        "xml" => return Some(XML.into()),
        "xmlns" => return Some(XMLNS.into()),
        _ => {}
    }
    let found = doc.ancestors_or_self(start).filter_map(|n| doc.element(n)).find_map(|e| {
        if !e.namespace().is_empty() && e.prefix().map_or("", |p| &**p) == prefix {
            return Some(e.namespace().to_string());
        }
        e.attributes().iter().filter_map(declaration).find(|d| d.0 == prefix).map(|d| d.1.to_owned())
    });
    found.filter(|ns| !ns.is_empty())
}
/// `lookupPrefix()`
pub fn prefix_at(doc: &Document, id: NodeId, ns: &str) -> Option<String> {
    let start = context(doc, id)?;
    doc.ancestors_or_self(start).filter_map(|n| doc.element(n)).find_map(|e| {
        if &**e.namespace() == ns && let Some(p) = e.prefix() {
            return Some(p.to_string());
        }
        e.attributes().iter().filter_map(declaration).find(|d| !d.0.is_empty() && d.1 == ns).map(|d| d.0.to_owned())
    })
}

/// `XMLSerializer`: declares the namespaces a tree uses where it does not do so itself.
pub fn serialize(doc: &Document, id: NodeId) -> String {
    let mut w = Writer { doc, out: String::new(), scope: Vec::new(), made: 0 };
    w.node(id);
    w.out
}
struct Writer<'a> {
    doc: &'a Document,
    out: String,
    /// Prefixes and namespaces declared so far, innermost last.
    scope: Vec<(String, String)>,
    /// Number of prefixes made up.
    made: usize,
}
fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}
impl Writer<'_> {
    fn node(&mut self, id: NodeId) {
        let doc = self.doc;
        match &doc.node(id).kind {
            NodeKind::Element(e) => self.element(id, e),
            NodeKind::Document | NodeKind::Fragment { .. } | NodeKind::Shadow(_) => doc.children(id).for_each(|c| self.node(c)),
            NodeKind::Text(t) => self.out += &escape(t),
            NodeKind::Comment(t) => self.out += &format!("<!--{t}-->"),
            NodeKind::Instruction(target, data) => self.out += &format!("<?{target} {data}?>"),
            NodeKind::Doctype(d) => {
                self.out += &format!("<!DOCTYPE {}", d.name);
                match (&*d.public_id, &*d.system_id) {
                    ("", "") => {}
                    ("", system) => self.out += &format!(" SYSTEM \"{system}\""),
                    (public, "") => self.out += &format!(" PUBLIC \"{public}\""),
                    (public, system) => self.out += &format!(" PUBLIC \"{public}\" \"{system}\""),
                }
                self.out.push('>');
            }
        }
    }
    fn attribute(&mut self, name: &str, value: &str) {
        let value = escape(value).replace('"', "&quot;").replace('\t', "&#9;").replace('\n', "&#10;").replace('\r', "&#13;");
        self.out += &format!(" {name}=\"{value}\"");
    }
    fn declare(&mut self, prefix: &str, ns: &str) {
        self.scope.push((prefix.to_owned(), ns.to_owned()));
        self.attribute(&if prefix.is_empty() { "xmlns".to_owned() } else { format!("xmlns:{prefix}") }, ns);
    }
    fn lookup(&self, prefix: &str) -> &str {
        self.scope.iter().rev().find(|s| s.0 == prefix).map_or("", |s| &s.1)
    }
    /// A prefix that stands for a namespace, best the one the node already has.
    fn prefix(&self, ns: &str, own: Option<&str>) -> Option<String> {
        if ns == XML {
            return Some("xml".into());
        }
        let all = own.into_iter().chain(self.scope.iter().rev().map(|s| &*s.0));
        all.filter(|p| !p.is_empty()).find(|p| self.lookup(p) == ns).map(str::to_owned)
    }

    fn element(&mut self, id: NodeId, e: &nw_dom::Element) {
        let (outer, ns) = (self.scope.len(), &**e.namespace());
        let default = self.lookup("").to_owned();
        let declared: Vec<_> = e.attributes().iter().filter_map(declaration).filter(|d| !d.0.is_empty() && self.lookup(d.0) != d.1).collect();
        self.scope.extend(declared.iter().map(|d| (d.0.to_owned(), d.1.to_owned())));
        // Without a prefix the element decides what the default namespace is, otherwise an attribute may.
        let prefix = if ns == default { None } else { self.prefix(ns, e.prefix().map(|p| &**p)).or_else(|| e.prefix().map(|p| p.to_string())) };
        let name = prefix.iter().map(|p| format!("{p}:")).collect::<String>() + e.local_name();
        self.out += &format!("<{name}");
        match &prefix {
            Some(p) if p == "xml" || self.lookup(p) == ns => {}
            Some(p) => self.declare(p, ns),
            None if ns != default => self.declare("", ns),
            None => {}
        }
        for a in e.attributes() {
            let local = &*a.name.local;
            let own = a.name.prefix.as_deref();
            if let Some((p, value)) = declaration(a) {
                if p.is_empty() && prefix.is_some() {
                    self.declare("", value);
                } else if declared.iter().any(|d| d.0 == p) {
                    self.attribute(&format!("xmlns:{p}"), value);
                }
            } else if a.name.ns.is_empty() {
                // Scripts set it like any other attribute to make up for serializers that do not.
                if local != "xmlns" {
                    self.attribute(local, &a.value);
                }
            } else {
                let prefix = self.prefix(&a.name.ns, own).unwrap_or_else(|| {
                    let free = own.filter(|p| !p.is_empty() && self.scope[outer..].iter().all(|s| s.0 != *p)).map(str::to_owned);
                    let prefix = free.unwrap_or_else(|| {
                        self.made += 1;
                        format!("ns{}", self.made)
                    });
                    self.declare(&prefix, &a.name.ns);
                    prefix
                });
                self.attribute(&format!("{prefix}:{local}"), &a.value);
            }
        }
        let content = e.template_content().unwrap_or(id);
        if self.doc.node(content).first_child().is_none() && (!e.is_html() || is_void(e.local_name())) {
            self.out += if e.is_html() { " />" } else { "/>" };
        } else {
            self.out.push('>');
            self.doc.children(content).for_each(|c| self.node(c));
            self.out += &format!("</{name}>");
        }
        self.scope.truncate(outer);
    }
}
