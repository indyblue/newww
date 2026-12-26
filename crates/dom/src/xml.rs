//! XML parsing. Namespaces, comments, processing instructions and the entities a document declares
//! itself; external entities and validation are left out.

use crate::tree::{Attribute, Doctype, Document, NodeId};
use html5ever::{LocalName, Namespace, Prefix, QualName, ns};
use rustc_hash::FxHashMap;

/// Entities may refer to others. Stops the ones that would grow without end.
const ERROR_NS: &str = "http://www.mozilla.org/newlayout/xml/parsererror.xml";
const MAX_EXPANSION: usize = 1 << 20;

struct Parser<'a> {
    text: &'a str,
    at: usize,
    entities: FxHashMap<String, String>,
    expanded: usize,
}
/// Namespaces declared on an element, by prefix.
type Declared<'a> = Vec<(Option<&'a str>, Namespace)>;
type Parsed<T> = Result<T, String>;

fn is_name_start(c: char) -> bool {
    c.is_alphabetic() || c == '_' || c == ':'
}
fn is_name_char(c: char) -> bool {
    is_name_start(c) || c.is_numeric() || matches!(c, '-' | '.' | '\u{b7}' | '\u{300}'..='\u{36f}' | '\u{203f}' | '\u{2040}')
}
fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r')
}
fn is_char(c: char) -> bool {
    !matches!(c, '\0'..='\x08' | '\x0b' | '\x0c' | '\x0e'..='\x1f' | '\u{fffe}' | '\u{ffff}')
}

