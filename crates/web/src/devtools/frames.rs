//! Frames as the client sees them: their documents are part of the tree of the page, and what has
//! a number or name has one that is unique among all documents.

use super::{Devtools, resources};
use crate::shared::*;
use nw_dom::NodeId;
use nw_inspect::{Client, Json, json};
use nw_js::Context;
use rustc_hash::FxHashMap;
use std::rc::{Rc, Weak};

/// The numbers the client has for nodes of any document. They are the same whether it knows the
/// node or not.
#[derive(Default)]
pub struct Numbers {
    /// By document and node. The list keeps the address of a document from being used again.
    of: FxHashMap<(usize, NodeId), u64>,
    nodes: Vec<(Weak<Shared>, NodeId)>,
}

/// A frame the client was told about.
pub struct Told {
    id: String,
    /// The one of the document it shows.
    devtools: Rc<Devtools>,
}

/// The document of a page and those of all frames in it, with what the client knows of each.
pub fn documents(s: &Rc<Shared>) -> Vec<(Rc<Shared>, Rc<Devtools>)> {
    let with = |s: Rc<Shared>| s.devtools.get().cloned().map(|d| (s, d));
    let mut all: Vec<_> = with(s.clone()).into_iter().collect();
    let mut i = 0;
    while let Some((s, _)) = all.get(i) {
        let inner: Vec<_> = s.frames.borrow().iter().filter_map(|f| with(f.shared()?)).collect();
        all.extend(inner);
        i += 1;
    }
    all
}

impl Numbers {
    pub fn of(&mut self, page: &Weak<Shared>, id: NodeId) -> u64 {
        *self.of.entry((page.as_ptr() as usize, id)).or_insert_with(|| {
            self.nodes.push((page.clone(), id));
            self.nodes.len() as u64
        })
    }
}

impl Devtools {
    pub fn number(&self, id: NodeId) -> u64 {
        self.numbers.borrow_mut().of(&self.page, id)
    }
    /// The node with a number, in any document.
    pub fn node(&self, number: u64) -> Option<(Rc<Shared>, NodeId)> {
        let (s, id) = self.numbers.borrow().nodes.get(number.checked_sub(1)? as usize).cloned()?;
        let s = s.upgrade()?;
        let there = s.doc().get(id).is_some();
        there.then_some((s, id))
    }

    /// The id of the frame this document is shown in.
    pub fn frame_id(&self, s: &Shared, c: &Client) -> String {
        let around = s.hooks.outer.as_ref().and_then(|o| Some(o.s.upgrade()?.devtools.get()?.number(o.element)));
        around.map_or_else(|| c.frame().to_owned(), |n| format!("{}.{n}", c.frame()))
    }

    /// The document a request is about: that of the node, style sheet or frame it names, or else
    /// the page.
    pub fn concerned(&self, ctx: &mut Context, s: &Rc<Shared>, c: &Client, p: &Json) -> (Rc<Shared>, Rc<Devtools>) {
        let sheet = p["styleSheetId"].as_str().or(p["edits"][0]["styleSheetId"].as_str()).unwrap_or("");
        let owner = sheet.strip_prefix("style:").and_then(|n| n.parse().ok());
        let node = [p["nodeId"].as_u64(), p["backendNodeId"].as_u64(), owner].into_iter().flatten().find_map(|n| self.node(n)).map(|n| n.0);
        let object = p["objectId"].as_str().and_then(|o| Some(node_of(&c.value(ctx, o).ok()?)?.s.clone()));
        let all = documents(s);
        let is = |s: &Rc<Shared>| node.as_ref().or(object.as_ref()).is_some_and(|n| Rc::ptr_eq(n, s));
        let named = |s: &Rc<Shared>, d: &Devtools| {
            !d.prefix.is_empty() && (sheet.starts_with(&d.prefix) || p["frameId"].as_str().is_some_and(|f| f == d.frame_id(s, c)))
        };
        let found = all.iter().find(|x| is(&x.0)).or_else(|| all.iter().find(|x| named(&x.0, &x.1)));
        found.unwrap_or(&all[0]).clone()
    }

