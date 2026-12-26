//! `HTMLElement`, `SVGElement` and their subclasses, apart from form controls.

use crate::bind::*;
use crate::collection::{self, Query};
use crate::range::Point;
use crate::shared::*;
use nw_dom::{Document, NodeId, NodeKind};
use nw_js::{Args, Context, Object, Value};
use std::rc::Rc;

/// Class (without `HTML` and `Element`), tags, reflected attributes as in `reflect::define`.
const CLASSES: &[(&str, &str, &str)] = &[
    (
        "Anchor",
        "a",
        "s:target s:download s:ping s:rel s:hreflang s:type e:referrerPolicy~||@referrer s:name s:charset s:coords s:rev s:shape",
    ),
    ("Area", "area", "s:alt s:coords s:shape s:target s:download s:ping s:rel e:referrerPolicy~||@referrer b:noHref"),
    ("Base", "base", "u:href s:target"),
    ("Body", "body", "s:bgColor s:text s:link s:vLink s:aLink s:background"),
    ("BR", "br", "s:clear"),
    (
        "Button",
        "button",
        "b:disabled s:name s:value e:formEnctype~application/x-www-form-urlencoded||@enctype e:formMethod~get||get,post,dialog b:formNoValidate \
         s:formTarget",
    ),
    ("Canvas", "canvas", "n:width~300 n:height~150"),
    ("Data", "data", "s:value"),
    ("DataList", "datalist", ""),
    ("Details", "details", "b:open s:name"),
    ("Dialog", "dialog", "b:open"),
    ("Div", "div", "s:align"),
    ("DList", "dl", "b:compact"),
    ("Embed", "embed", "u:src s:type s:width s:height s:align s:name"),
    ("FieldSet", "fieldset", "b:disabled s:name"),
    ("Form", "form", "s:acceptCharset=accept-charset e:autocomplete~on|on|on,off s:name b:noValidate s:target s:rel \
         e:enctype~application/x-www-form-urlencoded|application/x-www-form-urlencoded|@enctype \
         e:encoding=enctype~application/x-www-form-urlencoded|application/x-www-form-urlencoded|@enctype"),
    ("Head", "head", ""),
    ("Heading", "h1 h2 h3 h4 h5 h6", "s:align"),
    ("HR", "hr", "s:align s:color b:noShade s:size s:width"),
    ("Html", "html", "s:version"),
    (
        "IFrame",
        "iframe",
        "u:src s:srcdoc s:name s:allow b:allowFullscreen s:width s:height e:referrerPolicy~||@referrer e:loading~eager|eager|lazy,eager s:align \
         s:frameBorder s:scrolling u:longDesc s:marginHeight s:marginWidth",
    ),
    (
        "Image",
        "img",
        "s:alt u:src s:srcset s:sizes c:crossOrigin~anonymous||anonymous,use-credentials s:useMap b:isMap e:referrerPolicy~||@referrer \
         e:decoding~auto|auto|async,sync,auto e:loading~eager|eager|lazy,eager e:fetchPriority~auto|auto|high,low,auto s:name s:align s:border \
         n:hspace n:vspace u:longDesc",
    ),
    (
        "Input",
        "input",
        "s:accept s:alt s:autocomplete s:dirName b:disabled e:formEnctype~application/x-www-form-urlencoded||@enctype \
         e:formMethod~get||get,post,dialog b:formNoValidate s:formTarget n:height s:max \
         l:maxLength~-1 s:min l:minLength~-1 b:multiple s:name s:pattern s:placeholder b:readOnly b:required p:size~20 u:src s:step n:width \
         s:defaultValue=value b:defaultChecked=checked s:align s:useMap",
    ),
    ("LI", "li", "i:value s:type"),
    ("Label", "label", "s:htmlFor=for"),
    ("Legend", "legend", "s:align"),
    (
        "Link",
        "link",
        "u:href c:crossOrigin~anonymous||anonymous,use-credentials s:rel \
         e:as~||fetch,audio,document,embed,font,image,manifest,object,report,script,sharedworker,style,track,video,worker,xslt,json s:media \
         s:integrity s:hreflang s:type e:referrerPolicy~||@referrer b:disabled s:imageSrcset s:imageSizes e:fetchPriority~auto|auto|high,low,auto \
         s:charset s:rev s:target",
    ),
    ("Map", "map", "s:name"),
    ("Menu", "menu", "b:compact"),
    ("Meta", "meta", "s:name s:httpEquiv=http-equiv s:content s:media s:scheme"),
    ("Meter", "meter", "f:value f:min f:max~1 f:low f:high~1 f:optimum~0.5"),
    ("Mod", "ins del", "u:cite s:dateTime"),
    ("Object", "object", "u:data s:type s:name s:useMap s:width s:height"),
    ("OList", "ol", "b:reversed i:start~1 s:type b:compact"),
    ("OptGroup", "optgroup", "b:disabled s:label"),
    ("Option", "option", "b:disabled b:defaultSelected=selected"),
    ("Output", "output", "s:name"),
    ("Paragraph", "p", "s:align"),
    ("Param", "param", "s:name s:value"),
    ("Picture", "picture", ""),
    ("Pre", "pre listing xmp", "i:width"),
    ("Progress", "progress", ""),
    ("Quote", "blockquote q", "u:cite"),
    (
        "Script",
        "script",
        "u:src s:type b:noModule b:defer c:crossOrigin~anonymous||anonymous,use-credentials s:integrity e:referrerPolicy~||@referrer s:charset \
         s:event s:htmlFor=for e:fetchPriority~auto|auto|high,low,auto",
    ),
    ("Select", "select", "s:autocomplete b:disabled b:multiple s:name b:required n:size"),
    ("Slot", "slot", "s:name"),
    ("Source", "source", "u:src s:type s:srcset s:sizes s:media n:width n:height"),
    ("Span", "span", ""),
    ("Style", "style", "s:media s:type"),
    ("Table", "table", "s:align s:border s:frame s:rules s:summary s:width s:bgColor s:cellPadding s:cellSpacing"),
    ("TableCaption", "caption", "s:align"),
    (
        "TableCell",
        "td th",
        "n:colSpan~1|1|1000 n:rowSpan~1|0|65534 s:headers e:scope~||row,col,rowgroup,colgroup s:abbr s:align s:axis s:height s:width b:noWrap s:vAlign s:bgColor",
    ),
    ("TableCol", "col colgroup", "n:span~1|1|1000 s:align s:width s:vAlign"),
    ("TableRow", "tr", "s:align s:vAlign s:bgColor"),
    ("TableSection", "tbody thead tfoot", "s:align s:vAlign"),
    (
        "Template",
        "template",
        "e:shadowRootMode~||open,closed e:shadowRootSlotAssignment~named|named|named,manual b:shadowRootDelegatesFocus b:shadowRootClonable b:shadowRootSerializable",
    ),
    (
        "TextArea",
        "textarea",
        "s:autocomplete n:cols~20|1 s:dirName b:disabled l:maxLength~-1 l:minLength~-1 s:name s:placeholder b:readOnly b:required n:rows~2|1 s:wrap",
    ),
    ("Time", "time", "s:dateTime"),
    ("Title", "title", ""),
    ("Track", "track", "e:kind~metadata|subtitles|subtitles,captions,descriptions,chapters,metadata u:src s:srclang s:label b:default"),
    ("UList", "ul", "b:compact s:type"),
];
/// `HTMLMediaElement` subclasses. Media does not play; the properties exist so that apps run.
const MEDIA: &str = "u:src c:crossOrigin~anonymous||anonymous,use-credentials e:preload~auto|auto|none,metadata,auto b:autoplay b:loop b:controls \
    b:defaultMuted=muted e:loading~eager|eager|lazy,eager";

