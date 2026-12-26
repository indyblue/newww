//! The `CSS` domain: which rules an element gets its style from, and editing them.

use super::{Answer, Devtools, text};
use crate::shared::*;
use nw_dom::source::{Block, Lines, Property, scan, scan_style};
use nw_dom::stylesheet::{DeclarationBlock, Origin, Rule, StyleRule, StyleSheet};
use nw_dom::{ElementState, NodeId, PseudoElement, SheetId, SheetRef, StyleEngine};
use nw_inspect::{Client, Json, json};
use nw_js::Context;
use rustc_hash::FxHashMap;
use std::ops::Range;
use std::rc::Rc;

#[derive(Default)]
pub struct Sheets {
    /// Those the client heard of, with the version it heard of.
    known: Vec<(SheetRef, u64)>,
    texts: FxHashMap<SheetRef, (u64, Rc<Text>)>,
    /// Made by the client.
    own: Vec<SheetId>,
}

/// The text of a sheet and what is where in it.
struct Text {
    lines: Lines,
    all: Block,
    /// If the text was made from the rules instead of the other way round: the rules as they
    /// would be read from it, to know their places.
    copy: Option<StyleSheet>,
}
impl Text {
    fn new(styles: &StyleEngine, at: &SheetRef) -> Text {
        if let Some(css) = styles.source(at) {
            return Text { all: scan(&css), lines: Lines::new(css), copy: None };
        }
        let rules = styles.sheet_at(at).map(|s| s.rules.iter().map(|r| r.css_text() + "\n").collect::<String>()).unwrap_or_default();
        Text { all: scan(&rules), copy: Some(StyleSheet::parse(&rules, Origin::Author)), lines: Lines::new(rules) }
    }
    fn css(&self) -> &Rc<str> {
        &self.lines.text
    }
    /// The block of the rule at a path.
    fn block(&self, sheet: &StyleSheet, path: &[usize]) -> Option<&Block> {
        let Rule::Style(r) = self.copy.as_ref().unwrap_or(sheet).rule(path)? else { return None };
        self.all.find(self.lines.byte(r.place?)?)
    }
}

/// A sheet or `style` attribute the client names.
enum Subject {
    Sheet(SheetRef),
    Inline(NodeId),
}

fn range(lines: &Lines, r: &Range<usize>) -> Json {
    let ((l0, c0), (l1, c1)) = (lines.place(r.start), lines.place(r.end));
    json!({ "startLine": l0, "startColumn": c0, "endLine": l1, "endColumn": c1 })
}
fn bytes(lines: &Lines, r: &Json) -> Result<Range<usize>, String> {
    let at = |l: &str, c: &str| lines.byte((r[l].as_u64()? as u32, r[c].as_u64()? as u32));
    let (from, to) = (at("startLine", "startColumn"), at("endLine", "endColumn"));
    from.zip(to).filter(|(a, b)| a <= b).map(|(a, b)| a..b).ok_or_else(|| "Specified range is out of bounds".into())
}

fn property(css: &str, p: &Property, lines: Option<&Lines>) -> Json {
    let known = p.longhands();
    let mut out = json!({ "name": p.name, "value": p.value, "implicit": false, "parsedOk": known.is_some(), "disabled": p.disabled, "text": &css[p.range.clone()] });
    if p.important {
        out["important"] = true.into();
    }
    if let Some(l) = lines {
        out["range"] = range(l, &p.range);
    }
    if let Some(all) = known.filter(|_| p.is_shorthand()) {
        out["longhandProperties"] = all.into_iter().map(|(name, value)| json!({ "name": name, "value": value })).collect();
    }
    out
}
/// A `CSSStyle` with places.
fn placed_style(id: &str, lines: &Lines, body: &Range<usize>, properties: &[Property]) -> Json {
    let list: Vec<_> = properties.iter().map(|p| property(&lines.text, p, Some(lines))).collect();
    json!({ "styleSheetId": id, "cssProperties": list, "shorthandEntries": [], "cssText": &lines.text[body.clone()], "range": range(lines, body) })
}
/// One that cannot be edited.
fn plain_style(b: &DeclarationBlock) -> Json {
    let css = b.css_text();
    let list: Vec<_> = scan_style(&css).iter().map(|p| property(&css, p, None)).collect();
    json!({ "cssProperties": list, "shorthandEntries": [], "cssText": css })
}