impl<'a> Parser<'a> {
    fn rest(&self) -> &'a str {
        &self.text[self.at..]
    }
    fn eat(&mut self, s: &str) -> bool {
        let found = self.rest().starts_with(s);
        if found {
            self.at += s.len();
        }
        found
    }
    fn expect(&mut self, s: &str) -> Parsed<()> {
        if self.eat(s) { Ok(()) } else { Err(format!("expected '{s}'")) }
    }
    fn take(&mut self, f: impl Fn(char) -> bool) -> &'a str {
        let rest = self.rest();
        let end = rest.find(|c| !f(c)).unwrap_or(rest.len());
        self.at += end;
        &rest[..end]
    }
    fn space(&mut self) -> bool {
        !self.take(is_space).is_empty()
    }
    fn need_space(&mut self) -> Parsed<()> {
        if self.space() { Ok(()) } else { Err("space required".into()) }
    }
    /// Everything up to `end`, which is skipped.
    fn until(&mut self, end: &str) -> Parsed<&'a str> {
        let rest = self.rest();
        let n = rest.find(end).ok_or_else(|| format!("'{end}' is missing"))?;
        self.at += n + end.len();
        Ok(&rest[..n])
    }
    fn name(&mut self) -> Parsed<&'a str> {
        if !self.rest().starts_with(is_name_start) {
            return Err("invalid name".into());
        }
        Ok(self.take(is_name_char))
    }
    fn quoted(&mut self) -> Parsed<&'a str> {
        let quote = if self.eat("\"") { "\"" } else { self.expect("'").map(|()| "'")? };
        self.until(quote)
    }

    /// Text with its references replaced. `attribute` turns white space into spaces.
    fn resolve(&mut self, text: &str, attribute: bool, depth: usize) -> Parsed<String> {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(i) = rest.find(['&', '\t', '\n', '\r']) {
            out.push_str(&rest[..i]);
            let c = rest.as_bytes()[i];
            rest = &rest[i + 1..];
            if c != b'&' {
                if c == b'\r' {
                    rest = rest.strip_prefix('\n').unwrap_or(rest);
                }
                out.push(if attribute { ' ' } else if c == b'\r' { '\n' } else { c as char });
                continue;
            }
            let (name, after) = rest.split_once(';').ok_or("';' is missing after an entity")?;
            rest = after;
            if let Some(number) = name.strip_prefix('#') {
                let n = match number.strip_prefix('x') {
                    Some(hex) => u32::from_str_radix(hex, 16),
                    None => number.parse(),
                };
                out.push(n.ok().and_then(char::from_u32).filter(|&c| is_char(c)).ok_or("invalid character reference")?);
                continue;
            }
            match name {
                "lt" => out.push('<'),
                "gt" => out.push('>'),
                "amp" => out.push('&'),
                "quot" => out.push('"'),
                "apos" => out.push('\''),
                _ => {
                    let value = self.entities.get(name).cloned().ok_or_else(|| format!("Entity '{name}' not defined"))?;
                    self.expanded += value.len();
                    if depth > 16 || self.expanded > MAX_EXPANSION {
                        return Err(format!("Entity '{name}' refers to too many others"));
                    }
                    out.push_str(&self.resolve(&value, attribute, depth + 1)?);
                }
            }
        }
        out.push_str(rest);
        Ok(out)
    }

    fn doctype(&mut self) -> Parsed<Doctype> {
        self.need_space()?;
        let mut d = Doctype { name: self.name()?.to_owned(), ..Default::default() };
        self.space();
        if self.eat("PUBLIC") {
            self.need_space()?;
            d.public_id = self.quoted()?.to_owned();
            self.need_space()?;
            d.system_id = self.quoted()?.to_owned();
        } else if self.eat("SYSTEM") {
            self.need_space()?;
            d.system_id = self.quoted()?.to_owned();
        }
        self.space();
        if self.eat("[") {
            loop {
                self.space();
                if self.eat("]") {
                    break;
                } else if self.eat("<!--") {
                    self.until("-->")?;
                } else if self.eat("<!ENTITY") {
                    self.need_space()?;
                    // Those for the declarations themselves, and external ones, are ignored.
                    let ignored = self.eat("%");
                    self.space();
                    let name = self.name()?.to_owned();
                    self.need_space()?;
                    if !ignored && self.rest().starts_with(['"', '\'']) {
                        let value = self.quoted()?.to_owned();
                        self.entities.entry(name).or_insert(value);
                    }
                    self.declaration()?;
                } else if self.eat("<") {
                    self.declaration()?;
                } else if self.eat("%") {
                    self.until(";")?;
                } else {
                    return Err("invalid document type declaration".into());
                }
            }
            self.space();
        }
        self.expect(">")?;
        Ok(d)
    }
    /// The rest of a declaration nobody is interested in.
    fn declaration(&mut self) -> Parsed<()> {
        loop {
            self.take(|c| !matches!(c, '"' | '\'' | '>'));
            if self.eat(">") {
                return Ok(());
            }
            self.quoted()?;
        }
    }
    fn instruction(&mut self, doc: &mut Document) -> Parsed<NodeId> {
        let target = self.name()?;
        if target.eq_ignore_ascii_case("xml") {
            return Err("XML declaration allowed only at the start of the document".into());
        }
        if !self.space() && !self.rest().starts_with("?>") {
            return Err("space required".into());
        }
        let data = self.until("?>")?;
        Ok(doc.create_instruction(target, data))
    }
    fn comment(&mut self, doc: &mut Document) -> Parsed<NodeId> {
        let text = self.until("--")?;
        self.expect(">")?;
        Ok(doc.create_comment(text))
    }

    /// Attributes of a start tag as written, up to its end.
    fn attributes(&mut self) -> Parsed<Vec<(&'a str, String)>> {
        let mut attrs: Vec<(&str, String)> = Vec::new();
        while self.space() && !self.rest().starts_with(['>', '/']) {
            let name = self.name()?;
            self.space();
            self.expect("=")?;
            self.space();
            let value = self.quoted()?;
            if value.contains('<') {
                return Err("'<' is not allowed in attribute values".into());
            }
            if attrs.iter().any(|a| a.0 == name) {
                return Err(format!("Attribute {name} redefined"));
            }
            attrs.push((name, self.resolve(value, true, 0)?));
        }
        Ok(attrs)
    }

    fn document(&mut self, doc: &mut Document, root: NodeId) -> Parsed<()> {
        self.eat("\u{feff}");
        if self.rest().starts_with("<?xml") && self.rest()[5..].starts_with(is_space) {
            self.until("?>")?;
        }
        // Open elements, each with its name as written and the namespaces declared on it.
        let mut open: Vec<(NodeId, &str, Declared)> = Vec::new();
        let mut done = false;
        while !self.rest().is_empty() {
            let parent = open.last().map_or(root, |o| o.0);
            if self.eat("<!--") {
                let n = self.comment(doc)?;
                doc.append(parent, n);
            } else if self.eat("<?") {
                let n = self.instruction(doc)?;
                doc.append(parent, n);
            } else if !open.is_empty() && self.eat("<![CDATA[") {
                let n = doc.create_text(self.until("]]>")?);
                doc.append(parent, n);
            } else if self.eat("<!DOCTYPE") {
                if done || !open.is_empty() || doc.children(root).any(|c| matches!(doc.node(c).kind, crate::NodeKind::Doctype(_))) {
                    return Err("misplaced document type declaration".into());
                }
                let d = self.doctype()?;
                let n = doc.create_doctype(d);
                doc.append(root, n);
            } else if self.eat("</") {
                let name = self.name()?;
                self.space();
                self.expect(">")?;
                match open.pop() {
                    Some((_, n, _)) if n == name => done = open.is_empty(),
                    Some((_, n, _)) => return Err(format!("Opening and ending tag mismatch: {n} and {name}")),
                    None => return Err(format!("nothing to end with {name}")),
                }
            } else if self.eat("<") {
                if done {
                    return Err("Extra content at the end of the document".into());
                }
                let name = self.name()?;
                let attrs = self.attributes()?;
                let empty = self.eat("/");
                self.expect(">")?;
                let declared: Vec<_> = attrs
                    .iter()
                    .filter_map(|(k, v)| match k.strip_prefix("xmlns") {
                        Some("") => Some((None, Namespace::from(v.as_str()))),
                        Some(p) => Some((Some(p.strip_prefix(':')?), Namespace::from(v.as_str()))),
                        None => None,
                    })
                    .collect();
                if declared.iter().any(|(p, ns)| p.is_some() && ns.is_empty()) {
                    return Err("a namespace prefix cannot be undeclared".into());
                }
                let find = |prefix: Option<&str>| {
                    let all = declared.iter().rev().chain(open.iter().rev().flat_map(|o| o.2.iter().rev()));
                    let found = all.into_iter().find(|(p, _)| *p == prefix).map(|(_, ns)| ns.clone());
                    found.or_else(|| match prefix {
                        None => Some(ns!()),
                        Some("xml") => Some(ns!(xml)),
                        Some("xmlns") => Some(ns!(xmlns)),
                        Some(_) => None,
                    })
                };
                let qualify = |name: &str, attribute: bool| -> Parsed<QualName> {
                    let Some((prefix, local)) = name.split_once(':') else {
                        let ns = match name {
                            "xmlns" if attribute => ns!(xmlns),
                            _ if attribute => ns!(),
                            _ => find(None).unwrap_or_default(),
                        };
                        return Ok(QualName::new(None, ns, LocalName::from(name)));
                    };
                    if prefix.is_empty() || !local.starts_with(is_name_start) || local.contains(':') {
                        return Err(format!("invalid name {name}"));
                    }
                    let ns = find(Some(prefix)).ok_or_else(|| format!("Namespace prefix {prefix} for {local} is not defined"))?;
                    Ok(QualName::new(Some(Prefix::from(prefix)), ns, LocalName::from(local)))
                };
                let element = qualify(name, false)?;
                let mut list: Vec<Attribute> = Vec::with_capacity(attrs.len());
                for (k, value) in attrs {
                    let name = qualify(k, true)?;
                    if list.iter().any(|a| a.name.ns == name.ns && a.name.local == name.local) {
                        return Err(format!("Attribute {k} redefined"));
                    }
                    list.push(Attribute { name, value });
                }
                let id = doc.create_element_with(element, list);
                doc.append(parent, id);
                if empty {
                    done = open.is_empty();
                } else {
                    let content = doc.element(id).and_then(|e| e.template_content()).unwrap_or(id);
                    open.push((content, name, declared));
                }
            } else {
                let text = self.take(|c| c != '<');
                if open.is_empty() {
                    if !text.chars().all(is_space) {
                        return Err(if done { "Extra content at the end of the document" } else { "Start tag expected, '<' not found" }.into());
                    }
                    continue;
                }
                if text.contains("]]>") {
                    return Err("']]>' not allowed in content".into());
                }
                let text = self.resolve(text, false, 0)?;
                let n = doc.create_text(&text);
                doc.append(parent, n);
            }
        }
        match open.last() {
            Some((_, name, _)) => Err(format!("Premature end of data in tag {name}")),
            None if !done => Err("Document is empty".into()),
            None => Ok(()),
        }
    }
}