/// HTML elements without a class of their own. Others are `HTMLUnknownElement`.
const PLAIN: &str = "abbr acronym address article aside b basefont bdi bdo big center cite code dd dfn dt em figcaption figure footer header hgroup \
    i kbd main mark nav nobr noembed noframes noscript plaintext rb rp rt rtc ruby s samp search section small strike strong sub summary sup tt u \
    var wbr";

const SVG_GRAPHICS: &str = "a circle clipPath defs ellipse foreignObject g image line path polygon polyline rect svg switch symbol text textPath \
    tspan use";
const SVG_OTHER: &str = "animate animateMotion animateTransform desc feBlend feColorMatrix feComponentTransfer feComposite feDropShadow feFlood \
    feGaussianBlur feImage feMerge feMergeNode feMorphology feOffset feTile feTurbulence filter linearGradient marker mask metadata pattern \
    radialGradient script set stop style title view";

fn click(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    if !h.s.doc().is_disabled(h.id) {
        crate::input::synthetic_click(ctx, &h.s, h.id);
    }
    Ok(U)
}
fn focus(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let prevent_scroll = opt_bool(ctx, args.at(0), "preventScroll")?;
    if let Some(id) = crate::shadow::focus_target(&h.s, h.id) {
        let visible = h.s.focus_is_visible(id);
        h.s.set_focus(ctx, Some(id), visible);
        if !prevent_scroll {
            h.s.scroll_to_node(id, crate::view::Align::Nearest, None);
        }
    }
    Ok(U)
}
fn blur(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    if h.s.doc().focused() == Some(h.id) {
        h.s.set_focus(ctx, None, false);
    }
    Ok(U)
}

pub fn is_block(doc: &Document, id: NodeId) -> bool {
    doc.element(id).is_some_and(|e| {
        matches!(
            &**e.local_name(),
            "address" | "article" | "aside" | "blockquote" | "body" | "dd" | "details" | "dialog" | "div" | "dl" | "dt" | "fieldset" | "figcaption"
                | "figure" | "footer" | "form" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "header" | "hr" | "li" | "main" | "nav" | "ol" | "option"
                | "p" | "pre" | "section" | "summary" | "table" | "tr" | "ul"
        )
    })
}
/// `innerText`, going by tag names rather than by layout. Only the part between two points if given.
pub fn inner_text(doc: &Document, id: NodeId, part: Option<(Point, Point)>) -> String {
    /// Appends text with collapsed white space.
    fn push(out: &mut String, t: &str, pre: bool) {
        if pre {
            out.push_str(t);
            return;
        }
        for c in t.chars() {
            if !matches!(c, ' ' | '\t' | '\n' | '\r') {
                out.push(c);
            } else if !out.is_empty() && !out.ends_with([' ', '\n', '\t']) {
                out.push(' ');
            }
        }
    }
    fn newlines(out: &mut String, n: usize) {
        if n == 0 {
            return;
        }
        while out.ends_with(' ') {
            out.pop();
        }
        if !out.is_empty() {
            let have = out.len() - out.trim_end_matches('\n').len();
            (have..n).for_each(|_| out.push('\n'));
        }
    }
    fn walk(doc: &Document, id: NodeId, pre: bool, part: Option<(Point, Point)>, out: &mut String) {
        for c in doc.children(id) {
            let clipped = part.map(|(a, b)| crate::range::clip(doc, c, a, b));
            if clipped == Some(None) {
                continue;
            }
            match &doc.node(c).kind {
                NodeKind::Text(t) => push(out, clipped.flatten().map_or(&**t, |r| &t[r]), pre),
                NodeKind::Element(e) => {
                    let name = &**e.local_name();
                    if matches!(name, "script" | "style" | "template" | "head" | "title" | "noscript") || e.has_attr("hidden") {
                        continue;
                    }
                    if e.inline_style().is_some_and(|s| s.get("display") == "none") {
                        continue;
                    }
                    if name == "br" {
                        while out.ends_with(' ') {
                            out.pop();
                        }
                        out.push('\n');
                        continue;
                    }
                    let gap = if name == "p" { 2 } else { is_block(doc, c) as usize };
                    newlines(out, gap);
                    walk(doc, c, pre || matches!(name, "pre" | "textarea"), part, out);
                    newlines(out, gap);
                    if matches!(name, "td" | "th") && doc.next_element(c).is_some() {
                        out.push('\t');
                    }
                }
                _ => {}
            }
        }
    }
    let mut out = String::new();
    walk(doc, id, doc.element(id).is_some_and(|e| e.is("pre")), part, &mut out);
    out.trim_end_matches(['\n', ' ']).to_owned()
}
fn get_inner_text(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    Ok(js_str(&inner_text(&h.s.doc(), h.id, None)))
}
fn text_with_breaks(h: &NodeHost, text: &str) -> NodeId {
    let mut doc = h.s.doc_mut();
    let f = doc.create_fragment();
    for (i, line) in text.replace("\r\n", "\n").split('\n').enumerate() {
        if i > 0 {
            let br = doc.create_element("br");
            doc.append(f, br);
        }
        if !line.is_empty() {
            let t = doc.create_text(line);
            doc.append(f, t);
        }
    }
    f
}
fn set_inner_text(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let text = string_or_empty(ctx, args.at(0))?;
    let f = text_with_breaks(h, &text);
    h.s.set_text_content(ctx, h.id, "");
    h.s.insert(ctx, h.id, f, None)?;
    Ok(U)
}
fn set_outer_text(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let text = string_or_empty(ctx, args.at(0))?;
    let f = text_with_breaks(h, &text);
    let parent = h.s.doc().parent(h.id);
    if let Some(p) = parent {
        h.s.replace(ctx, p, f, h.id)?;
    }
    Ok(U)
}

