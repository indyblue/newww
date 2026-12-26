//! Form controls: values, options, validation and submission.

use crate::bind::*;
use crate::collection::{self, Query};
use crate::fields;
use crate::shared::*;
use nw_dom::{Document, Element, ElementState, NodeId, SelectionDirection};
use nw_js::{Args, Context, JsResult, Object, PropKey, Value};
use nw_node::events::{EventInit, fire};
use std::rc::Rc;

pub const BUBBLE: EventInit = EventInit { bubbles: true, cancelable: false, composed: false };
pub const CANCELABLE: EventInit = EventInit { bubbles: true, cancelable: true, composed: false };

/// `type` of an input or button, lower case and with unknown values replaced by the default.
pub fn control_type(e: &Element) -> &'static str {
    const INPUT: &[&str] = &[
        "text", "button", "checkbox", "color", "date", "datetime-local", "email", "file", "hidden", "image", "month", "number", "password", "radio",
        "range", "reset", "search", "submit", "tel", "time", "url", "week",
    ];
    let ty = e.attr("type").unwrap_or("");
    let find = |list: &[&'static str]| list.iter().copied().find(|t| t.eq_ignore_ascii_case(ty)).unwrap_or(list[0]);
    match &**e.local_name() {
        "input" => find(INPUT),
        "button" if e.has_attr("command") || e.has_attr("commandfor") => find(&["button", "submit", "reset"]),
        "button" => find(&["submit", "reset", "button"]),
        "textarea" => "textarea",
        "select" if e.has_attr("multiple") => "select-multiple",
        "select" => "select-one",
        name => ["fieldset", "output", "object"].into_iter().find(|n| *n == name).unwrap_or(""),
    }
}
/// Controls whose text the user edits with a caret.
pub fn is_text_control(e: &Element) -> bool {
    e.is("textarea")
        || e.is("input")
            && matches!(
                control_type(e),
                "text" | "search" | "tel" | "url" | "email" | "password" | "number" | "date" | "datetime-local" | "month" | "time" | "week"
            )
}
fn has_selection(e: &Element) -> bool {
    e.is("textarea") || e.is("input") && matches!(control_type(e), "text" | "search" | "tel" | "url" | "password")
}
/// Whether the user can read the value as it is.
pub fn shows_value(e: &Element) -> bool {
    e.is("textarea") || e.is("input") && matches!(control_type(e), "text" | "search" | "tel" | "url" | "email" | "number" | "submit" | "reset" | "button")
}
/// Whether the value is separate from the `value` attribute.
fn has_live_value(e: &Element) -> bool {
    !(e.is("input") && matches!(control_type(e), "hidden" | "submit" | "image" | "reset" | "button" | "checkbox" | "radio"))
}

fn is_listed(e: &Element) -> bool {
    e.state().contains(ElementState::FORM_CONTROL)
        || e.is_html() && matches!(&**e.local_name(), "button" | "fieldset" | "input" | "object" | "output" | "select" | "textarea")
}
/// `form.elements` or `fieldset.elements`.
pub fn controls(doc: &Document, owner: NodeId) -> Vec<NodeId> {
    let is_form = doc.element(owner).is_some_and(|e| e.is("form"));
    let listed = |&n: &NodeId| doc.element(n).is_some_and(|e| is_listed(e) && !(e.is("input") && control_type(e) == "image"));
    if !is_form {
        return doc.descendants(owner).filter(listed).collect();
    }
    let root = doc.root_of(owner);
    doc.descendants(root).filter(listed).filter(|&n| doc.form_owner(n) == Some(owner)).collect()
}
pub fn labels(doc: &Document, control: NodeId) -> Vec<NodeId> {
    let is_label = |&n: &NodeId| doc.element(n).is_some_and(|e| e.is("label")) && labeled_control(doc, n) == Some(control);
    doc.descendants(doc.root_of(control)).filter(is_label).collect()
}
/// The control a label is for.
pub fn labeled_control(doc: &Document, label: NodeId) -> Option<NodeId> {
    let labelable = |&n: &NodeId| {
        doc.element(n).is_some_and(|e| {
            e.is_html()
                && (matches!(&**e.local_name(), "button" | "meter" | "output" | "progress" | "select" | "textarea")
                    || e.state().contains(ElementState::FORM_CONTROL)
                    || e.is("input") && control_type(e) != "hidden")
        })
    };
    match doc.attr(label, "for") {
        Some(id) => doc.element_by_id_near(label, id).filter(labelable),
        None => doc.descendants(label).find(labelable),
    }
}

/// `form.name` and `select[0]`.
pub fn named_item(h: &NodeHost, key: &PropKey) -> Option<Object> {
    let id = {
        let doc = h.s.doc();
        let e = doc.element(h.id)?;
        if e.is("select") {
            let PropKey::Index(i) = key else { return None };
            doc.options(h.id).get(*i as usize).copied()?
        } else {
            match key {
                PropKey::Index(i) => controls(&doc, h.id).get(*i as usize).copied()?,
                PropKey::Atom(a) if a.is_string() && !a.as_str().is_empty() => {
                    drop(doc);
                    return controls_named(&h.s, h.id, &a.as_str().to_string());
                }
                _ => return None,
            }
        }
    };
    Some(h.s.wrap(id))
}
pub fn is_named(doc: &Document, id: NodeId, name: &str) -> bool {
    doc.element(id).is_some_and(|e| e.id().is_some_and(|i| **i == *name) || e.is_html() && e.attr("name") == Some(name))
}
/// The control with a name or ID, or a list of them if there are several.
pub fn controls_named(s: &Rc<Shared>, owner: NodeId, name: &str) -> Option<Object> {
    let found = Query::ControlsNamed(name.to_owned()).run(&s.doc(), owner);
    match found[..] {
        [] => None,
        [one] => Some(s.wrap(one)),
        _ => Some(collection::live(s, &s.wrap(owner).into(), Query::ControlsNamed(name.to_owned()))),
    }
}

// ---------------------------------------------------------------------------------------------
// Values

/// Value sanitization of the input types where it matters.
fn sanitize(e: &Element, v: String) -> String {
    if e.is("textarea") {
        return if v.contains('\r') { v.replace("\r\n", "\n").replace('\r', "\n") } else { v };
    }
    let line = |v: String| if v.contains(['\n', '\r']) { v.replace(['\n', '\r'], "") } else { v };
    match control_type(e) {
        "range" => {
            let limits = fields::limits(e);
            let middle = || (limits.min.unwrap_or(0.0) + limits.max.unwrap_or(0.0)) / 2.0;
            fields::format("range", limits.closest(fields::parse("range", &v).unwrap_or_else(middle)))
        }
        ty @ "datetime-local" => fields::parse(ty, &v).map(|n| fields::format(ty, n)).unwrap_or_default(),
        ty if fields::is_numeric(ty) => if fields::parse(ty, &v).is_some() { v } else { String::new() },
        "color" => {
            let ok = v.len() == 7 && v.starts_with('#') && v[1..].bytes().all(|b| b.is_ascii_hexdigit());
            if ok { v.to_ascii_lowercase() } else { "#000000".into() }
        }
        "email" if e.has_attr("multiple") => line(v).split(',').map(str::trim).collect::<Vec<_>>().join(","),
        "email" | "url" => line(v).trim().to_owned(),
        _ => line(v),
    }
}

