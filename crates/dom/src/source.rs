//! Where things are in the text of a style sheet, for developer tools: rules and declarations with
//! their places, including those the parser rejects or that are commented out.

use crate::stylesheet::{DeclaredProperty, declare};
use std::ops::Range;
use std::rc::Rc;

/// A block with what is in front of it: a style rule, `@media` and so on.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Block {
    /// Selectors, or everything from the `@`.
    pub prelude: Range<usize>,
    /// Between the braces.
    pub body: Range<usize>,
    pub properties: Vec<Property>,
    pub blocks: Vec<Block>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Property {
    /// With the semicolon.
    pub range: Range<usize>,
    pub name: String,
    pub value: String,
    pub important: bool,
    /// Commented out.
    pub disabled: bool,
}

impl Property {
    /// The declarations it stands for, by name; `None` if it is unknown or invalid.
    pub fn longhands(&self) -> Option<Vec<(String, String)>> {
        let all = declare(&self.name, &self.value, self.important).filter(|_| !self.value.is_empty())?;
        Some(all.iter().map(|d| (d.property.name().to_owned(), d.css())).collect())
    }
    pub fn is_custom(&self) -> bool {
        self.name.starts_with("--")
    }
    /// Whether it stands for properties with other names.
    pub fn is_shorthand(&self) -> bool {
        declare(&self.name, "initial", false).is_some_and(|d| d.len() > 1 || matches!(&d[0].property, DeclaredProperty::Known(id) if id.name() != self.name))
    }
}

/// Everything in a sheet; `prelude` is empty.
pub fn scan(css: &str) -> Block {
    let mut s = Scanner { css, at: 0 };
    let mut all = s.body(false);
    all.body = 0..css.len();
    all
}

/// The declarations of a `style` attribute.
pub fn scan_style(css: &str) -> Vec<Property> {
    scan(css).properties
}

impl Block {
    /// The block whose prelude starts at a byte.
    pub fn find(&self, start: usize) -> Option<&Block> {
        let i = self.blocks.partition_point(|b| b.body.end < start);
        let b = self.blocks.get(i)?;
        if b.prelude.start == start { Some(b) } else { b.find(start) }
    }
    /// The blocks around a byte, from the outside in.
    pub fn around(&self, at: usize) -> Vec<&Block> {
        let mut out = vec![self];
        while let Some(b) = out.last().and_then(|o| o.blocks.iter().find(|b| b.prelude.start <= at && at < b.body.end)) {
            out.push(b);
        }
        out.remove(0);
        out
    }
}

/// Converts between bytes and lines with columns in UTF-16, both from 0.
pub struct Lines {
    pub text: Rc<str>,
    starts: Vec<usize>,
    /// Then columns are bytes, which matters where a whole sheet is on one line.
    ascii: bool,
}
impl Lines {
    pub fn new(text: impl Into<Rc<str>>) -> Self {
        let text = text.into();
        let b = text.as_bytes();
        let ends = |i: usize| matches!(b[i], b'\n' | b'\x0c') || b[i] == b'\r' && b.get(i + 1) != Some(&b'\n');
        let starts = std::iter::once(0).chain((0..b.len()).filter(|&i| ends(i)).map(|i| i + 1)).collect();
        Self { starts, ascii: text.is_ascii(), text }
    }
    pub fn place(&self, at: usize) -> (u32, u32) {
        let line = self.starts.partition_point(|s| *s <= at) - 1;
        let start = self.starts[line];
        let column = if self.ascii { at - start } else { self.text[start..at].encode_utf16().count() };
        (line as u32, column as u32)
    }
    pub fn byte(&self, (line, column): (u32, u32)) -> Option<usize> {
        let start = *self.starts.get(line as usize)?;
        if self.ascii {
            return Some((start + column as usize).min(self.text.len()));
        }
        let mut units = 0;
        for (i, c) in self.text[start..].char_indices() {
            if units >= column as usize {
                return Some(start + i);
            }
            units += c.len_utf16();
        }
        Some(self.text.len())
    }
}

struct Scanner<'a> {
    css: &'a str,
    at: usize,
}