fn tab_index(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let doc = h.s.doc();
    let n = doc.attr(h.id, "tabindex").and_then(crate::reflect::parse_int);
    Ok(Value::num(n.map_or(if crate::input::focusable_by_default(&doc, h.id) { 0.0 } else { -1.0 }, |n| n as f64)))
}
fn set_tab_index(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let n = num(ctx, args.at(0))? as i32;
    h.s.set_attr(ctx, h.id, "tabindex", Some(&n.to_string()));
    Ok(U)
}

fn content_editable(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    Ok(js_str(match h.s.attr(h.id, "contenteditable").map(|v| v.to_ascii_lowercase()).as_deref() {
        Some("" | "true") => "true",
        Some("false") => "false",
        Some("plaintext-only") => "plaintext-only",
        _ => "inherit",
    }))
}
fn set_content_editable(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let v = string(ctx, args.at(0))?.to_ascii_lowercase();
    match v.as_str() {
        "inherit" => h.s.set_attr(ctx, h.id, "contenteditable", None),
        "true" | "false" | "plaintext-only" => h.s.set_attr(ctx, h.id, "contenteditable", Some(&v)),
        _ => return Err(exception(ctx, "SyntaxError", &format!("The value provided ('{v}') is not one of 'true', 'false' or 'inherit'."))),
    }
    Ok(U)
}

/// Accessors for attributes with the keywords "true" and "false" and a default.
fn keyword_bool(ctx: &mut Context, proto: &Object, name: &str, on: &str, off: &str, default: bool) {
    let data = vec![js_str(&name.to_ascii_lowercase()), js_str(on), js_str(off), default.into()];
    data_accessor(
        ctx,
        proto,
        name,
        |ctx, this, _, d| {
            let h = this_element(ctx, this)?;
            let v = h.s.attr(h.id, &string(ctx, &d[0])?).map(|v| v.to_ascii_lowercase());
            Ok(match v {
                Some(v) if d[1].as_str().unwrap().eq_str(&v) || v.is_empty() => true.into(),
                Some(v) if d[2].as_str().unwrap().eq_str(&v) => false.into(),
                _ => d[3].clone(),
            })
        },
        Some(|ctx, this, args, d| {
            let h = this_element(ctx, this)?;
            let (name, v) = (string(ctx, &d[0])?, string(ctx, &d[if args.at(0).truthy() { 1 } else { 2 }])?);
            h.s.set_attr(ctx, h.id, &name, Some(&v));
            Ok(U)
        }),
        data,
    );
}

pub const HANDLERS: &[&str] = &[
    "abort", "animationcancel", "animationend", "animationiteration", "animationstart", "auxclick", "beforeinput", "beforematch", "beforetoggle",
    "blur", "cancel", "canplay", "canplaythrough", "change", "click", "close", "contextmenu", "copy", "cuechange", "cut", "dblclick", "drag",
    "dragend", "dragenter", "dragleave", "dragover", "dragstart", "drop", "durationchange", "emptied", "ended", "error", "focus", "focusin",
    "focusout", "formdata", "gotpointercapture", "input", "invalid", "keydown", "keypress", "keyup", "load", "loadeddata", "loadedmetadata",
    "loadstart", "lostpointercapture", "mousedown", "mouseenter", "mouseleave", "mousemove", "mouseout", "mouseover", "mouseup", "paste", "pause",
    "play", "playing", "pointercancel", "pointerdown", "pointerenter", "pointerleave", "pointermove", "pointerout", "pointerover", "pointerup",
    "progress", "ratechange", "reset", "resize", "scroll", "scrollend", "securitypolicyviolation", "seeked", "seeking", "select",
    "selectionchange", "selectstart", "slotchange", "stalled", "submit", "suspend", "timeupdate", "toggle", "touchcancel", "touchend", "touchmove",
    "touchstart", "transitioncancel", "transitionend", "transitionrun", "transitionstart", "volumechange", "waiting", "webkitAnimationEnd",
    "webkitAnimationIteration", "webkitAnimationStart", "webkitTransitionEnd", "wheel",
];