/// The parts of a list of selectors, which are where the commas outside of brackets are.
fn selectors(css: &str, prelude: &Range<usize>) -> Vec<Range<usize>> {
    let (mut out, mut from, mut depth, mut quote) = (Vec::new(), prelude.start, 0, None);
    let mut chars = css[prelude.clone()].char_indices();
    while let Some((i, c)) = chars.next() {
        match (quote, c) {
            (_, '\\') => drop(chars.next()),
            (Some(q), _) if q == c => quote = None,
            (Some(_), _) => {}
            (_, '"' | '\'') => quote = Some(c),
            (_, '(' | '[') => depth += 1,
            (_, ')' | ']') => depth -= 1,
            (_, ',') if depth == 0 => {
                out.push(from..prelude.start + i);
                from = prelude.start + i + 1;
            }
            _ => {}
        }
    }
    out.push(from..prelude.end);
    out.iter().map(|r| trimmed(css, r)).collect()
}
fn trimmed(css: &str, r: &Range<usize>) -> Range<usize> {
    let part = &css[r.clone()];
    let start = r.start + part.len() - part.trim_start().len();
    start..start + part.trim().len()
}
fn selector_list(lines: &Lines, prelude: &Range<usize>) -> Json {
    let css = &lines.text;
    let list: Vec<_> = selectors(css, prelude).iter().map(|r| json!({ "text": &css[r.clone()], "range": range(lines, r) })).collect();
    json!({ "selectors": list, "text": css[prelude.clone()].trim() })
}

/// Adds what a rule depends on: the blocks around it, from the inside out.
fn conditions(rule: &mut Json, id: &str, lines: &Lines, around: &[&Block]) {
    let css = &*lines.text;
    let (mut media, mut supports, mut containers, mut layers, mut nesting, mut types) = (vec![], vec![], vec![], vec![], vec![], vec![]);
    for b in around.iter().rev() {
        let prelude = &css[b.prelude.clone()];
        let Some(word) = prelude.strip_prefix('@') else {
            nesting.push(prelude.trim());
            types.push("StyleRule");
            continue;
        };
        let word = &word[..word.find(|c: char| !c.is_ascii_alphanumeric() && c != '-').unwrap_or(word.len())];
        let at = trimmed(css, &(b.prelude.start + 1 + word.len()..b.prelude.end));
        let text = &css[at.clone()];
        let mut c = json!({ "text": text, "range": range(lines, &at), "styleSheetId": id });
        match word.to_ascii_lowercase().as_str() {
            "media" => {
                c["source"] = "mediaRule".into();
                media.push(c);
                types.push("MediaRule");
            }
            "supports" => {
                c["active"] = true.into();
                supports.push(c);
                types.push("SupportsRule");
            }
            "container" => {
                if let Some((name, _)) = text.split_once('(').filter(|(n, _)| !n.trim().is_empty() && n.trim() != "not") {
                    c["name"] = name.trim().into();
                }
                containers.push(c);
                types.push("ContainerRule");
            }
            "layer" => {
                layers.push(c);
                types.push("LayerRule");
            }
            _ => {}
        }
    }
    for (name, list) in [("media", media), ("supports", supports), ("containerQueries", containers), ("layers", layers)] {
        rule[name] = list.into();
    }
    rule["nestingSelectors"] = nesting.into();
    rule["ruleTypes"] = types.into();
}

fn origin_name(o: Origin) -> &'static str {
    if o == Origin::UserAgent { "user-agent" } else { "regular" }
}