impl Scanner<'_> {
    fn byte(&self, i: usize) -> u8 {
        self.css.as_bytes().get(i).copied().unwrap_or(0)
    }
    fn skip_comment(&mut self) {
        self.at = self.css.get(self.at + 2..).and_then(|r| r.find("*/")).map_or(self.css.len(), |i| self.at + i + 4);
    }
    fn is_comment(&self) -> bool {
        self.byte(self.at) == b'/' && self.byte(self.at + 1) == b'*'
    }
    /// Moves past one token, or a whole bracketed group.
    fn skip(&mut self) {
        let c = self.byte(self.at);
        if self.is_comment() {
            return self.skip_comment();
        }
        self.at += 1;
        match c {
            b'\\' => self.at += 1,
            b'"' | b'\'' => {
                while self.at < self.css.len() && !matches!(self.byte(self.at), b'\n') {
                    let b = self.byte(self.at);
                    self.at += if b == b'\\' { 2 } else { 1 };
                    if b == c {
                        break;
                    }
                }
            }
            b'(' | b'[' | b'{' => {
                let url = c == b'(' && self.at > 4 && self.css.as_bytes()[self.at - 4..self.at - 1].eq_ignore_ascii_case(b"url");
                let quoted = matches!(self.css.as_bytes()[self.at..].iter().find(|b| !b.is_ascii_whitespace()), Some(b'"' | b'\''));
                if url && !quoted {
                    // Anything may be in there.
                    while self.at < self.css.len() && self.byte(self.at) != b')' {
                        self.at += if self.byte(self.at) == b'\\' { 2 } else { 1 };
                    }
                    self.at += 1;
                    return;
                }
                let end = match c {
                    b'(' => b')',
                    b'[' => b']',
                    _ => b'}',
                };
                while self.at < self.css.len() && self.byte(self.at) != end {
                    self.skip();
                }
                self.at += 1;
            }
            _ => {}
        }
    }

    /// Declarations and blocks up to a closing brace or the end.
    fn body(&mut self, inner: bool) -> Block {
        let mut out = Block::default();
        let from = self.at;
        while self.at < self.css.len() {
            let c = self.byte(self.at);
            if c == b'}' && inner {
                break;
            }
            if c.is_ascii_whitespace() || matches!(c, b';' | b'}') {
                self.at += 1;
                continue;
            }
            if self.is_comment() {
                let start = self.at;
                self.skip_comment();
                let end = self.at.min(self.css.len());
                let text = self.css[start..end].trim_start_matches("/*").trim_end_matches("*/");
                if let Some(p) = property(text).filter(|p| p.longhands().is_some()) {
                    out.properties.push(Property { range: start..end, disabled: true, ..p });
                }
                continue;
            }
            if self.css[self.at..].starts_with("<!--") || self.css[self.at..].starts_with("-->") {
                self.at += if c == b'<' { 4 } else { 3 };
                continue;
            }
            let start = self.at;
            let custom = self.css[start..].starts_with("--");
            while self.at < self.css.len() && !matches!(self.byte(self.at), b';' | b'}') && (custom || self.byte(self.at) != b'{') {
                self.skip();
            }
            self.at = self.at.min(self.css.len());
            while !self.css.is_char_boundary(self.at) {
                self.at += 1;
            }
            if self.byte(self.at) == b'{' {
                let prelude = start..start + self.css[start..self.at].trim_end().len();
                self.at += 1;
                let body = self.at;
                let mut b = self.body(true);
                b.prelude = prelude;
                b.body = body..self.at.min(self.css.len());
                self.at += 1;
                out.blocks.push(b);
            } else {
                let text = &self.css[start..self.at];
                let mut end = start + text.trim_end().len();
                if self.byte(self.at) == b';' {
                    self.at += 1;
                    end = self.at;
                }
                if let Some(p) = property(text) {
                    out.properties.push(Property { range: start..end, ..p });
                }
            }
        }
        out.body = from..self.at.min(self.css.len());
        out
    }
}

/// Reads `name: value !important`.
fn property(text: &str) -> Option<Property> {
    let (name, value) = text.split_once(':')?;
    let name = name.trim();
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_') || !b.is_ascii()) {
        return None;
    }
    let mut value = value.trim().trim_end_matches(';').trim_end();
    let mut important = false;
    if let Some((v, word)) = value.rsplit_once('!')
        && word.trim().eq_ignore_ascii_case("important")
    {
        (value, important) = (v.trim_end(), true);
    }
    Some(Property { name: name.to_owned(), value: value.to_owned(), important, ..Property::default() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_and_properties() {
        let css = "/* a */ .é{color:red;--x:{a;b};/* margin: 1px; */ width : calc( 1px ) !important; bogus: 1}\n@media (x) {\n  a { b { top: 0 } left: url(a;b}c) } }\n@import 'x;y'; i::after{content:'}'}";
        let all = scan(css);
        let text = |r: &Range<usize>| &css[r.clone()];
        assert_eq!(all.blocks.iter().map(|b| text(&b.prelude)).collect::<Vec<_>>(), [".é", "@media (x)", "i::after"]);
        let p = &all.blocks[0].properties;
        assert_eq!(p.iter().map(|p| (&*p.name, &*p.value, p.important, p.disabled)).collect::<Vec<_>>(), [
            ("color", "red", false, false),
            ("--x", "{a;b}", false, false),
            ("margin", "1px", false, true),
            ("width", "calc( 1px )", true, false),
            ("bogus", "1", false, false),
        ]);
        assert_eq!((text(&p[0].range), text(&p[2].range), text(&p[4].range)), ("color:red;", "/* margin: 1px; */", "bogus: 1"));
        assert!(p[2].is_shorthand() && !p[0].is_shorthand());
        assert_eq!((p[2].longhands().unwrap().len(), p[4].longhands()), (4, None));
        let a = &all.blocks[1].blocks[0];
        assert_eq!((text(&a.blocks[0].properties[0].range), text(&a.properties[0].range)), ("top: 0", "left: url(a;b}c)"));
        assert_eq!(text(&all.blocks[2].body), "content:'}'");
        let lines = Lines::new(css);
        let at = a.prelude.start;
        assert_eq!((lines.place(at), lines.byte((2, 2))), ((2, 2), Some(at)));
        assert_eq!(all.find(at), Some(a));
        assert_eq!(all.around(at).len(), 2);
        // Unfinished text must not break anything.
        for i in (0..css.len()).filter(|i| css.is_char_boundary(*i)) {
            scan(&css[..i]);
            scan(&css[i..]);
        }
    }
}