/// The code sees the members of the element, its form and the document as variables.
fn compile_handler(ctx: &mut Context, target: &Object, for_window: bool, name: &str, code: &str) -> R {
    if for_window {
        let params: &[&str] = if name == "onerror" { &["event", "source", "lineno", "colno", "error"] } else { &["event"] };
        return Ok(ctx.compile_function(params, code.as_bytes(), name)?.into());
    }
    let scoped = format!("with (document) with (this.form || {{}}) with (this) return function {name}(event) {{ {code}\n}}");
    let make = ctx.compile_function(&[], scoped.as_bytes(), name)?;
    ctx.call(&make.into(), &target.into(), &[])
}

impl Shared {
    /// Compiles an `onclick="..."` attribute, or removes its handler.
    pub fn handler_attribute(self: &Rc<Self>, ctx: &mut Context, id: NodeId, name: &str, code: Option<&str>) {
        let ty = &name[2..];
        // On <body>, some handlers belong to the window.
        let is_body = self.doc().element(id).is_some_and(|e| e.is("body"));
        let for_window = is_body && (matches!(ty, "load" | "error" | "blur" | "focus" | "resize" | "scroll") || crate::window::HANDLERS.contains(&ty));
        let Some(ty) = HANDLERS.iter().find(|h| h.eq_ignore_ascii_case(ty)).copied().or(for_window.then_some(ty)) else { return };
        if !self.runs_scripts() {
            return;
        }
        let target = if for_window { ctx.global() } else { self.wrap(id) };
        let f = match code {
            Some(code) => match compile_handler(ctx, &target, for_window, name, code) {
                Ok(f) => f,
                Err(e) => {
                    nw_node::event_loop::report_uncaught(ctx, &e);
                    Value::Null
                }
            },
            None => Value::Null,
        };
        nw_node::events::set_handler(ctx, &target, ty, &f);
    }