    pub fn describe_frame(&self, s: &Shared, c: &Client) -> Json {
        let (url, id) = (s.location.href(), self.frame_id(s, c));
        let origin = crate::url::Url::parse(&url, None).map(|u| u.origin()).unwrap_or_default();
        let mut out = json!({ "id": id, "loaderId": self.loader_id(c), "url": url, "domainAndRegistry": "", "securityOrigin": origin,
            "mimeType": "text/html", "secureContextType": "SecureLocalhost", "crossOriginIsolatedContextType": "NotIsolated", "gatedAPIFeatures": [] });
        if let Some((outer, o)) = s.hooks.outer.as_ref().and_then(|o| Some((o.s.upgrade()?, o))) {
            out["parentId"] = outer.devtools.get().map(|d| d.frame_id(&outer, c)).into();
            out["name"] = outer.doc().attr(o.element, "name").unwrap_or("").into();
        }
        out
    }
    /// Tells loads of a frame apart. For the page, clients expect it to be the id of the request too.
    pub fn loader_id(&self, c: &Client) -> String {
        format!("{}{}", self.prefix, c.context())
    }

    /// Tells the client which frames there are now.
    pub fn flush_frames(&self, s: &Rc<Shared>, c: &Client) {
        let now = documents(s);
        let mut told = self.told.borrow_mut();
        let gone: Vec<_> = told.extract_if(.., |t| !now.iter().any(|n| Rc::ptr_eq(&n.1, &t.devtools))).collect();
        let on = c.enabled("Page");
        for t in &gone {
            t.devtools.forget_sheets(c);
            if on && !now.iter().any(|(s, d)| d.frame_id(s, c) == t.id) {
                c.event("Page.frameDetached", json!({ "frameId": t.id, "reason": "remove" }));
            }
        }
        for (s, d) in &now[1..] {
            if told.iter().any(|t| Rc::ptr_eq(&t.devtools, d)) {
                continue;
            }
            let frame = d.describe_frame(s, c);
            let id = d.frame_id(s, c);
            if c.enabled("DOM") {
                s.doc_mut().record_mutations(true);
            }
            if on {
                if !gone.iter().any(|t| t.id == id) {
                    c.event("Page.frameAttached", json!({ "frameId": id, "parentFrameId": frame["parentId"] }));
                }
                c.event("Page.frameNavigated", json!({ "frame": frame, "type": "Navigation" }));
                c.event("Page.frameStoppedLoading", json!({ "frameId": id }));
            }
            told.push(Told { id, devtools: d.clone() });
        }
    }

    /// The frame and those inside with what they loaded.
    pub fn frame_tree(&self, s: &Rc<Shared>, c: &Client) -> Json {
        let inner: Vec<_> = s.frames.borrow().iter().filter_map(|f| f.shared()).collect();
        let inner: Vec<_> = inner.iter().filter_map(|s| Some(s.devtools.get()?.frame_tree(s, c))).collect();
        let mut out = json!({ "frame": self.describe_frame(s, c), "resources": resources(s) });
        if !inner.is_empty() {
            out["childFrames"] = inner.into();
        }
        out
    }
}

impl Shared {
    /// Where the document is in the viewport of the page around all frames.
    pub fn offset(&self) -> (f32, f32) {
        let around = self.hooks.outer.as_ref().and_then(|o| {
            let s = o.s.upgrade()?;
            Some((s.content_rect(o.element)?, s.offset()))
        });
        around.map_or((0.0, 0.0), |(r, (x, y))| (r.x + x, r.y + y))
    }
}

/// The node at a point of the viewport, in a frame if one is there.
pub fn node_at(s: &Rc<Shared>, x: f64, y: f64) -> Option<(Rc<Shared>, NodeId)> {
    let hit = s.hit_test(x, y)?.node;
    let inside = || {
        let (f, r) = (s.frame_of(hit)?.shared()?, s.content_rect(hit)?);
        node_at(&f, x - r.x as f64, y - r.y as f64)
    };
    inside().or_else(|| Some((s.clone(), hit)))
}
