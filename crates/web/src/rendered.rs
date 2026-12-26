//! Text as the reader sees it: `innerText`, and what is copied from a selection.

use crate::range::Point;
use crate::shared::Shared;
use nw_dom::values::{Display, TextTransform, Visibility, WhiteSpaceCollapse};
use nw_dom::{ComputedStyle, Document, NodeId, NodeKind, StyleEngine};
use std::rc::Rc;

/// The rendered text below a node, or only the part between two points. All of the text if the node is not rendered.
pub fn text(s: &Shared, id: NodeId, part: Option<(Point, Point)>) -> String {
    s.update_styles();
    let (doc, styles) = (s.doc(), s.styles.borrow());
    let is_rendered = doc.composed_ancestors(id).all(|n| doc.element(n).is_none() || styles.style_of(n).is_some_and(|s| !s.layout.display.is_none()));
    if !doc.is_connected(id) || !is_rendered {
        return doc.text_content(id);
    }
    let mut w = Writer { doc: &doc, styles: &styles, part, out: String::new(), breaks: 0, skips_space: true, ends_in_space: false };
    if !doc.element(id).is_some_and(|e| is_replaced(e.local_name())) {
        w.children(id);
    }
    w.break_lines(0);
    w.out
}

/// Elements whose content is not text of the page.
fn is_replaced(name: &str) -> bool {
    matches!(name, "input" | "textarea" | "img" | "canvas" | "video" | "audio" | "iframe" | "object" | "embed" | "meter" | "progress")
}

struct Writer<'a> {
    doc: &'a Document,
    styles: &'a StyleEngine,
    part: Option<(Point, Point)>,
    out: String,
    /// Line breaks due before the next text.
    breaks: usize,
    /// White space collapses with what is before it.
    skips_space: bool,
    /// The last space goes away at the end of a line.
    ends_in_space: bool,
}
impl Writer<'_> {
    fn push(&mut self, c: char) {
        if !self.out.is_empty() {
            self.out.extend(std::iter::repeat_n('\n', self.breaks));
        }
        self.breaks = 0;
        self.out.push(c);
        (self.skips_space, self.ends_in_space) = (false, false);
    }
    fn end_line(&mut self) {
        if std::mem::take(&mut self.ends_in_space) {
            self.out.pop();
        }
        self.skips_space = true;
    }
    fn break_lines(&mut self, n: usize) {
        self.end_line();
        self.breaks = self.breaks.max(n);
    }
    fn text(&mut self, text: &str, style: &ComputedStyle) {
        use WhiteSpaceCollapse as W;
        if style.inherited.visibility != Visibility::Visible {
            return;
        }
        let (mode, transform) = (style.text.white_space_collapse, style.text.transform);
        let collapses = matches!(mode, W::Collapse | W::PreserveBreaks);
        for c in text.chars() {
            match c {
                '\n' | '\r' if mode != W::Collapse => {
                    if collapses {
                        self.end_line();
                    }
                    self.push('\n');
                    self.skips_space = true;
                }
                ' ' | '\t' | '\n' | '\r' if collapses => {
                    if !self.skips_space {
                        self.push(' ');
                        (self.skips_space, self.ends_in_space) = (true, true);
                    }
                }
                _ => {
                    let starts_word = !self.out.ends_with(|b: char| b.is_alphanumeric() || b == '\'') || self.breaks > 0;
                    match transform {
                        TextTransform::Uppercase => c.to_uppercase().for_each(|c| self.push(c)),
                        TextTransform::Lowercase => c.to_lowercase().for_each(|c| self.push(c)),
                        TextTransform::Capitalize if starts_word => c.to_uppercase().for_each(|c| self.push(c)),
                        _ => self.push(c),
                    }
                }
            }
        }
    }
    fn children(&mut self, parent: NodeId) {
        let styles = self.styles;
        let is_closed = self.doc.element(parent).is_some_and(|e| e.is("details") && !e.has_attr("open"));
        for id in self.doc.children(parent) {
            if is_closed && !self.doc.element(id).is_some_and(|e| e.is("summary")) {
                continue;
            }
            let clipped = self.part.map(|(a, b)| crate::range::clip(self.doc, id, a, b));
            if clipped == Some(None) {
                continue;
            }
            match &self.doc.node(id).kind {
                NodeKind::Text(t) => {
                    if let Some(style) = styles.style_of(parent) {
                        self.text(clipped.flatten().map_or(&**t, |r| &t[r]), style);
                    }
                }
                NodeKind::Element(e) => {
                    if e.is_svg() && matches!(&**e.local_name(), "defs" | "pattern" | "mask" | "clipPath" | "marker" | "symbol" | "title" | "desc" | "stop") {
                        continue;
                    }
                    if let Some(style) = styles.style_of(id).filter(|s| !s.layout.display.is_none()) {
                        self.element(id, e.local_name(), style);
                    }
                }
                _ => {}
            }
        }
    }
    fn element(&mut self, id: NodeId, name: &str, style: &Rc<ComputedStyle>) {
        use Display as D;
        let display = style.layout.display;
        if name == "br" {
            self.end_line();
            self.push('\n');
            self.skips_space = true;
            return;
        }
        let gap = match display {
            _ if name == "p" => 2,
            D::TableCell | D::Contents => 0,
            // Options have no boxes of their own.
            _ if name == "option" || name == "optgroup" => 1,
            d => !d.is_inline_level() as usize,
        };
        if gap > 0 {
            self.break_lines(gap);
        }
        let is_atomic = is_replaced(name) || display.is_inline_level() && display != D::Inline;
        if is_atomic {
            self.ends_in_space = false;
        }
        if !is_replaced(name) {
            self.skips_space |= is_atomic;
            self.children(id);
        }
        if gap > 0 {
            self.break_lines(gap);
        } else if display == D::TableCell {
            self.end_line();
            if self.doc.next_element(id).is_some() {
                self.push('\t');
                self.skips_space = true;
            }
        } else if is_atomic {
            if std::mem::take(&mut self.ends_in_space) && !is_replaced(name) {
                self.out.pop();
            }
            self.skips_space = false;
        }
    }
}