impl Shared {
    /// `value` as scripts see it.
    pub fn value(&self, id: NodeId) -> String {
        let doc = self.doc();
        let Some(e) = doc.element(id) else { return String::new() };
        let v = doc.value(id);
        if e.is("input") && has_live_value(e) || e.is("textarea") { sanitize(e, v) } else { v }
    }
    /// Sets `value` as scripts do.
    pub fn set_value(self: &Rc<Self>, ctx: &mut Context, id: NodeId, v: String) -> JsResult<()> {
        let (live, file, select, v) = {
            let doc = self.doc();
            let Some(e) = doc.element(id) else { return Ok(()) };
            let live = has_live_value(e);
            (live, e.is("input") && control_type(e) == "file", e.is("select"), if live { sanitize(e, v) } else { v })
        };
        if file {
            crate::desktop::set_files(&self.wrap(id), None);
            if !v.is_empty() {
                return Err(exception(ctx, "InvalidStateError", "This input element accepts a filename, which may only be set to the empty string."));
            }
        } else if select {
            self.doc_mut().set_value(id, &v);
        } else if live {
            self.doc_mut().set_value(id, &v);
            self.forget_edits(id);
        } else {
            self.set_attr(ctx, id, "value", Some(&v));
        }
        self.version.set(self.version.get() + 1);
        Ok(())
    }

    /// Makes one option of a `<select>` the only selected one.
    pub fn select_index(&self, select: NodeId, index: Option<usize>) {
        let option = index.and_then(|i| self.doc().options(select).get(i).copied());
        self.doc_mut().select_option(select, option);
        self.version.set(self.version.get() + 1);
    }

    fn reset_form(self: &Rc<Self>, form: NodeId) {
        let controls = controls(&self.doc(), form);
        let mut doc = self.doc_mut();
        for c in controls {
            for o in doc.options(c) {
                doc.reset_control(o);
            }
            doc.reset_control(c);
        }
        self.version.set(self.version.get() + 1);
    }
}