const PSEUDOS: [(PseudoElement, &str); 14] = [
    (PseudoElement::Before, "before"),
    (PseudoElement::After, "after"),
    (PseudoElement::Marker, "marker"),
    (PseudoElement::FirstLetter, "first-letter"),
    (PseudoElement::FirstLine, "first-line"),
    (PseudoElement::Selection, "selection"),
    (PseudoElement::Placeholder, "placeholder"),
    (PseudoElement::Backdrop, "backdrop"),
    (PseudoElement::FileSelectorButton, "file-selector-button"),
    (PseudoElement::Scrollbar, "scrollbar"),
    (PseudoElement::ScrollbarThumb, "scrollbar-thumb"),
    (PseudoElement::ScrollbarTrack, "scrollbar-track"),
    (PseudoElement::ScrollbarButton, "scrollbar-button"),
    (PseudoElement::ScrollbarCorner, "scrollbar-corner"),
];

impl Devtools {
    fn id_of(&self, at: &SheetRef) -> String {
        at.imports.iter().fold(format!("{}{}", self.prefix, at.id.number()), |id, i| format!("{id}.{i}"))
    }
    /// That of a `style` attribute
    fn attribute_style(&self, id: NodeId, css: &str) -> Json {
        placed_style(&format!("style:{}", self.number(id)), &Lines::new(css), &(0..css.len()), &scan_style(css))
    }

    fn text(&self, styles: &StyleEngine, at: &SheetRef) -> Rc<Text> {
        let version = styles.all_sheets().iter().find(|s| s.0 == *at).map_or(0, |s| s.2);
        let mut sheets = self.sheets.borrow_mut();
        if let Some((v, t)) = sheets.texts.get(at).filter(|t| t.0 == version) {
            let _ = v;
            return t.clone();
        }
        let t = Rc::new(Text::new(styles, at));
        sheets.texts.insert(at.clone(), (version, t.clone()));
        t
    }