pub fn is_name(name: &str) -> bool {
    name.starts_with(is_name_start) && name.chars().all(is_name_char)
}

impl Document {
    /// Parses XML into an empty document node. If it is not well-formed the document consists of a
    /// `<parsererror>`, as in browsers.
    pub fn parse_xml_into(&mut self, root: NodeId, text: &str) {
        let Err(why) = self.try_parse_xml(root, text) else { return };
        let ns = Namespace::from(ERROR_NS);
        let e = self.create_element_ns(QualName::new(None, ns, LocalName::from("parsererror")));
        let t = self.create_text(&format!("XML Parsing Error: {why}"));
        self.append(e, t);
        self.replace_children(root, Some(e));
    }
    /// As [`Self::parse_xml_into`], but leaves it to the caller what to do about errors.
    pub fn try_parse_xml(&mut self, root: NodeId, text: &str) -> Result<(), String> {
        let recording = std::mem::replace(&mut self.track.record_mutations, false);
        let mut p = Parser { text, at: 0, entities: FxHashMap::default(), expanded: 0 };
        let end = match text.find(|c| !is_char(c)) {
            Some(at) => {
                p.at = at;
                Err("invalid character".to_owned())
            }
            None => p.document(self, root),
        };
        self.track.record_mutations = recording;
        end.map_err(|why| {
            let before = &text[..p.at];
            let line = before.matches('\n').count() + 1;
            let column = before.rsplit('\n').next().unwrap_or("").chars().count() + 1;
            format!("error on line {line} at column {column}: {why}")
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(xml: &str) -> String {
        let mut doc = Document::new();
        let root = doc.create_document();
        doc.parse_xml_into(root, xml);
        doc.outer_html(root)
    }

    #[test]
    fn well_formed() {
        assert_eq!(text("<?xml version='1.0'?>\n<!-- c --><a x='1&lt;2\n'><b/>t&#65;<![CDATA[<c>]]></a>\n"), "<!-- c --><a x=\"1&lt;2 \"><b></b>tA&lt;c&gt;</a>");
        assert_eq!(text("<!DOCTYPE svg PUBLIC 'p' 's' [<!ENTITY ns 'urn:x'> <!ELEMENT a (b, 'c>')>]><p:a xmlns:p='&ns;' p:b=''/>"), "<!DOCTYPE svg><p:a xmlns:p=\"urn:x\" p:b=\"\"></p:a>");
        let mut doc = Document::new();
        let root = doc.create_document();
        doc.parse_xml_into(root, "<a xmlns='urn:a'><B xmlns=''/><c/></a>");
        let ns: Vec<_> = doc.descendants(root).map(|n| doc.element(n).unwrap().name().ns.to_string()).collect();
        assert_eq!(ns, ["urn:a", "", "urn:a"]);
    }

    #[test]
    fn errors() {
        for bad in [
            "", "x", "<a>", "<a></b>", "<a/><b/>", "<a b=c/>", "<a b='1' b='2'/>", "<x:a/>", "<a>&nbsp;</a>", "<a b='<'/>", "< a/>", "<a><!-- -- --></a>",
            "<!DOCTYPE a [<!ENTITY x '&x;'>]><a>&x;</a>", "<a/>x", "<a>\x01</a>",
        ] {
            assert!(text(bad).contains("<parsererror"), "{bad}");
        }
    }
}