/// Fires `reset` and resets unless canceled.
pub fn reset(ctx: &mut Context, s: &Rc<Shared>, form: NodeId) {
    if fire(ctx, &s.wrap(form), "Event", "reset", CANCELABLE, &[]) {
        s.reset_form(form);
        let all = controls(&s.doc(), form);
        for c in all {
            let text = s.existing(c).and_then(|o| o.host::<NodeHost>()?.extra().default_value.take());
            if let Some(text) = text {
                s.set_text_content(ctx, c, &text);
            }
            crate::shadow::form_callback(ctx, s, c, "formResetCallback", &[]);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Validation

const VALIDITY: &[&str] = &[
    "valueMissing", "typeMismatch", "patternMismatch", "tooLong", "tooShort", "rangeUnderflow", "rangeOverflow", "stepMismatch", "badInput",
    "customError",
];

fn will_validate(doc: &Document, id: NodeId) -> bool {
    let Some(e) = doc.element(id).filter(|e| is_listed(e)) else { return false };
    let barred = matches!(control_type(e), "hidden" | "reset" | "button" | "fieldset" | "output" | "object");
    let suggestion = || doc.ancestors_or_self(id).any(|n| doc.element(n).is_some_and(|e| e.is("datalist")));
    !barred && is_mutable(doc, id) && !suggestion()
}
fn is_mutable(doc: &Document, id: NodeId) -> bool {
    !doc.is_disabled(id) && !doc.element(id).is_some_and(|e| e.has_attr("readonly") && is_text_control(e))
}

/// Failed checks (as indices into `VALIDITY`) and a message for the first.
fn check(ctx: &mut Context, s: &Rc<Shared>, id: NodeId) -> (Vec<usize>, String) {
    let custom = s.existing(id).and_then(|o| o.host::<NodeHost>().map(|h| h.extra().validity_message.clone())).unwrap_or_default();
    let object = s.wrap(id);
    let value = match object.host::<NodeHost>().map(|h| current_value(ctx, h)) {
        Some(Ok(v)) => v,
        _ => String::new(),
    };
    let mut out = Vec::new();
    let mut message = String::new();
    let mut pattern = None;
    let several;
    {
        let doc = s.doc();
        let e = doc.element(id).unwrap();
        let mut fail = |i: usize, m: String| {
            if out.is_empty() {
                message = m;
            }
            out.push(i);
        };
        let ty = control_type(e);
        several = ty == "email" && e.has_attr("multiple");
        let number = |name: &str| e.attr(name).and_then(|v| v.trim().parse::<f64>().ok());
        let checked = |n: NodeId| doc.element(n).unwrap().state().contains(ElementState::CHECKED);
        if ty == "radio" {
            let group = doc.radio_group(id);
            if group.iter().any(|&r| doc.attr(r, "required").is_some()) && !group.iter().any(|&r| checked(r)) {
                fail(0, "Please select one of these options.".into());
            }
        } else if e.has_attr("required") {
            match ty {
                "checkbox" if !checked(id) => fail(0, "Please check this box if you want to proceed.".into()),
                "checkbox" => {}
                "select-one" | "select-multiple" => {
                    if doc.selected_options(id).iter().all(|&o| doc.is_placeholder(id, o)) {
                        fail(0, "Please select an item in the list.".into());
                    }
                }
                _ if value.is_empty() && is_mutable(&doc, id) => fail(0, "Please fill out this field.".into()),
                _ => {}
            }
        }
        if !value.is_empty() && (e.is("input") || e.is("textarea")) {
            if ty == "email" {
                let ok = |v: &str| v.split_once('@').is_some_and(|(a, b)| !a.is_empty() && !b.is_empty() && !b.contains('@') && !v.contains(char::is_whitespace));
                let all = if several { value.split(',').all(|v| ok(v.trim())) } else { ok(&value) };
                if !all {
                    fail(1, "Please enter an email address.".into());
                }
            }
            if ty == "url" && crate::url::Url::parse(&value, None).is_none() {
                fail(1, "Please enter a URL.".into());
            }
            // Scripts may set what they like.
            let edited = e.form().is_some_and(|f| f.edited);
            let len = utf16_len(&value) as f64;
            if let Some(max) = number("maxlength").filter(|&m| edited && m >= 0.0 && len > m) {
                fail(3, format!("Please shorten this text to {max} characters or less."));
            }
            if let Some(min) = number("minlength").filter(|&m| edited && len < m) {
                fail(4, format!("Please lengthen this text to {min} characters or more."));
            }
            if let Some(v) = fields::parse(ty, &value).filter(|_| fields::is_numeric(ty)) {
                let limits = fields::limits(e);
                let (low, high) = (limits.min.is_some_and(|m| v < m), limits.max.is_some_and(|m| v > m));
                // From late at night to early in the morning
                let over_midnight = ty == "time" && limits.min.zip(limits.max).is_some_and(|(a, b)| a > b);
                let (low, high) = if over_midnight { (low && high, low && high) } else { (low, high) };
                let is_date = fields::is_date(ty);
                if low {
                    let min = fields::format(ty, limits.min.unwrap_or(0.0));
                    fail(5, if is_date { format!("Value must be {min} or later.") } else { format!("Value must be greater than or equal to {min}.") });
                }
                if high {
                    let max = fields::format(ty, limits.max.unwrap_or(0.0));
                    fail(6, if is_date { format!("Value must be {max} or earlier.") } else { format!("Value must be less than or equal to {max}.") });
                }
                if !limits.is_step(v) {
                    fail(7, "Please enter a valid value.".into());
                }
            }
            if e.is("input") {
                pattern = e.attr("pattern").map(str::to_owned);
            }
        }
    }
    if let Some(p) = pattern
        && let Ok(re) = regexp(ctx, &p)
        && let parts = if several { value.split(',').map(str::trim).collect() } else { vec![&*value] }
        && parts.iter().any(|v| ctx.invoke(&re, "test", &[js_str(v)]).is_ok_and(|v| !v.truthy()))
    {
        if out.is_empty() {
            message = "Please match the requested format.".into();
        }
        out.push(2);
    }
    if !custom.is_empty() {
        out.push(9);
        message = custom;
    }
    (out, message)
}
fn regexp(ctx: &mut Context, pattern: &str) -> R {
    let c = ctx.intr(nw_js::I::RegExp);
    // It has to be valid without the group, too.
    ctx.construct(&c, &[js_str(pattern), js_str("v")], None)?;
    ctx.construct(&c, &[js_str(&format!("^(?:{pattern})$")), js_str("v")], None)
}

/// `checkValidity()` of a control: fires `invalid` when it fails.
fn check_validity(ctx: &mut Context, s: &Rc<Shared>, id: NodeId) -> bool {
    if !will_validate(&s.doc(), id) || check(ctx, s, id).0.is_empty() {
        return true;
    }
    fire(ctx, &s.wrap(id), "Event", "invalid", EventInit { cancelable: true, ..Default::default() }, &[]);
    false
}
/// Invalid controls of a form, each after its `invalid` event.
fn invalid_controls(ctx: &mut Context, s: &Rc<Shared>, form: NodeId) -> Vec<NodeId> {
    let all = controls(&s.doc(), form);
    all.into_iter().filter(|&c| s.doc().get(c).is_some() && !check_validity(ctx, s, c)).collect()
}
fn report(ctx: &mut Context, s: &Rc<Shared>, invalid: &[NodeId]) {
    if let Some(&first) = invalid.first() {
        if s.can_focus(first) {
            s.set_focus(ctx, Some(first), true);
        }
        let message = check(ctx, s, first).1;
        let rect = s.with_layout(|l, doc| l.bounding_rect(doc, first));
        s.hooks.emit(crate::page::Event::Invalid { control: first, rect, message });
    }
}

fn validation(ctx: &mut Context, protos: &[Object]) {
    for p in protos {
        getters(
            ctx,
            p,
            &[
                ("willValidate", |ctx, this, _| {
                    let h = this_element(ctx, this)?;
                    Ok(will_validate(&h.s.doc(), h.id).into())
                }),
                ("validity", |ctx, this, _| {
                    let h = this_element(ctx, this)?;
                    let failed = check(ctx, &h.s, h.id).0;
                    let o = ctx.new_object_with_proto(Some(h.s.proto("ValidityState")));
                    for (i, name) in VALIDITY.iter().enumerate() {
                        ctx.def(&o, *name, failed.contains(&i), nw_js::ALL);
                    }
                    ctx.def(&o, "valid", failed.is_empty(), nw_js::ALL);
                    Ok(o.into())
                }),
                ("validationMessage", |ctx, this, _| {
                    let h = this_element(ctx, this)?;
                    let msg = if will_validate(&h.s.doc(), h.id) { check(ctx, &h.s, h.id).1 } else { String::new() };
                    Ok(js_str(&msg))
                }),
            ],
        );
        methods(
            ctx,
            p,
            &[
                ("checkValidity", 0, |ctx, this, _| {
                    let h = this_element(ctx, this)?;
                    Ok(check_validity(ctx, &h.s, h.id).into())
                }),
                ("reportValidity", 0, |ctx, this, _| {
                    let h = this_element(ctx, this)?;
                    let ok = check_validity(ctx, &h.s, h.id);
                    if !ok {
                        report(ctx, &h.s, &[h.id]);
                    }
                    Ok(ok.into())
                }),
                ("setCustomValidity", 1, |ctx, this, args| {
                    let h = this_element(ctx, this)?;
                    let m = str_arg(ctx, args, 0)?;
                    h.extra().validity_message = m;
                    Ok(U)
                }),
            ],
        );
    }
}

// ---------------------------------------------------------------------------------------------
// Submission

/// The entries a form submits: name and value.
pub fn entries(s: &Shared, form: NodeId, submitter: Option<NodeId>) -> Vec<(String, String)> {
    let doc = s.doc();
    let mut out = Vec::new();
    for c in controls(&doc, form) {
        let e = doc.element(c).unwrap();
        let ty = control_type(e);
        let button = e.is("button") || matches!(ty, "submit" | "reset" | "button" | "image");
        let unchecked = matches!(ty, "checkbox" | "radio") && !e.state().contains(ElementState::CHECKED);
        if doc.is_disabled(c) || button && submitter != Some(c) || unchecked || matches!(ty, "fieldset" | "object" | "output" | "file") {
            continue;
        }
        let name = e.attr("name").filter(|n| !n.is_empty());
        if e.state().contains(ElementState::FORM_CONTROL) {
            let o = s.existing(c);
            let values = o.as_ref().and_then(|o| o.host::<NodeHost>()).map(|h| h.extra().form_value.clone()).unwrap_or_default();
            out.extend(values.into_iter().filter_map(|(n, v)| Some((n.or(name.map(str::to_owned))?, v))));
            continue;
        }
        let Some(name) = name else { continue };
        if e.is("select") {
            out.extend(doc.selected_options(c).into_iter().filter(|&o| !doc.is_disabled(o)).map(|o| (name.to_owned(), doc.value(o))));
        } else {
            out.push((name.to_owned(), s.value(c)));
            if let Some(name) = e.attr("dirname").filter(|n| !n.is_empty() && (e.is("textarea") || has_selection(e) || matches!(ty, "email" | "hidden"))) {
                out.push((name.to_owned(), if doc.is_rtl(c) { "rtl" } else { "ltr" }.to_owned()));
            }
        }
    }
    out
}

/// `application/x-www-form-urlencoded`
fn urlencode(entries: &[(String, String)]) -> String {
    let enc = |s: &str| {
        let mut out = String::new();
        for b in s.replace("\r\n", "\n").replace('\n', "\r\n").bytes() {
            match b {
                b' ' => out.push('+'),
                b'*' | b'-' | b'.' | b'_' | b'0'..=b'9' | b'A'..=b'Z' | b'a'..=b'z' => out.push(b as char),
                b => out.push_str(&format!("%{b:02X}")),
            }
        }
        out
    };
    entries.iter().map(|(k, v)| format!("{}={}", enc(k), enc(v))).collect::<Vec<_>>().join("&")
}

/// The body of a form that is sent with POST.
fn post(ctx: &mut Context, s: &Rc<Shared>, form: NodeId, submitter: Option<NodeId>, enctype: &str) -> JsResult<crate::Post> {
    if enctype.eq_ignore_ascii_case("multipart/form-data") {
        let g = ctx.global();
        let Value::Object(class) = ctx.get(&g, "FormData")? else { return Err(ctx.type_error("FormData is no class")) };
        let by = node_value(s, submitter);
        let data = ctx.construct(&class, &[s.wrap(form).into(), if by.is_null() { U } else { by }], None)?;
        let encode = nw_node::builtin::require_member(ctx, "internal/blob", "encodeForm")?;
        let encoded = ctx.call(&encode, &U, &[data])?;
        let (body, content_type) = (ctx.get_v(&encoded, 0u32)?, ctx.get_v(&encoded, 1u32)?);
        return Ok(crate::Post { content_type: string(ctx, &content_type)?, body: nw_node::util::bytes_arg(ctx, &body)? });
    }
    let entries = entries(s, form, submitter);
    Ok(if enctype.eq_ignore_ascii_case("text/plain") {
        crate::Post { content_type: "text/plain".into(), body: entries.iter().map(|(k, v)| format!("{k}={v}\r\n")).collect::<String>().into_bytes() }
    } else {
        crate::Post { content_type: "application/x-www-form-urlencoded".into(), body: urlencode(&entries).into_bytes() }
    })
}
/// Validates, fires `submit` and submits. `submitter` is the button used, if any.
pub fn request_submit(ctx: &mut Context, s: &Rc<Shared>, form: NodeId, submitter: Option<NodeId>) {
    let o = s.wrap(form);
    let submitting = |on: bool| std::mem::replace(&mut o.host::<NodeHost>().expect("a form is a node").extra().submitting, on);
    // Its own listeners asked for it again.
    if submitting(true) {
        return;
    }
    let sent = s.doc().is_connected(form) && may_submit(ctx, s, form, submitter);
    submitting(false);
    if sent && s.doc().get(form).is_some_and(|_| s.doc().is_connected(form)) {
        submit(ctx, s, form, submitter);
    }
}
fn may_submit(ctx: &mut Context, s: &Rc<Shared>, form: NodeId, submitter: Option<NodeId>) -> bool {
    let validate = s.attr(form, "novalidate").is_none() && submitter.is_none_or(|b| s.attr(b, "formnovalidate").is_none());
    if validate {
        let invalid = invalid_controls(ctx, s, form);
        if !invalid.is_empty() {
            report(ctx, s, &invalid);
            return false;
        }
    }
    let by = node_value(s, submitter);
    fire(ctx, &s.wrap(form), "SubmitEvent", "submit", CANCELABLE, &[("submitter", by)])
}
/// Submits without an event, as `form.submit()` does.
fn submit(ctx: &mut Context, s: &Rc<Shared>, form: NodeId, submitter: Option<NodeId>) {
    let setting = |name: &str| submitter.and_then(|b| s.attr(b, &format!("form{name}"))).or_else(|| s.attr(form, name)).unwrap_or_default();
    let method = setting("method").to_ascii_lowercase();
    if method == "dialog" {
        let dialog = s.doc().ancestors_or_self(form).find(|&n| s.doc().element(n).is_some_and(|e| e.is("dialog")));
        if let Some(d) = dialog {
            let value = submitter.and_then(|b| s.attr(b, "value"));
            s.close_dialog(ctx, d, value);
        }
        return;
    }
    if s.hooks.outer.as_ref().is_some_and(|o| !o.allows("allow-forms")) {
        return;
    }
    let mut url = s.resolve_url(&setting("action"));
    let post = if url.starts_with("javascript:") {
        None
    } else if method == "post" {
        match post(ctx, s, form, submitter, &setting("enctype")) {
            Ok(p) => Some(p),
            Err(e) => return nw_node::event_loop::report_uncaught(ctx, &e),
        }
    } else {
        let base = url.split(['?', '#']).next().unwrap_or("").to_owned();
        url = format!("{base}?{}", urlencode(&entries(s, form, submitter)));
        None
    };
    let target = s.target_of([submitter.and_then(|b| s.attr(b, "formtarget")), s.attr(form, "target")]);
    s.submit_later(ctx, crate::Navigation { url, target, post });
}

// ---------------------------------------------------------------------------------------------
// Properties

fn get_value(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    Ok(js_str(&current_value(ctx, h)?))
}
fn current_value(ctx: &mut Context, h: &NodeHost) -> JsResult<String> {
    let is_file = h.s.doc().element(h.id).is_some_and(|e| e.is("input") && control_type(e) == "file");
    if is_file {
        // All a page learns about the place of a file.
        let files = crate::desktop::files(ctx, h)?;
        let Some(first) = ctx.get(&files, 0u32)?.as_object().cloned() else { return Ok(String::new()) };
        let name = ctx.get(&first, "name")?;
        return Ok(format!("C:\\fakepath\\{}", string(ctx, &name)?));
    }
    Ok(h.s.value(h.id))
}
fn set_value(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let v = string_or_empty(ctx, args.at(0))?;
    h.s.set_value(ctx, h.id, v)?;
    Ok(U)
}
fn get_type(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    Ok(js_str(control_type(h.s.doc().element(h.id).unwrap())))
}
fn set_type(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let v = string(ctx, args.at(0))?;
    h.s.set_attr(ctx, h.id, "type", Some(&v));
    Ok(U)
}
fn get_form(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let form = h.s.doc().form_owner(h.id);
    Ok(node_value(&h.s, form))
}
fn form_of(ctx: &mut Context, this: &Value, control: fn(&Document, NodeId) -> Option<NodeId>) -> R {
    let h = this_element(ctx, this)?;
    let doc = h.s.doc();
    let form = control(&doc, h.id).and_then(|c| doc.form_owner(c));
    drop(doc);
    Ok(node_value(&h.s, form))
}
fn get_labels(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    if control_type(h.s.doc().element(h.id).unwrap()) == "hidden" {
        return Ok(Value::Null);
    }
    Ok(collection::live(&h.s, this, Query::Labels).into())
}
fn get_state(ctx: &mut Context, this: &Value, bit: ElementState) -> R {
    let h = this_element(ctx, this)?;
    Ok(h.s.doc().element(h.id).unwrap().state().contains(bit).into())
}
fn set_checked(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    h.s.doc_mut().set_checked_exclusive(h.id, args.at(0).truthy());
    h.s.version.set(h.s.version.get() + 1);
    Ok(U)
}

/// Text selection of a control, None when its type has none.
fn selection(h: &NodeHost) -> Option<(u32, u32, SelectionDirection)> {
    let doc = h.s.doc();
    let e = doc.element(h.id)?;
    if !has_selection(e) {
        return None;
    }
    let len = utf16_len(&doc.value(h.id)) as u32;
    Some(e.form().map_or((0, 0, SelectionDirection::None), |f| (f.selection_start.min(len), f.selection_end.min(len), f.selection_direction)))
}
fn set_selection(ctx: &mut Context, h: &NodeHost, start: u32, end: u32, dir: SelectionDirection) -> JsResult<()> {
    let Some(old) = selection(h) else {
        return Err(exception(ctx, "InvalidStateError", "The input element's type does not support selection."));
    };
    h.s.doc_mut().set_selection(h.id, start.min(end), end, dir);
    if selection(h) != Some(old) {
        h.s.selection_changed(ctx, Some(h.id));
        let o = h.s.wrap(h.id);
        nw_node::event_loop::EventLoop::of(ctx).add_timer(std::time::Duration::ZERO, false, move |ctx| {
            fire(ctx, &o, "Event", "select", BUBBLE, &[]);
            Ok(())
        });
    }
    Ok(())
}
fn direction(name: &str) -> SelectionDirection {
    match name {
        "forward" => SelectionDirection::Forward,
        "backward" => SelectionDirection::Backward,
        _ => SelectionDirection::None,
    }
}

fn step(ctx: &mut Context, this: &Value, args: &[Value], sign: f64) -> R {
    let h = this_element(ctx, this)?;
    let n = if args.at(0).is_undefined() { 1.0 } else { num(ctx, &args[0])?.trunc() };
    if numeric_type(ctx, h)?.step.is_none() {
        return Err(exception(ctx, "InvalidStateError", "This form element does not have an allowed value step."));
    }
    crate::input::step_number(ctx, &h.s, h.id, n * sign);
    Ok(U)
}
/// The limits of an input whose values are numbers; an error for the others.
fn numeric_type(ctx: &mut Context, h: &NodeHost) -> JsResult<fields::Limits> {
    let limits = fields::limits(h.s.doc().element(h.id).unwrap());
    if fields::is_numeric(limits.ty) { Ok(limits) } else { Err(exception(ctx, "InvalidStateError", "This input element does not support Number values.")) }
}
/// Whether the type has a `valueAsDate`.
fn has_date(ty: &str) -> bool {
    fields::is_date(ty) && ty != "datetime-local"
}
fn value_as_number(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let ty = control_type(h.s.doc().element(h.id).unwrap());
    let n = if fields::is_numeric(ty) { fields::parse(ty, &h.s.value(h.id)) } else { None };
    Ok(n.unwrap_or(f64::NAN).into())
}
fn set_value_as_number(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let n = ctx.to_number(args.at(0))?;
    if n.is_infinite() {
        return Err(ctx.type_error("The value provided is infinite."));
    }
    let ty = numeric_type(ctx, h)?.ty;
    h.s.set_value(ctx, h.id, fields::format(ty, n))?;
    Ok(U)
}
fn value_as_date(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let ty = control_type(h.s.doc().element(h.id).unwrap());
    match fields::parse(ty, &h.s.value(h.id)).filter(|_| has_date(ty)) {
        // Months are counted, dates are not.
        Some(n) if ty == "month" => date_object(ctx, fields::parse("date", &format!("{}-01", fields::format(ty, n))).unwrap_or(f64::NAN)),
        Some(n) => date_object(ctx, n),
        None => Ok(Value::Null),
    }
}
fn set_value_as_date(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let ty = control_type(h.s.doc().element(h.id).unwrap());
    if !has_date(ty) {
        return Err(exception(ctx, "InvalidStateError", "This input element does not support Date values."));
    }
    let n = if args.at(0).is_null() {
        f64::NAN
    } else if args.at(0).as_object().is_some_and(|o| o.class_name() == "Date") {
        num(ctx, args.at(0))?
    } else {
        return Err(ctx.type_error("The provided value is not a Date."));
    };
    let mut text = fields::format(if ty == "month" { "date" } else { ty }, if ty == "time" { n.rem_euclid(864e5) } else { n });
    if ty == "month" {
        text.truncate(text.rfind('-').unwrap_or(0));
    }
    h.s.set_value(ctx, h.id, text)?;
    Ok(U)
}
fn date_object(ctx: &mut Context, n: f64) -> R {
    let g = ctx.global();
    match ctx.get(&g, "Date")? {
        Value::Object(c) => ctx.construct(&c, &[n.into()], None),
        _ => Ok(U),
    }
}

fn selected_index(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let doc = h.s.doc();
    let i = doc.selected_option(h.id).and_then(|s| doc.options(h.id).iter().position(|&o| o == s));
    Ok(i.map_or(Value::Int(-1), Value::from))
}
fn options(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    Ok(own_list(h, this, Query::Options))
}
/// The one list object that an element always returns for its options or controls.
fn own_list(h: &NodeHost, this: &Value, query: Query) -> Value {
    let list = h.extra().list.clone();
    list.unwrap_or_else(|| h.extra().list.insert(collection::live(&h.s, this, query)).clone()).into()
}
fn select_add(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let new = new_node_arg(ctx, args, 0)?;
    let before = match args.at(1) {
        v if v.is_nullish() => None,
        v if v.is_object() => node_of(v).map(|h| h.id),
        v => {
            let i = num(ctx, v)?;
            if i < 0.0 { None } else { h.s.doc().options(h.id).get(i as usize).copied() }
        }
    };
    let parent = before.and_then(|b| h.s.doc().parent(b)).unwrap_or(h.id);
    h.s.insert(ctx, parent, new, before)?;
    Ok(U)
}
fn select_remove(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    if args.is_empty() {
        h.s.remove(ctx, h.id);
        return Ok(U);
    }
    let i = num(ctx, &args[0])?;
    let option = if i < 0.0 { None } else { h.s.doc().options(h.id).get(i as usize).copied() };
    if let Some(o) = option {
        h.s.remove(ctx, o);
    }
    Ok(U)
}
fn owner_select(doc: &Document, option: NodeId) -> Option<NodeId> {
    doc.ancestors_or_self(option).skip(1).find(|&n| doc.element(n).is_some_and(|e| e.is("select")))
}
fn option_ctor(ctx: &mut Context, args: &[Value], nt: Option<&Object>) -> R {
    ctor_proto(ctx, nt)?;
    let s = shared(ctx);
    let id = s.doc_mut().create_element("option");
    if !args.at(0).is_undefined() {
        let text = string(ctx, &args[0])?;
        s.doc_mut().set_text_content(id, &text);
    }
    if !args.at(1).is_undefined() {
        let v = string(ctx, &args[1])?;
        s.set_attr(ctx, id, "value", Some(&v));
    }
    if args.at(2).truthy() {
        s.set_attr(ctx, id, "selected", Some(""));
    }
    s.doc_mut().set_state(id, ElementState::CHECKED, args.at(3).truthy());
    Ok(s.wrap(id).into())
}

fn keyword(ctx: &mut Context, this: &Value, name: &str, known: &[&'static str]) -> R {
    let h = this_element(ctx, this)?;
    let v = h.s.attr(h.id, name).unwrap_or_default();
    Ok(js_str(known.iter().copied().find(|k| k.eq_ignore_ascii_case(&v)).unwrap_or(known[0])))
}

/// Where a form or button sends to; the page itself if it does not say.
fn target_url(ctx: &mut Context, this: &Value, attr: &str) -> R {
    let h = this_element(ctx, this)?;
    let url = h.s.attr(h.id, attr).filter(|u| !u.is_empty());
    Ok(js_str(&url.map_or_else(|| h.s.location.href(), |u| h.s.resolve_at(h.id, &u))))
}

fn progress_value(h: &NodeHost) -> (Option<f64>, f64) {
    let get = |n: &str| h.s.attr(h.id, n).and_then(|v| v.trim().parse::<f64>().ok());
    let max = get("max").filter(|m| *m > 0.0).unwrap_or(1.0);
    (get("value").map(|v| v.clamp(0.0, max)), max)
}

/// The `fill` of `new FormData(form, submitter)`: (data, form, submitter)
fn fill_form_data(ctx: &mut Context, _: &Value, args: &[Value]) -> R {
    let o = args.at(0);
    let Some(h) = node_of(args.at(1)).filter(|h| h.s.doc().element(h.id).is_some_and(|e| e.is("form"))) else {
        return Err(ctx.type_error("Failed to construct 'FormData': parameter 1 is not of type 'HTMLFormElement'."));
    };
    let submitter = opt_node_arg(ctx, args, 2)?;
    for (k, v) in entries(&h.s, h.id, submitter) {
        ctx.invoke(o, "append", &[js_str(&k), js_str(&v)])?;
    }
    let files: Vec<_> = {
        let doc = h.s.doc();
        let wanted = |c: &NodeId| doc.element(*c).is_some_and(|e| control_type(e) == "file") && !doc.is_disabled(*c);
        controls(&doc, h.id).into_iter().filter(wanted).filter_map(|c| Some((h.s.attr(c, "name")?, c))).collect()
    };
    for (name, c) in files {
        let input = h.s.wrap(c);
        let list = ctx.get(&input, "files")?;
        let mut list = ctx.iterate_to_vec(&list)?;
        // Something is sent for an input without files too.
        if list.is_empty() {
            let g = ctx.global();
            let Value::Object(class) = ctx.get(&g, "File")? else { continue };
            let (parts, options) = (ctx.new_array(vec![]), ctx.new_object());
            ctx.def(&options, "type", js_str("application/octet-stream"), nw_js::ALL);
            list.push(ctx.construct(&class, &[parts.into(), js_str(""), options.into()], None)?);
        }
        for f in list {
            ctx.invoke(o, "append", &[js_str(&name), f])?;
        }
    }
    if let Some(form) = args.at(1).as_object() {
        fire(ctx, form, "FormDataEvent", "formdata", BUBBLE, &[("formData", o.clone())]);
    }
    Ok(U)
}
/// Teaches the runtime's class about forms, once a script asks for it.
fn form_data(ctx: &mut Context) {
    use nw_node::builtin::{lazy_property, register_module, register_native};
    register_native(ctx, "forms", |ctx| {
        let o = ctx.new_object();
        ctx.method(&o, "fill", 3, fill_form_data);
        Ok(o)
    });
    register_module(ctx, "newww/form-data", "const blob = require('internal/blob'); blob.formEntries = native('forms').fill; exports.FormData = blob.FormData;");
    let g = ctx.global();
    lazy_property(ctx, &g, "FormData", "newww/form-data", false);
}

pub fn setup(ctx: &mut Context, s: &Rc<Shared>) {
    let validity = class(ctx, "ValidityState", None, 0, illegal);
    s.classes.borrow_mut().insert("ValidityState", validity.1);
    let input = s.proto("HTMLInputElement");
    crate::popover::define_invoker(ctx, &input);
    let textarea = s.proto("HTMLTextAreaElement");
    let select = s.proto("HTMLSelectElement");
    let button = s.proto("HTMLButtonElement");
    crate::popover::define_invoker(ctx, &button);
    let option = s.proto("HTMLOptionElement");
    let output = s.proto("HTMLOutputElement");
    let fieldset = s.proto("HTMLFieldSetElement");
    let form = s.proto("HTMLFormElement");
    let label = s.proto("HTMLLabelElement");

    for p in [&input, &textarea, &select] {
        accessors(ctx, p, &[("value", get_value, set_value)]);
    }
    for p in [&input, &button] {
        accessors(ctx, p, &[("type", get_type, set_type)]);
    }
    for p in [&textarea, &select, &fieldset, &output] {
        getters(ctx, p, &[("type", get_type)]);
    }
    for p in [&input, &textarea, &select, &button, &output, &fieldset, &s.proto("HTMLObjectElement")] {
        getters(ctx, p, &[("form", get_form)]);
    }
    // These belong to the form of another element.
    getters(ctx, &label, &[("form", |ctx, this, _| form_of(ctx, this, labeled_control))]);
    getters(ctx, &option, &[("form", |ctx, this, _| form_of(ctx, this, owner_select))]);
    getters(ctx, &s.proto("HTMLLegendElement"), &[("form", |ctx, this, _| form_of(ctx, this, |doc, id| doc.parent(id).filter(|&p| doc.element(p).is_some_and(|e| e.is("fieldset")))))]);
    for p in [&input, &textarea, &select, &button, &output, &s.proto("HTMLProgressElement"), &s.proto("HTMLMeterElement")] {
        getters(ctx, p, &[("labels", get_labels)]);
    }
    validation(ctx, &[input.clone(), textarea.clone(), select.clone(), button.clone(), output.clone(), fieldset.clone()]);

    accessors(
        ctx,
        &input,
        &[
            ("checked", |ctx, this, _| get_state(ctx, this, ElementState::CHECKED), set_checked),
            ("indeterminate", |ctx, this, _| get_state(ctx, this, ElementState::INDETERMINATE), |ctx, this, args| {
                let h = this_element(ctx, this)?;
                h.s.doc_mut().set_state(h.id, ElementState::INDETERMINATE, args.at(0).truthy());
                Ok(U)
            }),
            ("valueAsNumber", value_as_number, set_value_as_number),
            ("valueAsDate", value_as_date, set_value_as_date),
        ],
    );
    getters(
        ctx,
        &input,
        &[
            ("list", |ctx, this, _| {
                let h = this_element(ctx, this)?;
                let list = h.s.attr(h.id, "list").and_then(|l| h.s.doc().element_by_id_near(h.id, &l));
                Ok(node_value(&h.s, list.filter(|&l| h.s.doc().element(l).is_some_and(|e| e.is("datalist")))))
            }),
        ],
    );
    accessors(
        ctx,
        &input,
        &[(
            "files",
            |ctx, this, _| {
                let h = this_element(ctx, this)?;
                if control_type(h.s.doc().element(h.id).unwrap()) != "file" {
                    return Ok(Value::Null);
                }
                Ok(crate::desktop::files(ctx, h)?.into())
            },
            |ctx, this, args| {
                let h = this_element(ctx, this)?;
                let Some(list) = args.at(0).as_object().filter(|_| control_type(h.s.doc().element(h.id).unwrap()) == "file") else { return Ok(U) };
                // A copy, as a `DataTransfer` changes its list.
                let list = ctx.iterate_to_vec(&list.into())?;
                let list = crate::desktop::file_list(ctx, list)?;
                crate::desktop::set_files(this.as_object().expect("an element"), Some(list));
                Ok(U)
            },
        )],
    );
    methods(
        ctx,
        &input,
        &[
            ("stepUp", 0, |ctx, this, args| step(ctx, this, args, 1.0)),
            ("stepDown", 0, |ctx, this, args| step(ctx, this, args, -1.0)),
            ("showPicker", 0, |_, _, _| Ok(U)),
        ],
    );
    for p in [&input, &textarea] {
        accessors(
            ctx,
            p,
            &[
                (
                    "selectionStart",
                    |ctx, this, _| Ok(selection(this_element(ctx, this)?).map_or(Value::Null, |s| s.0.into())),
                    |ctx, this, args| {
                        let h = this_element(ctx, this)?;
                        let start = u32_arg(ctx, args, 0)?;
                        let (_, end, dir) = selection(h).unwrap_or_default();
                        set_selection(ctx, h, start, end.max(start), dir)?;
                        Ok(U)
                    },
                ),
                (
                    "selectionEnd",
                    |ctx, this, _| Ok(selection(this_element(ctx, this)?).map_or(Value::Null, |s| s.1.into())),
                    |ctx, this, args| {
                        let h = this_element(ctx, this)?;
                        let end = u32_arg(ctx, args, 0)?;
                        let (start, _, dir) = selection(h).unwrap_or_default();
                        set_selection(ctx, h, start, end, dir)?;
                        Ok(U)
                    },
                ),
                (
                    "selectionDirection",
                    |ctx, this, _| {
                        Ok(selection(this_element(ctx, this)?).map_or(Value::Null, |s| {
                            js_str(match s.2 {
                                SelectionDirection::None => "none",
                                SelectionDirection::Forward => "forward",
                                SelectionDirection::Backward => "backward",
                            })
                        }))
                    },
                    |ctx, this, args| {
                        let h = this_element(ctx, this)?;
                        let d = string(ctx, args.at(0))?;
                        let (start, end, _) = selection(h).unwrap_or_default();
                        set_selection(ctx, h, start, end, direction(&d))?;
                        Ok(U)
                    },
                ),
            ],
        );
        methods(
            ctx,
            p,
            &[
                ("select", 0, |ctx, this, _| {
                    let h = this_element(ctx, this)?;
                    if selection(h).is_some() {
                        set_selection(ctx, h, 0, u32::MAX, SelectionDirection::None)?;
                    }
                    Ok(U)
                }),
                ("setSelectionRange", 2, |ctx, this, args| {
                    let h = this_element(ctx, this)?;
                    let (start, end) = (u32_arg(ctx, args, 0)?, u32_arg(ctx, args, 1)?);
                    let dir = if args.at(2).is_undefined() { String::new() } else { string(ctx, &args[2])? };
                    set_selection(ctx, h, start, end, direction(&dir))?;
                    Ok(U)
                }),
                ("setRangeText", 1, |ctx, this, args| {
                    let h = this_element(ctx, this)?;
                    let text = str_arg(ctx, args, 0)?;
                    let Some((mut start, mut end, _)) = selection(h) else {
                        return Err(exception(ctx, "InvalidStateError", "The input element's type does not support selection."));
                    };
                    let (old_start, old_end) = (start, end);
                    if args.len() > 1 {
                        (start, end) = (u32_arg(ctx, args, 1)?, u32_arg(ctx, args, 2)?);
                    }
                    let mode = if args.at(3).is_undefined() { "preserve".to_owned() } else { string(ctx, &args[3])? };
                    let mut value = h.s.value(h.id);
                    let len = utf16_len(&value) as u32;
                    let (start, end) = (start.min(len), end.min(len));
                    if start > end {
                        return Err(exception(ctx, "IndexSizeError", "The start is greater than the end."));
                    }
                    value.replace_range(byte_at(&value, start as usize)..byte_at(&value, end as usize), &text);
                    h.s.set_value(ctx, h.id, value)?;
                    let new_end = start + utf16_len(&text) as u32;
                    let shift = |p: u32, inside: u32| if p > end { p + new_end - end } else if p > start { inside } else { p };
                    let (a, b) = match mode.as_str() {
                        "select" => (start, new_end),
                        "start" => (start, start),
                        "end" => (new_end, new_end),
                        _ => (shift(old_start, start), shift(old_end, new_end)),
                    };
                    set_selection(ctx, h, a, b, SelectionDirection::None)?;
                    Ok(U)
                }),
            ],
        );
    }
    accessors(
        ctx,
        &textarea,
        &[(
            "defaultValue",
            |ctx, this, _| ctx.get_v(this, "textContent"),
            |ctx, this, args| {
                let v = string(ctx, args.at(0))?;
                let h = this_element(ctx, this)?;
                h.s.set_text_content(ctx, h.id, &v);
                Ok(U)
            },
        )],
    );
    getters(
        ctx,
        &textarea,
        &[("textLength", |ctx, this, _| {
            let h = this_element(ctx, this)?;
            Ok(utf16_len(&h.s.value(h.id)).into())
        })],
    );

    accessors(
        ctx,
        &select,
        &[
            ("selectedIndex", selected_index, |ctx, this, args| {
                let h = this_element(ctx, this)?;
                let i = num(ctx, args.at(0))?;
                h.s.select_index(h.id, (i >= 0.0).then_some(i as usize));
                Ok(U)
            }),
            (
                "length",
                |ctx, this, _| {
                    let h = this_element(ctx, this)?;
                    Ok(h.s.doc().options(h.id).len().into())
                },
                |ctx, this, args| {
                    let h = this_element(ctx, this)?;
                    let n = u32_arg(ctx, args, 0)? as usize;
                    let options = h.s.doc().options(h.id);
                    for &o in options.iter().skip(n) {
                        h.s.remove(ctx, o);
                    }
                    for _ in options.len()..n.min(100_000) {
                        let o = h.s.doc_mut().create_element("option");
                        h.s.insert(ctx, h.id, o, None)?;
                    }
                    Ok(U)
                },
            ),
        ],
    );
    getters(
        ctx,
        &select,
        &[
            ("options", options),
            ("selectedOptions", |ctx, this, _| Ok(collection::live(&this_element(ctx, this)?.s, this, Query::SelectedOptions).into())),
        ],
    );
    methods(
        ctx,
        &select,
        &[
            ("add", 1, select_add),
            ("remove", 0, select_remove),
            ("item", 1, |ctx, this, args| {
                let o = options(ctx, this, &[])?;
                ctx.invoke(&o, "item", args)
            }),
            ("namedItem", 1, |ctx, this, args| {
                let o = options(ctx, this, &[])?;
                ctx.invoke(&o, "namedItem", args)
            }),
            ("showPicker", 0, |_, _, _| Ok(U)),
        ],
    );
    collection::array_like(ctx, &select, false);

    accessors(
        ctx,
        &option,
        &[
            ("value", get_value, |ctx, this, args| {
                let v = string(ctx, args.at(0))?;
                let h = this_element(ctx, this)?;
                h.s.set_attr(ctx, h.id, "value", Some(&v));
                Ok(U)
            }),
            (
                "text",
                |ctx, this, _| {
                    let h = this_element(ctx, this)?;
                    let text = h.s.doc().text_content(h.id);
                    Ok(js_str(&text.split_ascii_whitespace().collect::<Vec<_>>().join(" ")))
                },
                |ctx, this, args| {
                    let v = string(ctx, args.at(0))?;
                    let h = this_element(ctx, this)?;
                    h.s.set_text_content(ctx, h.id, &v);
                    Ok(U)
                },
            ),
            (
                "label",
                |ctx, this, _| {
                    let h = this_element(ctx, this)?;
                    match h.s.attr(h.id, "label") {
                        Some(l) => Ok(js_str(&l)),
                        None => ctx.get_v(this, "text"),
                    }
                },
                |ctx, this, args| {
                    let v = string(ctx, args.at(0))?;
                    let h = this_element(ctx, this)?;
                    h.s.set_attr(ctx, h.id, "label", Some(&v));
                    Ok(U)
                },
            ),
            (
                "selected",
                |ctx, this, _| {
                    let h = this_element(ctx, this)?;
                    let doc = h.s.doc();
                    let checked = || doc.element(h.id).unwrap().state().contains(ElementState::CHECKED);
                    Ok(owner_select(&doc, h.id).map_or_else(checked, |s| doc.selected_options(s).contains(&h.id)).into())
                },
                |ctx, this, args| {
                    let h = this_element(ctx, this)?;
                    let on = args.at(0).truthy();
                    let select = owner_select(&h.s.doc(), h.id);
                    if let Some(select) = select {
                        if on && h.s.attr(select, "multiple").is_none() {
                            let i = h.s.doc().options(select).iter().position(|&o| o == h.id);
                            h.s.select_index(select, i);
                            return Ok(U);
                        }
                        h.s.doc_mut().mark_boxes_dirty(select);
                    }
                    h.s.doc_mut().set_checked(h.id, on);
                    h.s.version.set(h.s.version.get() + 1);
                    Ok(U)
                },
            ),
        ],
    );
    getters(
        ctx,
        &option,
        &[("index", |ctx, this, _| {
            let h = this_element(ctx, this)?;
            let doc = h.s.doc();
            let i = owner_select(&doc, h.id).and_then(|s| doc.options(s).iter().position(|&o| o == h.id));
            Ok(i.unwrap_or(0).into())
        })],
    );
    let ctor = ctx.new_ctor("Option", 0, option_ctor);
    ctx.def(&ctor, nw_js::K::prototype, &option, 0);
    ctx.def(&ctx.global(), "Option", ctor, nw_js::HIDDEN);

    for p in ["HTMLButtonElement", "HTMLInputElement"].map(|c| s.proto(c)) {
        let set: nw_js::function::NativeFn = |ctx, this, args| crate::element::set_from(ctx, this, args, "formaction");
        accessors(ctx, &p, &[("formAction", |ctx, this, _| target_url(ctx, this, "formaction"), set)]);
    }
    for p in [&form, &fieldset] {
        getters(ctx, p, &[("elements", |ctx, this, _| Ok(own_list(this_element(ctx, this)?, this, Query::Controls)))]);
    }
    accessors(
        ctx,
        &form,
        &[
            ("action", |ctx, this, _| target_url(ctx, this, "action"), |ctx, this, args| crate::element::set_from(ctx, this, args, "action")),
            ("method", |ctx, this, _| keyword(ctx, this, "method", &["get", "post", "dialog"]), |ctx, this, args| {
                let v = string(ctx, args.at(0))?;
                let h = this_element(ctx, this)?;
                h.s.set_attr(ctx, h.id, "method", Some(&v));
                Ok(U)
            }),
        ],
    );
    getters(
        ctx,
        &form,
        &[("length", |ctx, this, _| {
            let h = this_element(ctx, this)?;
            Ok(controls(&h.s.doc(), h.id).len().into())
        })],
    );
    methods(
        ctx,
        &form,
        &[
            ("submit", 0, |ctx, this, _| {
                let h = this_element(ctx, this)?;
                submit(ctx, &h.s, h.id, None);
                Ok(U)
            }),
            ("requestSubmit", 0, |ctx, this, args| {
                let h = this_element(ctx, this)?;
                let by = opt_node_arg(ctx, args, 0)?;
                let submits = |b: NodeId| h.s.doc().element(b).is_some_and(|e| matches!(control_type(e), "submit" | "image"));
                if by.is_some_and(|b| !submits(b)) {
                    return Err(ctx.type_error("The specified element is not a submit button."));
                }
                if by.is_some_and(|b| h.s.doc().form_owner(b) != Some(h.id)) {
                    return Err(exception(ctx, "NotFoundError", "The specified element is not owned by this form element."));
                }
                request_submit(ctx, &h.s, h.id, by);
                Ok(U)
            }),
            ("reset", 0, |ctx, this, _| {
                let h = this_element(ctx, this)?;
                reset(ctx, &h.s, h.id);
                Ok(U)
            }),
            ("checkValidity", 0, |ctx, this, _| {
                let h = this_element(ctx, this)?;
                Ok(invalid_controls(ctx, &h.s, h.id).is_empty().into())
            }),
            ("reportValidity", 0, |ctx, this, _| {
                let h = this_element(ctx, this)?;
                let invalid = invalid_controls(ctx, &h.s, h.id);
                report(ctx, &h.s, &invalid);
                Ok(invalid.is_empty().into())
            }),
        ],
    );
    collection::array_like(ctx, &form, false);
    getters(
        ctx,
        &label,
        &[("control", |ctx, this, _| {
            let h = this_element(ctx, this)?;
            let c = labeled_control(&h.s.doc(), h.id);
            Ok(node_value(&h.s, c))
        })],
    );
    accessors(
        ctx,
        &output,
        &[
            (
                "value",
                |ctx, this, _| ctx.get_v(this, "textContent"),
                |ctx, this, args| {
                    let v = string(ctx, args.at(0))?;
                    let h = this_element(ctx, this)?;
                    let text = h.s.doc().text_content(h.id);
                    h.extra().default_value.get_or_insert(text);
                    h.s.set_text_content(ctx, h.id, &v);
                    Ok(U)
                },
            ),
            (
                "defaultValue",
                |ctx, this, _| {
                    let h = this_element(ctx, this)?;
                    let own = h.extra().default_value.clone();
                    Ok(js_str(&own.unwrap_or_else(|| h.s.doc().text_content(h.id))))
                },
                |ctx, this, args| {
                    let v = string(ctx, args.at(0))?;
                    let h = this_element(ctx, this)?;
                    if h.extra().default_value.is_some() {
                        h.extra().default_value = Some(v);
                    } else {
                        h.s.set_text_content(ctx, h.id, &v);
                    }
                    Ok(U)
                },
            ),
            ("htmlFor", |ctx, this, _| crate::element::token_list(ctx, this, "for"), |ctx, this, args| crate::element::set_from(ctx, this, args, "for")),
        ],
    );
    getters(
        ctx,
        &s.proto("HTMLDataListElement"),
        &[("options", |ctx, this, _| Ok(collection::live(&this_element(ctx, this)?.s, this, Query::Options).into()))],
    );
    let progress = s.proto("HTMLProgressElement");
    crate::reflect::define(ctx, &progress, "f:max~1");
    accessors(
        ctx,
        &progress,
        &[("value", |ctx, this, _| Ok(progress_value(this_element(ctx, this)?).0.unwrap_or(0.0).into()), |ctx, this, args| {
            let n = num(ctx, args.at(0))?;
            let h = this_element(ctx, this)?;
            h.s.set_attr(ctx, h.id, "value", Some(&nw_js::convert::number_to_string(n)));
            Ok(U)
        })],
    );
    getters(
        ctx,
        &progress,
        &[("position", |ctx, this, _| {
            let (v, max) = progress_value(this_element(ctx, this)?);
            Ok(v.map_or(-1.0, |v| v / max).into())
        })],
    );
    form_data(ctx);
}