    fn origin(&self, at: &SheetRef, styles: &StyleEngine) -> &'static str {
        if self.sheets.borrow().own.contains(&at.id) {
            return "inspector";
        }
        styles.sheet_at(at).map_or("regular", |s| origin_name(s.origin))
    }

    fn header(&self, s: &Shared, c: &Client, at: &SheetRef, owner: Option<NodeId>) -> Json {
        let styles = s.styles.borrow();
        let t = self.text(&styles, at);
        let (sheet, page) = (styles.sheet_at(at), s.location.href());
        let href = sheet.and_then(|x| x.href.as_ref()).map(|h| h.to_string());
        let inline = href.is_none() && owner.is_some();
        // The place in the page, unless a script made it.
        let html = self.source.borrow().clone();
        let css = t.css();
        let at_byte = if inline && !css.is_empty() { html.find(&**css) } else { None };
        let (start, end) = match at_byte {
            Some(b) => {
                let html = Lines::new(html);
                (html.place(b), html.place(b + css.len()))
            }
            None => ((0, 0), t.lines.place(css.len())),
        };
        let mut out = json!({ "styleSheetId": self.id_of(at), "frameId": self.frame_id(s, c), "sourceURL": href.unwrap_or(if inline { page } else { String::new() }),
            "origin": self.origin(at, &styles), "title": "", "disabled": sheet.is_some_and(|x| x.disabled), "isInline": inline,
            "isMutable": inline && at_byte.is_none() || owner.is_none(), "isConstructed": owner.is_none(), "startLine": start.0, "startColumn": start.1,
            "endLine": end.0, "endColumn": end.1, "length": css.len() });
        if let Some(o) = owner {
            out["ownerNode"] = self.number(o).into();
            out["title"] = s.doc().attr(o, "title").unwrap_or("").into();
        }
        out
    }

    /// Tells the client about new, changed and removed sheets.
    pub fn sync_sheets(&self, s: &Shared, c: &Client) {
        let now = s.styles.borrow().all_sheets();
        let known = std::mem::replace(&mut self.sheets.borrow_mut().known, now.iter().map(|(at, _, v)| (at.clone(), *v)).collect());
        if known.len() == now.len() && known.iter().zip(&now).all(|(a, b)| a.0 == b.0 && a.1 == b.2) {
            return;
        }
        let known: FxHashMap<_, _> = known.into_iter().collect();
        for at in known.keys().filter(|k| !now.iter().any(|n| n.0 == **k)) {
            self.sheets.borrow_mut().texts.remove(at);
            c.event("CSS.styleSheetRemoved", json!({ "styleSheetId": self.id_of(at) }));
        }
        for (at, owner, version) in now {
            match known.get(&at) {
                None => c.event("CSS.styleSheetAdded", json!({ "header": self.header(s, c, &at, owner) })),
                Some(v) if *v != version => c.event("CSS.styleSheetChanged", json!({ "styleSheetId": self.id_of(&at) })),
                _ => {}
            }
        }
    }

    /// The document is gone or its frame shows another one.
    pub fn forget_sheets(&self, c: &Client) {
        for (at, _) in self.sheets.take().known {
            c.event("CSS.styleSheetRemoved", json!({ "styleSheetId": self.id_of(&at) }));
        }
    }

    fn sheet(&self, s: &Shared, p: &Json) -> Result<Subject, String> {
        let id = text(p, "styleSheetId")?;
        if let Some(n) = id.strip_prefix("style:") {
            let node = n.parse().ok().and_then(|n| self.node(n));
            return node.map(|n| Subject::Inline(n.1)).ok_or_else(|| "No style sheet with given id found".into());
        }
        let found = s.styles.borrow().all_sheets().into_iter().map(|x| x.0).find(|at| self.id_of(at) == id);
        found.map(Subject::Sheet).ok_or_else(|| "No style sheet with given id found".into())
    }
    fn css_of(&self, s: &Shared, subject: &Subject) -> Rc<str> {
        match subject {
            Subject::Sheet(at) => self.text(&s.styles.borrow(), at).css().clone(),
            Subject::Inline(n) => s.doc().attr(*n, "style").unwrap_or("").into(),
        }
    }
    fn set_css(&self, ctx: &mut Context, s: &Rc<Shared>, subject: &Subject, css: &str) {
        match subject {
            Subject::Sheet(at) => {
                s.styles.borrow_mut().set_source(at, css);
                s.version.set(s.version.get() + 1);
                s.restyle_soon();
            }
            Subject::Inline(n) => s.set_attr(ctx, *n, "style", Some(css)),
        }
    }

    fn inline_style(&self, s: &Shared, id: NodeId) -> Json {
        self.attribute_style(id, s.doc().attr(id, "style").unwrap_or(""))
    }

    /// A `CSSRule`
    fn rule(&self, styles: &StyleEngine, at: Option<&SheetRef>, path: &[usize], origin: Origin, r: &StyleRule) -> Json {
        let place = at.and_then(|at| Some((at, self.text(styles, at), styles.sheet_at(at)?)));
        if let Some((at, t, sheet)) = &place
            && let Some(b) = t.block(sheet, path)
        {
            return self.block_rule(styles, at, t, b);
        }
        let list = r.selector_text();
        let parts: Vec<_> = selectors(&list, &(0..list.len())).into_iter().map(|r| json!({ "text": &list[r] })).collect();
        json!({ "selectorList": { "selectors": parts, "text": list }, "origin": origin_name(origin), "style": plain_style(&r.style) })
    }
    fn block_rule(&self, styles: &StyleEngine, at: &SheetRef, t: &Text, b: &Block) -> Json {
        let id = self.id_of(at);
        let mut out = json!({ "styleSheetId": id, "selectorList": selector_list(&t.lines, &b.prelude), "origin": self.origin(at, styles),
            "style": placed_style(&id, &t.lines, &b.body, &b.properties) });
        let mut around = t.all.around(b.prelude.start);
        around.pop();
        conditions(&mut out, &id, &t.lines, &around);
        if let Some(m) = styles.sheet_at(at).map(|s| s.media.css_text()).filter(|m| !m.is_empty()) {
            let media = out["media"].as_array_mut().expect("just set");
            media.push(json!({ "text": m, "source": "linkedSheet" }));
        }
        out
    }

    fn matched_styles(&self, s: &Rc<Shared>, id: NodeId) -> Json {
        s.update_layout();
        let (doc, styles) = (s.doc(), s.styles.borrow());
        let parents: Vec<_> = std::iter::successors(doc.flat_parent_element(id), |n| doc.flat_parent_element(*n)).collect();
        let subjects = [(id, None)].into_iter().chain(PSEUDOS.iter().map(|p| (id, Some(p.0)))).chain(parents.iter().map(|p| (*p, None)));
        let all = styles.matched_rules(&doc, subjects);
        let mut all = all.iter().map(|rules| {
            rules.iter().map(|m| json!({ "rule": self.rule(&styles, m.sheet.as_ref(), &m.path, m.origin, &m.rule), "matchingSelectors": m.selectors })).collect::<Vec<_>>()
        });
        let mut out = json!({ "inlineStyle": self.inline_style(s, id), "matchedCSSRules": all.next(), "inheritedPseudoElements": [],
            "cssPositionTryRules": [], "activePositionFallbackIndex": -1, "cssPropertyRules": [], "cssPropertyRegistrations": [], "cssAtRules": [] });
        // The built-in rules for parts of controls match everything.
        let used = PSEUDOS.iter().zip(&mut all).filter(|(_, m)| m.iter().any(|m| m["rule"]["origin"] != "user-agent"));
        out["pseudoElements"] = used.map(|(p, matches)| json!({ "pseudoType": p.1, "matches": matches })).collect();
        out["inherited"] = parents.into_iter().zip(all).map(|(n, matches)| json!({ "inlineStyle": self.inline_style(s, n), "matchedCSSRules": matches })).collect();
        let names = styles.style_of(id).map(|x| x.animation.names.clone()).unwrap_or_default();
        let frames = names.iter().filter(|n| !n.is_empty()).filter_map(|n| styles.keyframes(&doc, id, n)).map(|k| {
            let list = k.frames.iter().map(|f| {
                let key: Vec<_> = f.offsets.iter().map(|o| format!("{}%", o * 100.0)).collect();
                json!({ "origin": "regular", "keyText": { "text": key.join(", ") }, "style": plain_style(&f.style) })
            });
            json!({ "animationName": { "text": &*k.name }, "keyframes": list.collect::<Vec<_>>() })
        });
        out["cssKeyframesRules"] = frames.collect();
        out
    }

    /// Replaces a part of a style sheet. `check` finds out whether the result is what was meant.
    fn edit<T>(&self, ctx: &mut Context, s: &Rc<Shared>, p: &Json, new: &str, check: impl FnOnce(&Subject, &str, usize) -> Option<T>) -> Result<T, String> {
        let subject = self.sheet(s, p)?;
        let css = self.css_of(s, &subject);
        let r = bytes(&Lines::new(css.clone()), &p["range"])?;
        let edited = [&css[..r.start], new, &css[r.end..]].concat();
        let result = check(&subject, &edited, r.start).ok_or("The new text is not valid")?;
        self.set_css(ctx, s, &subject, &edited);
        Ok(result)
    }

    pub fn css(&self, ctx: &mut Context, s: &Rc<Shared>, c: &Client, method: &str, p: &Json) -> Option<Answer> {
        let element = |ctx: &mut Context| {
            let n = self.subject(ctx, s, c, p)?;
            if s.doc().element(n).is_some() { Ok(n) } else { Err("Node is not an Element".to_owned()) }
        };
        let done = Ok(json!({}));
        let result = (|| match method {
            "enable" => {
                self.sheets.borrow_mut().known.clear();
                s.update_layout();
                self.sync_sheets(s, c);
                done
            }
            "disable" => {
                self.sheets.take();
                done
            }
            "getMatchedStylesForNode" => {
                let n = element(ctx)?;
                Ok(self.matched_styles(s, n))
            }
            "getInlineStylesForNode" => {
                let n = element(ctx)?;
                Ok(json!({ "inlineStyle": self.inline_style(s, n) }))
            }
            "getAnimatedStylesForNode" => Ok(json!({ "animationStyles": [], "inherited": [] })),
            "getComputedStyleForNode" => {
                let n = element(ctx)?;
                let mut list: Vec<_> = nw_dom::properties::property_names().map(|p| json!({ "name": p, "value": crate::view::computed_value(s, n, None, p) })).collect();
                let style = s.styles.borrow_mut().computed_style(&s.doc(), n, None);
                let vars = style.vars.entries().into_iter().chain(style.own_vars.entries());
                list.extend(vars.map(|(name, value)| json!({ "name": &*name, "value": &*value })));
                Ok(json!({ "computedStyle": list, "extraFields": { "isAppearanceBase": false } }))
            }
            "getStyleSheetText" => {
                let subject = self.sheet(s, p)?;
                Ok(json!({ "text": &*self.css_of(s, &subject) }))
            }
            "setStyleSheetText" => {
                let subject = self.sheet(s, p)?;
                self.set_css(ctx, s, &subject, text(p, "text")?);
                done
            }
            "setStyleTexts" => {
                let mut styles = Vec::new();
                for e in p["edits"].as_array().ok_or("edits expected")? {
                    let new = text(e, "text")?;
                    styles.push(self.edit(ctx, s, e, new, |subject, css, at| match subject {
                        Subject::Inline(n) => Some(self.attribute_style(*n, css)),
                        Subject::Sheet(sheet) => {
                            let all = scan(css);
                            let b = body_at(&all, at).filter(|b| b.body.len() == new.len())?;
                            Some(placed_style(&self.id_of(sheet), &Lines::new(css), &b.body, &b.properties))
                        }
                    })?);
                }
                Ok(json!({ "styles": styles }))
            }
            "setRuleSelector" => {
                let new = text(p, "selector")?;
                let list = self.edit(ctx, s, p, new, |_, css, at| {
                    nw_dom::selector::parse_selector(new).ok()?;
                    scan(css).find(at).filter(|b| b.prelude.len() == new.len()).map(|b| selector_list(&Lines::new(css), &b.prelude))
                })?;
                Ok(json!({ "selectorList": list }))
            }
            "setMediaText" | "setSupportsText" | "setContainerQueryText" => {
                let (kind, name) = match method {
                    "setMediaText" => ("media", "media"),
                    "setSupportsText" => ("supports", "supports"),
                    _ => ("containerQueries", "containerQuery"),
                };
                let new = text(p, "text")?;
                let condition = self.edit(ctx, s, p, new, |subject, css, at| {
                    let Subject::Sheet(sheet) = subject else { return None };
                    let (all, mut out) = (scan(css), json!({}));
                    let around = all.around(at);
                    let own = around.last().filter(|b| b.prelude.contains(&at) && css[b.prelude.clone()].ends_with(new))?;
                    conditions(&mut out, &self.id_of(sheet), &Lines::new(css), &[*own]);
                    out[kind].get(0).cloned()
                })?;
                Ok(json!({ name: condition }))
            }
            "addRule" => {
                let subject = self.sheet(s, p)?;
                let Subject::Sheet(at) = &subject else { return Err("Not a style sheet".into()) };
                let css = self.css_of(s, &subject);
                let from = bytes(&Lines::new(css.clone()), &p["location"])?.start;
                let new = text(p, "ruleText")?;
                let edited = [&css[..from], new, &css[from..]].concat();
                let start = from + new.len() - new.trim_start().len();
                if scan(&edited).find(start).is_none() {
                    return Err("The new text is not valid".into());
                }
                self.set_css(ctx, s, &subject, &edited);
                let styles = s.styles.borrow();
                let t = self.text(&styles, at);
                let b = t.all.find(start).ok_or("The new text is not valid")?;
                Ok(json!({ "rule": self.block_rule(&styles, at, &t, b) }))
            }
            "createStyleSheet" => {
                let id = s.styles.borrow_mut().add_sheet(StyleSheet::parse("", Origin::Author));
                let at = SheetRef { id, imports: vec![] };
                s.styles.borrow_mut().set_source(&at, "");
                self.sheets.borrow_mut().own.push(id);
                self.sync_sheets(s, c);
                Ok(json!({ "styleSheetId": self.id_of(&at) }))
            }
            "forcePseudoState" => {
                let n = element(ctx)?;
                let mut state = ElementState::empty();
                for f in p["forcedPseudoClasses"].as_array().into_iter().flatten().filter_map(|f| f.as_str()) {
                    state |= match f {
                        "hover" => ElementState::HOVER,
                        "active" => ElementState::ACTIVE,
                        "focus" => ElementState::FOCUS,
                        "focus-visible" => ElementState::FOCUS_VISIBLE,
                        "focus-within" => ElementState::FOCUS_WITHIN,
                        "target" => ElementState::TARGET,
                        "visited" => ElementState::VISITED,
                        _ => ElementState::empty(),
                    };
                }
                s.doc_mut().force_state(n, state);
                s.hooks.request_frame();
                done
            }
            "getBackgroundColors" => {
                let n = element(ctx)?;
                let value = |n, name: &str| crate::view::computed_value(s, n, None, name);
                let all: Vec<_> = {
                    let doc = s.doc();
                    std::iter::successors(Some(n), |n| doc.flat_parent_element(*n)).collect()
                };
                let see_through = |v: &str| v.starts_with("rgba(");
                let found = all.into_iter().take_while(|n| value(*n, "background-image") == "none").map(|n| value(n, "background-color")).find(|v| !see_through(v));
                Ok(json!({ "backgroundColors": found.into_iter().collect::<Vec<_>>(), "computedFontSize": value(n, "font-size"), "computedFontWeight": value(n, "font-weight") }))
            }
            "getPlatformFontsForNode" => {
                let n = self.subject(ctx, s, c, p)?;
                Ok(json!({ "fonts": fonts(s, n) }))
            }
            "collectClassNames" => {
                let subject = self.sheet(s, p)?;
                let css = self.css_of(s, &subject);
                let mut names = std::collections::BTreeSet::new();
                class_names(&css, &scan(&css), &mut names);
                Ok(json!({ "classNames": names }))
            }
            "getLonghandProperties" => {
                let p = Property { name: text(p, "shorthandName")?.into(), value: text(p, "value")?.into(), ..Default::default() };
                let all = p.longhands().ok_or("Invalid value")?;
                Ok(json!({ "longhandProperties": all.into_iter().map(|(n, v)| json!({ "name": n, "value": v })).collect::<Vec<_>>() }))
            }
            "getMediaQueries" => Ok(json!({ "medias": [] })),
            "getLayersForNode" => Ok(json!({ "rootLayer": { "name": "implicit outer layer", "order": 0 } })),
            _ => Err(String::new()),
        })();
        Some(result).filter(|r| r != &Err(String::new()))
    }
}