    /// Compiles the handler attributes of elements that came from the HTML parser.
    pub fn parsed_handlers(self: &Rc<Self>, ctx: &mut Context, root: NodeId) {
        let all: Vec<_> = std::iter::once(root).chain(self.doc().composed_descendants(root)).collect();
        self.handler_attributes(ctx, &all);
    }
    pub fn handler_attributes(self: &Rc<Self>, ctx: &mut Context, nodes: &[NodeId]) {
        let found: Vec<_> = {
            let doc = self.doc();
            nodes
                .iter()
                .filter_map(|&n| Some((n, doc.element(n)?)))
                .flat_map(|(n, e)| e.attributes().iter().map(move |a| (n, a)))
                .filter(|(_, a)| a.name.local.starts_with("on") && a.name.ns.is_empty())
                .map(|(n, a)| (n, a.name.local.clone(), a.value.clone()))
                .collect()
        };
        for (id, name, code) in found {
            self.handler_attribute(ctx, id, &name, Some(&code));
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Particular elements

fn template_content(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let content = h.s.doc().element(h.id).unwrap().template_content();
    Ok(node_value(&h.s, content))
}

/// `text` of titles, scripts and anchors.
fn get_text(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    Ok(js_str(&h.s.doc().text_content(h.id)))
}
fn set_text(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let text = string(ctx, args.at(0))?;
    h.s.set_text_content(ctx, h.id, &text);
    Ok(U)
}

fn link_url(h: &NodeHost) -> Option<crate::url::Url> {
    let href = h.s.attr(h.id, "href")?;
    crate::url::Url::parse(&h.s.resolve_at(h.id, &href), None)
}
const REL_LIST: (&str, nw_js::function::NativeFn, nw_js::function::NativeFn) =
    ("relList", |ctx, this, _| crate::element::token_list(ctx, this, "rel"), |ctx, this, args| crate::element::set_from(ctx, this, args, "rel"));
/// `href` and its parts, on `<a>` and `<area>`.
fn link_mixin(ctx: &mut Context, proto: &Object) {
    crate::reflect::define(ctx, proto, "u:href");
    for part in crate::location::PARTS {
        data_accessor(
            ctx,
            proto,
            part,
            |ctx, this, _, d| {
                let h = this_element(ctx, this)?;
                let part = string(ctx, &d[0])?;
                Ok(js_str(&link_url(h).map(|u| crate::url::part(&u, &part)).unwrap_or_default()))
            },
            Some(|ctx, this, args, d| {
                let h = this_element(ctx, this)?;
                let (part, v) = (string(ctx, &d[0])?, string(ctx, args.at(0))?);
                if let Some(mut u) = link_url(h) {
                    u.set(&part, &v);
                    h.s.set_attr(ctx, h.id, "href", Some(&u.href()));
                }
                Ok(U)
            }),
            vec![js_str(part)],
        );
    }
    accessors(ctx, proto, &[REL_LIST]);
    let to_string: nw_js::function::NativeFn = |ctx, this, _| ctx.get_v(this, "href");
    methods(ctx, proto, &[("toString", 0, to_string)]);
}

fn is_child(doc: &Document, table: NodeId, tag: &str) -> Option<NodeId> {
    doc.child_elements(table).find(|&c| doc.element(c).unwrap().is(tag))
}
/// Gives `<table>` its `caption`, `tHead` and `tFoot`.
fn table_part(ctx: &mut Context, proto: &Object, name: &str, tag: &str) {
    let data = vec![js_str(tag)];
    data_accessor(
        ctx,
        proto,
        name,
        |ctx, this, _, d| {
            let h = this_element(ctx, this)?;
            let tag = string(ctx, &d[0])?;
            let found = is_child(&h.s.doc(), h.id, &tag);
            Ok(node_value(&h.s, found))
        },
        None,
        data.clone(),
    );
    let suffix = format!("{}{}", name[..1].to_ascii_uppercase(), &name[1..]);
    let create = ctx.new_data_function(
        &format!("create{suffix}"),
        0,
        |ctx, this, _, d| {
            let h = this_element(ctx, this)?;
            let tag = string(ctx, &d[0])?;
            let found = is_child(&h.s.doc(), h.id, &tag);
            if let Some(id) = found {
                return Ok(h.s.wrap(id).into());
            }
            let id = h.s.doc_mut().create_element(&tag);
            let before = {
                let doc = h.s.doc();
                match tag.as_str() {
                    "caption" => doc.node(h.id).first_child(),
                    "thead" => doc.child_elements(h.id).find(|&c| !matches!(&**doc.element(c).unwrap().local_name(), "caption" | "colgroup")),
                    _ => None,
                }
            };
            h.s.insert(ctx, h.id, id, before)?;
            Ok(h.s.wrap(id).into())
        },
        data.clone(),
    );
    let delete = ctx.new_data_function(
        &format!("delete{suffix}"),
        0,
        |ctx, this, _, d| {
            let h = this_element(ctx, this)?;
            let tag = string(ctx, &d[0])?;
            let found = is_child(&h.s.doc(), h.id, &tag);
            if let Some(id) = found {
                h.s.remove(ctx, id);
            }
            Ok(U)
        },
        data,
    );
    ctx.def(proto, format!("create{suffix}").as_str(), create, nw_js::ALL);
    ctx.def(proto, format!("delete{suffix}").as_str(), delete, nw_js::ALL);
}
fn insert_at(ctx: &mut Context, h: &NodeHost, parent: NodeId, list: Vec<NodeId>, at: &Value, tag: &str) -> R {
    let i = if at.is_undefined() { -1 } else { ctx.to_number(at)? as i64 };
    if i < -1 || i > list.len() as i64 {
        return Err(exception(ctx, "IndexSizeError", "The index is outside the allowed range."));
    }
    let new = h.s.doc_mut().create_element(tag);
    let before = if i < 0 { None } else { list.get(i as usize).copied() };
    let parent = before.and_then(|b| h.s.doc().parent(b)).unwrap_or(parent);
    h.s.insert(ctx, parent, new, before)?;
    Ok(h.s.wrap(new).into())
}
fn delete_at(ctx: &mut Context, h: &NodeHost, list: Vec<NodeId>, at: &Value) -> R {
    let i = ctx.to_number(at)? as i64;
    let i = if i == -1 { list.len() as i64 - 1 } else { i };
    match usize::try_from(i).ok().and_then(|i| list.get(i)) {
        Some(&n) => h.s.remove(ctx, n),
        None if list.is_empty() => {}
        None => return Err(exception(ctx, "IndexSizeError", "The index is outside the allowed range.")),
    }
    Ok(U)
}
const IS_TR: fn(&Document, NodeId) -> bool = |d, n| d.element(n).is_some_and(|e| e.is("tr"));
const IS_CELL: fn(&Document, NodeId) -> bool = |d, n| d.element(n).is_some_and(|e| e.is("td") || e.is("th"));
const IS_TBODY: fn(&Document, NodeId) -> bool = |d, n| d.element(n).is_some_and(|e| e.is("tbody"));

fn list_of(ctx: &mut Context, this: &Value, name: &str) -> nw_js::JsResult<Vec<NodeId>> {
    let list = ctx.get_v(this, name)?;
    Ok(ctx.iterate_to_vec(&list)?.iter().filter_map(|v| node_of(v).map(|h| h.id)).collect())
}
fn tables(ctx: &mut Context, s: &Shared) {
    let table = s.proto("HTMLTableElement");
    for (name, tag) in [("caption", "caption"), ("tHead", "thead"), ("tFoot", "tfoot")] {
        table_part(ctx, &table, name, tag);
    }
    let section = s.proto("HTMLTableSectionElement");
    let row = s.proto("HTMLTableRowElement");
    getters(
        ctx,
        &table,
        &[
            ("rows", |ctx, this, _| Ok(collection::live(&this_element(ctx, this)?.s, this, Query::Rows).into())),
            ("tBodies", |ctx, this, _| Ok(collection::live(&this_element(ctx, this)?.s, this, Query::ChildMatching(IS_TBODY)).into())),
        ],
    );
    getters(ctx, &section, &[("rows", |ctx, this, _| Ok(collection::live(&this_element(ctx, this)?.s, this, Query::ChildMatching(IS_TR)).into()))]);
    getters(
        ctx,
        &row,
        &[
            ("cells", |ctx, this, _| Ok(collection::live(&this_element(ctx, this)?.s, this, Query::ChildMatching(IS_CELL)).into())),
            ("rowIndex", |ctx, this, _| {
                let h = this_element(ctx, this)?;
                let table = h.s.doc().ancestors_or_self(h.id).find(|&n| h.s.doc().element(n).is_some_and(|e| e.is("table")));
                let Some(t) = table else { return Ok((-1).into()) };
                let rows = list_of(ctx, &h.s.wrap(t).into(), "rows")?;
                Ok(rows.iter().position(|&r| r == h.id).map_or(Value::Int(-1), Value::from))
            }),
            ("sectionRowIndex", |ctx, this, _| {
                let h = this_element(ctx, this)?;
                let doc = h.s.doc();
                let i = doc.parent(h.id).and_then(|p| doc.children(p).filter(|&c| IS_TR(&doc, c)).position(|r| r == h.id));
                Ok(i.map_or(Value::Int(-1), Value::from))
            }),
        ],
    );
    methods(
        ctx,
        &table,
        &[
            ("insertRow", 0, |ctx, this, args| {
                let h = this_element(ctx, this)?;
                let rows = list_of(ctx, this, "rows")?;
                let last = rows.last().and_then(|&r| h.s.doc().parent(r));
                let body = last.or_else(|| h.s.doc().child_elements(h.id).filter(|&c| IS_TBODY(&h.s.doc(), c)).last());
                let parent = match body {
                    Some(b) => b,
                    None => {
                        let b = h.s.doc_mut().create_element("tbody");
                        h.s.insert(ctx, h.id, b, None)?;
                        b
                    }
                };
                insert_at(ctx, h, parent, rows, args.at(0), "tr")
            }),
            ("deleteRow", 1, |ctx, this, args| {
                let rows = list_of(ctx, this, "rows")?;
                let h = this_element(ctx, this)?;
                delete_at(ctx, h, rows, args.at(0))
            }),
            ("createTBody", 0, |ctx, this, _| {
                let h = this_element(ctx, this)?;
                let last = h.s.doc().child_elements(h.id).filter(|&c| IS_TBODY(&h.s.doc(), c)).last();
                let before = last.and_then(|l| h.s.doc().node(l).next_sibling());
                let b = h.s.doc_mut().create_element("tbody");
                h.s.insert(ctx, h.id, b, before)?;
                Ok(h.s.wrap(b).into())
            }),
        ],
    );
    methods(
        ctx,
        &section,
        &[
            ("insertRow", 0, |ctx, this, args| {
                let rows = list_of(ctx, this, "rows")?;
                let h = this_element(ctx, this)?;
                insert_at(ctx, h, h.id, rows, args.at(0), "tr")
            }),
            ("deleteRow", 1, |ctx, this, args| {
                let rows = list_of(ctx, this, "rows")?;
                let h = this_element(ctx, this)?;
                delete_at(ctx, h, rows, args.at(0))
            }),
        ],
    );
    methods(
        ctx,
        &row,
        &[
            ("insertCell", 0, |ctx, this, args| {
                let cells = list_of(ctx, this, "cells")?;
                let h = this_element(ctx, this)?;
                insert_at(ctx, h, h.id, cells, args.at(0), "td")
            }),
            ("deleteCell", 1, |ctx, this, args| {
                let cells = list_of(ctx, this, "cells")?;
                let h = this_element(ctx, this)?;
                delete_at(ctx, h, cells, args.at(0))
            }),
        ],
    );
    getters(
        ctx,
        &s.proto("HTMLTableCellElement"),
        &[("cellIndex", |ctx, this, _| {
            let h = this_element(ctx, this)?;
            let doc = h.s.doc();
            let i = doc.parent(h.id).and_then(|p| doc.children(p).filter(|&c| IS_CELL(&doc, c)).position(|r| r == h.id));
            Ok(i.map_or(Value::Int(-1), Value::from))
        })],
    );
}

fn dialog_show(ctx: &mut Context, this: &Value, modal: bool) -> R {
    let h = this_element(ctx, this)?;
    let open = h.s.attr(h.id, "open").is_some();
    h.s.hide_popovers(ctx, Some(h.id));
    let is_modal = h.s.doc().element(h.id).unwrap().state().contains(nw_dom::ElementState::MODAL);
    if open {
        if modal != is_modal {
            return Err(exception(ctx, "InvalidStateError", "The dialog is already open."));
        }
        return Ok(U);
    }
    if modal && !h.s.doc().is_connected(h.id) {
        return Err(exception(ctx, "InvalidStateError", "The element is not in a Document."));
    }
    if !h.s.before_toggle(ctx, h.id, true) || h.s.attr(h.id, "open").is_some() {
        return Ok(U);
    }
    h.s.toggled(ctx, h.id, true);
    h.s.set_attr(ctx, h.id, "open", Some(""));
    h.s.doc_mut().set_state(h.id, nw_dom::ElementState::MODAL, modal);
    h.s.dialog_opened(ctx, h.id);
    Ok(U)
}
fn dialog_close(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let value = if args.at(0).is_undefined() { None } else { Some(string(ctx, &args[0])?) };
    h.s.close_dialog(ctx, h.id, value);
    Ok(U)
}
fn dialog_request_close(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let value = if args.at(0).is_undefined() { None } else { Some(string(ctx, &args[0])?) };
    if h.s.attr(h.id, "open").is_some() {
        h.s.request_close(ctx, h.id, value);
    }
    Ok(U)
}

fn image_ctor(ctx: &mut Context, args: &[Value], nt: Option<&Object>) -> R {
    ctor_proto(ctx, nt)?;
    let s = shared(ctx);
    let id = s.doc_mut().create_element("img");
    for (i, name) in ["width", "height"].iter().enumerate() {
        if !args.at(i).is_undefined() {
            let v = num(ctx, args.at(i))?.to_string();
            s.set_attr(ctx, id, name, Some(&v));
        }
    }
    Ok(s.wrap(id).into())
}

/// Media elements answer like ones that never load anything.
fn media(ctx: &mut Context, proto: &Object) {
    crate::reflect::define(ctx, proto, MEDIA);
    for (name, v) in [("currentTime", 0.0), ("volume", 1.0), ("playbackRate", 1.0), ("defaultPlaybackRate", 1.0)] {
        ctx.def(proto, name, v, nw_js::ALL);
    }
    ctx.def(proto, "muted", false, nw_js::ALL);
    getters(
        ctx,
        proto,
        &[
            ("paused", |_, _, _| Ok(true.into())),
            ("ended", |_, _, _| Ok(false.into())),
            ("duration", |_, _, _| Ok(f64::NAN.into())),
            ("readyState", |_, _, _| Ok(0.into())),
            ("networkState", |_, _, _| Ok(3.into())),
            ("error", |_, _, _| Ok(Value::Null)),
            ("currentSrc", |ctx, this, _| ctx.get_v(this, "src")),
        ],
    );
    methods(
        ctx,
        proto,
        &[
            ("play", 0, |ctx, _, _| {
                let p = ctx.new_promise();
                let e = exception(ctx, "NotSupportedError", "Media playback is not supported.");
                ctx.reject_promise(&p, e);
                Ok(p.into())
            }),
            ("pause", 0, |_, _, _| Ok(U)),
            ("load", 0, |_, _, _| Ok(U)),
            ("canPlayType", 1, |_, _, _| Ok(js_str(""))),
        ],
    );
}

fn svg_owner(ctx: &mut Context, this: &Value, outermost: bool) -> R {
    let h = this_element(ctx, this)?;
    let found = {
        let doc = h.s.doc();
        let mut svgs = doc.ancestors_or_self(h.id).skip(1).filter(|&n| doc.element(n).is_some_and(|e| e.is_svg() && &**e.local_name() == "svg"));
        if outermost { svgs.last() } else { svgs.next() }
    };
    Ok(node_value(&h.s, found))
}
/// Methods and getters of an SVG element that `svg.js` implements.
fn svg_members(tag: &str) -> (&'static str, &'static str) {
    const SHAPE: &str = "getTotalLength getPointAtLength";
    match tag {
        "svg" => (
            "createSVGPoint createSVGMatrix createSVGRect createSVGNumber createSVGLength createSVGTransform createSVGTransformFromMatrix",
            "x y width height viewBox",
        ),
        "rect" => (SHAPE, "x y width height rx ry"),
        "circle" => (SHAPE, "cx cy r"),
        "ellipse" => (SHAPE, "cx cy rx ry"),
        "line" => (SHAPE, "x1 y1 x2 y2"),
        "polyline" | "polygon" => (SHAPE, "points"),
        "path" => (SHAPE, ""),
        "text" | "tspan" | "textPath" => ("getComputedTextLength getNumberOfChars", ""),
        "image" | "use" => ("", "x y width height href"),
        "a" => ("", "href"),
        "linearGradient" => ("", "x1 y1 x2 y2 href gradientTransform"),
        "radialGradient" => ("", "cx cy r href gradientTransform"),
        "pattern" => ("", "x y width height viewBox href patternTransform"),
        "foreignObject" | "mask" | "filter" => ("", "x y width height"),
        "symbol" | "marker" => ("", "viewBox"),
        _ => ("", ""),
    }
}

/// Members HTML and SVG elements have in common.
fn html_or_svg(ctx: &mut Context, proto: &Object) {
    crate::reflect::define(ctx, proto, "b:autofocus s:nonce");
    getters(ctx, proto, &[("dataset", crate::element::dataset)]);
    accessors(
        ctx,
        proto,
        &[("tabIndex", tab_index, set_tab_index), ("style", crate::style::inline, |ctx, this, args| {
            let v = string(ctx, args.at(0))?;
            let h = this_element(ctx, this)?;
            h.s.set_attr(ctx, h.id, "style", Some(&v));
            Ok(U)
        })],
    );
    methods(ctx, proto, &[("focus", 0, focus), ("blur", 0, blur)]);
    nw_node::events::define_handlers(ctx, proto, HANDLERS);
}

pub fn setup(ctx: &mut Context, s: &Rc<Shared>, element: (&Object, &Object)) {
    let html = class(ctx, "HTMLElement", Some(element), 0, crate::custom::construct_element);
    let p = &html.1;
    crate::reflect::define(
        ctx,
        p,
        "s:title s:lang e:dir~||ltr,rtl,auto b:hidden b:inert s:accessKey s:autocapitalize \
         e:enterKeyHint~||enter,done,go,next,previous,search,send e:inputMode~||none,text,tel,url,email,numeric,decimal,search s:itemId s:itemProp",
    );
    keyword_bool(ctx, p, "draggable", "true", "false", false);
    keyword_bool(ctx, p, "spellcheck", "true", "false", true);
    keyword_bool(ctx, p, "translate", "yes", "no", true);
    html_or_svg(ctx, p);
    accessors(
        ctx,
        p,
        &[
            ("innerText", get_inner_text, set_inner_text),
            ("outerText", get_inner_text, set_outer_text),
            ("contentEditable", content_editable, set_content_editable),
        ],
    );
    getters(
        ctx,
        p,
        &[("isContentEditable", |ctx, this, _| {
            let h = this_element(ctx, this)?;
            Ok(crate::editing::is_editable(&h.s.doc(), h.id).into())
        })],
    );
    methods(ctx, p, &[("click", 0, click)]);
    crate::popover::define(ctx, p);

    let parent = (&html.0, &html.1);
    // Interned for use as `&'static str` keys; a few dozen names per process.
    let intern = |name: String| -> &'static str {
        thread_local!(static NAMES: std::cell::RefCell<std::collections::HashSet<&'static str>> = Default::default());
        NAMES.with_borrow_mut(|set| {
            if let Some(n) = set.get(name.as_str()) {
                return *n;
            }
            let leaked: &'static str = Box::leak(name.into_boxed_str());
            set.insert(leaked);
            leaked
        })
    };
    let register = |name: &'static str, tags: &str, proto: Object| {
        for t in tags.split_ascii_whitespace() {
            s.html_tags.borrow_mut().insert(t.into(), proto.clone());
        }
        s.classes.borrow_mut().insert(name, proto);
    };
    for (short, tags, attrs) in CLASSES {
        let name = intern(format!("HTML{short}Element"));
        let (_, proto) = class(ctx, name, Some(parent), 0, crate::custom::construct_element);
        crate::reflect::define(ctx, &proto, attrs);
        if *short == "Track" {
            crate::script::members(ctx, &proto, "platform", "", "track");
        }
        register(name, tags, proto);
    }
    let base = class(ctx, "HTMLMediaElement", Some(parent), 0, crate::custom::construct_element);
    media(ctx, &base.1);
    crate::script::members(ctx, &base.1, "platform", "addTextTrack", "textTracks buffered played seekable");
    let audio = class(ctx, "HTMLAudioElement", Some((&base.0, &base.1)), 0, crate::custom::construct_element);
    register("HTMLAudioElement", "audio", audio.1);
    let video = class(ctx, "HTMLVideoElement", Some((&base.0, &base.1)), 0, crate::custom::construct_element);
    crate::reflect::define(ctx, &video.1, "n:width n:height u:poster b:playsInline");
    register("HTMLVideoElement", "video", video.1);
    let unknown = class(ctx, "HTMLUnknownElement", Some(parent), 0, crate::custom::construct_element);
    register("HTMLUnknownElement", "", unknown.1);
    register("HTMLElement", PLAIN, html.1.clone());

    getters(ctx, &s.proto("HTMLTemplateElement"), &[("content", template_content)]);
    accessors(ctx, &s.proto("HTMLTitleElement"), &[("text", get_text, set_text)]);
    let script = s.proto("HTMLScriptElement");
    accessors(
        ctx,
        &script,
        &[
            ("text", get_text, set_text),
            (
                "async",
                |ctx, this, _| {
                    let h = this_element(ctx, this)?;
                    Ok(h.s.attr(h.id, "async").is_some().into())
                },
                |ctx, this, args| {
                    let h = this_element(ctx, this)?;
                    let is_async = args.at(0).truthy();
                    h.extra().in_order = !is_async;
                    h.s.set_attr(ctx, h.id, "async", is_async.then_some(""));
                    Ok(U)
                },
            ),
        ],
    );
    if let Ok(Value::Object(c)) = ctx.get(&script, "constructor") {
        methods(
            ctx,
            &c,
            &[("supports", 1, |ctx, _, args| {
                let t = str_arg(ctx, args, 0)?;
                Ok(matches!(t.as_str(), "classic" | "module" | "importmap").into())
            })],
        );
    }
    let anchor = s.proto("HTMLAnchorElement");
    link_mixin(ctx, &anchor);
    accessors(ctx, &anchor, &[("text", get_text, set_text)]);
    link_mixin(ctx, &s.proto("HTMLAreaElement"));
    getters(
        ctx,
        &s.proto("HTMLLinkElement"),
        &[("sheet", crate::cssom::sheet)],
    );
    accessors(ctx, &s.proto("HTMLLinkElement"), &[REL_LIST]);
    let style = s.proto("HTMLStyleElement");
    getters(ctx, &style, &[("sheet", crate::cssom::sheet)]);
    accessors(ctx, &style, &[("disabled", crate::cssom::disabled, crate::cssom::set_disabled)]);
    getters(
        ctx,
        &s.proto("HTMLIFrameElement"),
        &[
            ("contentWindow", crate::frame::content_window),
            ("contentDocument", crate::frame::content_document),
        ],
    );
    accessors(
        ctx,
        &s.proto("HTMLIFrameElement"),
        &[("sandbox", |ctx, this, _| crate::element::token_list(ctx, this, "sandbox"), |ctx, this, args| crate::element::set_from(ctx, this, args, "sandbox"))],
    );
    let dialog = s.proto("HTMLDialogElement");
    methods(
        ctx,
        &dialog,
        &[
            ("show", 0, |ctx, this, _| dialog_show(ctx, this, false)),
            ("showModal", 0, |ctx, this, _| dialog_show(ctx, this, true)),
            ("close", 0, dialog_close), ("requestClose", 0, dialog_request_close),
        ],
    );
    accessors(
        ctx,
        &dialog,
        &[(
            "returnValue",
            |ctx, this, _| {
                let h = this_element(ctx, this)?;
                Ok(js_str(&h.extra().return_value))
            },
            |ctx, this, args| {
                let v = string(ctx, args.at(0))?;
                this_element(ctx, this)?.extra().return_value = v;
                Ok(U)
            },
        )],
    );
    tables(ctx, s);

    // `Image` and `Audio` create elements but are not classes of their own.
    let image = ctx.new_ctor("Image", 0, image_ctor);
    ctx.def(&image, nw_js::K::prototype, s.proto("HTMLImageElement"), 0);
    ctx.def(&ctx.global(), "Image", image, nw_js::HIDDEN);

    let svg = class(ctx, "SVGElement", Some(element), 0, illegal);
    html_or_svg(ctx, &svg.1);
    getters(
        ctx,
        &svg.1,
        &[
            ("ownerSVGElement", |ctx, this, _| svg_owner(ctx, this, false)),
            ("viewportElement", |ctx, this, _| svg_owner(ctx, this, false)),
        ],
    );
    crate::script::members(ctx, &svg.1, "svg", "", "className");
    let graphics = class(ctx, "SVGGraphicsElement", Some((&svg.0, &svg.1)), 0, illegal);
    getters(ctx, &graphics.1, &[("farthestViewportElement", |ctx, this, _| svg_owner(ctx, this, true))]);
    methods(ctx, &graphics.1, &[("getBBox", 0, crate::view::svg_bbox)]);
    crate::script::members(ctx, &graphics.1, "svg", "getCTM getScreenCTM", "transform");
    for (list, parent) in [(SVG_GRAPHICS, &graphics), (SVG_OTHER, &svg)] {
        for tag in list.split_ascii_whitespace() {
            let mut name = format!("SVG{}{}Element", tag[..1].to_ascii_uppercase(), &tag[1..]);
            if tag == "svg" || tag == "tspan" {
                name = if tag == "svg" { "SVGSVGElement".into() } else { "SVGTSpanElement".into() };
            }
            let (_, proto) = class(ctx, &name, Some((&parent.0, &parent.1)), 0, illegal);
            let (methods, getters) = svg_members(tag);
            crate::script::members(ctx, &proto, "svg", methods, getters);
            s.svg_tags.borrow_mut().insert(tag.into(), proto);
        }
    }
    let math = class(ctx, "MathMLElement", Some(element), 0, illegal);
    html_or_svg(ctx, &math.1);
    let mut classes = s.classes.borrow_mut();
    classes.insert("SVGElement", svg.1);
    classes.insert("MathMLElement", math.1);
}