/// The block whose body starts at a byte.
fn body_at(b: &Block, at: usize) -> Option<&Block> {
    b.blocks.iter().find_map(|b| if b.body.start == at { Some(b) } else { body_at(b, at) })
}

fn class_names<'a>(css: &'a str, b: &Block, out: &mut std::collections::BTreeSet<&'a str>) {
    for b in &b.blocks {
        let prelude = &css[b.prelude.clone()];
        if !prelude.starts_with('@') {
            let name = |t: &'a str| t.split(|c: char| !(c.is_alphanumeric() || matches!(c, '-' | '_'))).next().filter(|n| !n.is_empty());
            out.extend(prelude.split('.').skip(1).filter_map(name));
        }
        class_names(css, b, out);
    }
}

/// The fonts the text right inside a node is drawn with.
fn fonts(s: &Shared, id: NodeId) -> Vec<Json> {
    s.update_layout();
    let (doc, styles, layout) = (s.doc(), s.styles.borrow(), s.view.layout.borrow());
    let mut used: Vec<(String, usize)> = Vec::new();
    for n in doc.children(id).chain([id]) {
        let Some(t) = doc.text(n).filter(|t| !t.trim().is_empty()) else { continue };
        let Some(style) = doc.flat_parent_element(n).and_then(|p| styles.style_of(p)) else { continue };
        for (name, glyphs) in layout.fonts_for(style, t.trim()) {
            match used.iter_mut().find(|u| u.0 == name) {
                Some(u) => u.1 += glyphs,
                None => used.push((name, glyphs)),
            }
        }
    }
    let own = |name: &str| styles.font_faces().iter().any(|f| f.family.eq_ignore_ascii_case(name));
    used.into_iter().map(|(name, n)| json!({ "familyName": name, "postScriptName": name.replace(' ', ""), "isCustomFont": own(&name), "glyphCount": n })).collect()
}
