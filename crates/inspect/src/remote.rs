//! Values as clients see them: `RemoteObject` and its previews and properties.

use crate::agent::{Agent, Kept, js};
use crate::domains::Domains;
use nw_js::debug::{Variable, function_place};
use nw_js::promise::PromiseState;
use nw_js::{Context, I, Kind, Object, PropKey, Slot, Value};
use nw_js::{Prop, convert};
use serde_json::{Map, Value as Json, json};

/// Code and message of a failed request
pub(crate) struct Fail(pub i32, pub String);
pub(crate) fn fail(message: impl Into<String>) -> Fail {
    Fail(-32000, message.into())
}

/// What an object id stands for
#[derive(Clone)]
pub(crate) enum Held {
    Value(Value),
    /// The variables of a scope, which look like an object
    Scope(Vec<Variable>),
}

/// How a request wants its result
#[derive(Clone, Default)]
pub(crate) struct Style {
    pub by_value: bool,
    pub preview: bool,
    pub group: String,
}
impl Style {
    pub fn of(p: &Json) -> Style {
        Style {
            by_value: p["returnByValue"] == true,
            preview: p["generatePreview"] == true,
            group: p["objectGroup"].as_str().unwrap_or("").into(),
        }
    }
    pub fn group(name: &str) -> Style {
        Style { group: name.into(), ..Style::default() }
    }
}

const MAX_PREVIEW: usize = 5;
const MAX_ARRAY_PREVIEW: usize = 100;
const MAX_TEXT_PREVIEW: usize = 100;
const MAX_DEPTH: u32 = 200;

fn subtype(o: &Object) -> Option<&'static str> {
    Some(match o.kind() {
        Kind::Array(_) => "array",
        Kind::RegExp(_) => "regexp",
        Kind::Date(_) => "date",
        Kind::Error => "error",
        Kind::Promise(_) => "promise",
        Kind::Proxy(_) => "proxy",
        Kind::Generator(_) => "generator",
        Kind::TypedArray(_) => "typedarray",
        Kind::ArrayBuffer(_) => "arraybuffer",
        Kind::DataView(_) => "dataview",
        Kind::Host(h) => match h.class_name() {
            "Map" => "map",
            "Set" => "set",
            "WeakMap" => "weakmap",
            "WeakSet" => "weakset",
            // Lists of the DOM
            "Collection" => "array",
            n if n.ends_with(" Iterator") => "iterator",
            _ => return None,
        },
        _ => return None,
    })
}

/// Own data property, without running any code.
fn peek(ctx: &mut Context, o: &Object, key: &str) -> Option<Value> {
    if matches!(o.kind(), Kind::Proxy(_)) {
        return None;
    }
    match ctx.get_own(o, &PropKey::from(key)).ok()??.slot {
        Slot::Value(v) => Some(v),
        Slot::Cell(c) => Some(c.get()).filter(|v| !v.is_uninit()),
        Slot::Accessor(_) => None,
    }
}
pub(crate) fn function_name(ctx: &mut Context, f: &Object) -> String {
    peek(ctx, f, "name").and_then(|v| v.as_str().map(ToString::to_string)).unwrap_or_default()
}
fn class_of(ctx: &mut Context, o: &Object) -> String {
    let mut at = Some(o.clone());
    while let Some(p) = at {
        if let Some(Value::Object(c)) = peek(ctx, &p, "constructor")
            && c.is_callable()
        {
            let name = function_name(ctx, &c);
            if !name.is_empty() {
                return name;
            }
        }
        at = p.raw_proto();
    }
    o.class_name().into()
}
/// Calls a built-in method of `proto` as it was before any script changed it, if it still exists.
fn builtin(ctx: &mut Context, proto: I, name: &str, this: &Value) -> Option<Value> {
    let f = peek(ctx, &ctx.intr(proto), name)?;
    ctx.call(&f, this, &[]).ok()
}
fn collection_entries(ctx: &mut Context, o: &Object) -> Vec<(Option<Value>, Value)> {
    let (proto, is_map) = match subtype(o) {
        Some("map") => (I::MapP, true),
        Some("set") => (I::SetP, false),
        _ => return Vec::new(),
    };
    let Some(iter) = builtin(ctx, proto, if is_map { "entries" } else { "values" }, &o.into()) else { return Vec::new() };
    let mut out = Vec::new();
    let _ = ctx.for_each_of(&iter, |_, v| {
        out.push(match v.as_object().and_then(|p| p.with_dense(<[Value]>::to_vec)) {
            Some(pair) if is_map && pair.len() == 2 => (Some(pair[0].clone()), pair[1].clone()),
            _ => (None, v),
        });
        Ok(())
    });
    out
}
fn length(ctx: &mut Context, o: &Object) -> usize {
    match o.kind() {
        Kind::TypedArray(t) => t.len().unwrap_or(0),
        Kind::Host(h) if h.class_name() == "Collection" => ctx.get(o, "length").ok().and_then(|n| n.as_f64()).unwrap_or(0.0) as usize,
        Kind::Host(_) => collection_entries(ctx, o).len(),
        _ => o.array_len().unwrap_or(0) as usize,
    }
}

fn describe(ctx: &mut Context, o: &Object) -> String {
    if let Some(n) = node(ctx, o) {
        return n;
    }
    let this = Value::from(o);
    let text = |v: Option<Value>| v.and_then(|v| v.as_str().map(ToString::to_string));
    if o.is_callable() && !matches!(o.kind(), Kind::Proxy(_)) {
        return text(builtin(ctx, I::FunctionP, "toString", &this)).unwrap_or_else(|| "function".into());
    }
    match (o.kind(), subtype(o)) {
        (Kind::RegExp(r), _) => format!("/{}/{}", r.source.borrow(), r.flags.borrow()),
        (_, Some("error")) => ctx.describe_error(&this),
        (_, Some("date")) => text(builtin(ctx, I::DateP, "toString", &this)).unwrap_or_else(|| "Date".into()),
        (_, Some("array" | "typedarray" | "map" | "set")) => format!("{}({})", class_of(ctx, o), length(ctx, o)),
        (Kind::ArrayBuffer(b), _) => format!("{}({})", class_of(ctx, o), b.len()),
        (Kind::Proxy(p), _) => {
            let target = p.pair.borrow().as_ref().map(|p| p.0.clone());
            format!("Proxy({})", target.map_or_else(|| "revoked".into(), |t| class_of(ctx, &t)))
        }
        _ => class_of(ctx, o),
    }
}

/// `type` and whatever describes a primitive. None for symbols and objects, which need an id.
fn primitive(v: &Value) -> Option<Json> {
    let special = |s: String| json!({ "type": "number", "unserializableValue": s, "description": s });
    Some(match v {
        Value::Undefined | Value::Uninit => json!({ "type": "undefined" }),
        Value::Null => json!({ "type": "object", "subtype": "null", "value": null }),
        Value::String(s) => json!({ "type": "string", "value": s.to_string() }),
        Value::BigInt(b) => json!({ "type": "bigint", "unserializableValue": format!("{b}n"), "description": format!("{b}n") }),
        v => match v.as_f64() {
            Some(n) if n == 0.0 && n.is_sign_negative() => special("-0".into()),
            Some(n) if !n.is_finite() => special(convert::number_to_string(n)),
            Some(n) => json!({ "type": "number", "value": number(n), "description": convert::number_to_string(n) }),
            None if v.type_of() == "boolean" => json!({ "type": "boolean", "value": v.truthy() }),
            None => return None,
        },
    })
}
/// Whole numbers without a fraction, as some clients compare the text.
fn number(n: f64) -> Json {
    if n.fract() == 0.0 && n.abs() < 9e15 { json!(n as i64) } else { json!(n) }
}
/// If this is a node of the DOM, how to call it.
fn node(ctx: &Context, o: &Object) -> Option<String> {
    Domains::of(ctx)?.describe_node(o)
}
fn type_of(ctx: &Context, v: &Value) -> (&'static str, Option<&'static str>) {
    match v {
        Value::Null => ("object", Some("null")),
        Value::Object(o) if !o.is_callable() => ("object", subtype(o).or_else(|| node(ctx, o).map(|_| "node"))),
        v => (v.type_of(), None),
    }
}
fn shorten(s: &str) -> String {
    match s.char_indices().nth(MAX_TEXT_PREVIEW) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.into(),
    }
}
/// A value within a preview
fn brief(ctx: &mut Context, v: &Value) -> String {
    match v {
        Value::Object(o) if o.is_callable() => String::new(),
        Value::Object(o) => shorten(&describe(ctx, o)),
        Value::String(s) => shorten(&s.to_string()),
        Value::BigInt(b) => format!("{b}n"),
        Value::Symbol(a) => symbol(a),
        v => ctx.to_string(v).map(|s| s.to_string()).unwrap_or_default(),
    }
}
fn symbol(a: &nw_js::Atom) -> String {
    format!("Symbol({})", a.description().map(|d| d.to_string()).unwrap_or_default())
}
fn key_text(k: &PropKey) -> String {
    match k.as_atom() {
        Some(a) if a.is_symbol() => symbol(a),
        _ => k.to_js_str().to_string(),
    }
}

/// A copy of a value as JSON
fn to_json(ctx: &mut Context, v: &Value, depth: u32) -> Result<Json, Fail> {
    let failed = |ctx: &Context, e: Value| fail(ctx.describe_error(&e));
    let Value::Object(o) = v else {
        return Ok(primitive(v).map_or(Json::Null, |p| p.get("value").or(p.get("unserializableValue")).cloned().unwrap_or_default()));
    };
    if depth == 0 {
        return Err(fail("Object reference chain is too long"));
    }
    if o.is_array() {
        let mut out = Vec::new();
        for i in 0..o.array_len().unwrap_or(0) {
            let x = ctx.get(o, i).map_err(|e| failed(ctx, e))?;
            out.push(to_json(ctx, &x, depth - 1)?);
        }
        return Ok(out.into());
    }
    let mut out = Map::new();
    if !o.is_callable() {
        for k in ctx.enumerable_keys(o).map_err(|e| failed(ctx, e))? {
            let x = ctx.get(o, &k).map_err(|e| failed(ctx, e))?;
            if !x.is_undefined() {
                out.insert(key_text(&k), to_json(ctx, &x, depth - 1)?);
            }
        }
    }
    Ok(out.into())
}

impl Agent {
    // ------------------------------------------------------------ ids

    pub fn hold(&self, ctx: &Context, value: Held, group: &str) -> String {
        let (id, context) = (self.target.fresh_id(), self.context(ctx));
        self.held.borrow_mut().insert(id, Kept { value, group: group.into(), context });
        format!("{context}.{id}")
    }
    /// The number of an `objectId`, which no other object of the target ever has.
    pub fn parse_id(&self, id: &str) -> Option<u64> {
        id.split_once('.')?.1.parse().ok()
    }
    pub fn group_of(&self, id: &str) -> String {
        self.parse_id(id).and_then(|i| Some(self.held.borrow().get(&i)?.group.clone())).unwrap_or_default()
    }
    pub fn release_group(&self, group: &str) {
        let old: Vec<_> = self.held.borrow_mut().extract_if(|_, k| k.group == group).collect();
        // Dropped only now, as that may free objects.
        drop(old);
    }
    fn held(&self, id: Option<&str>) -> Result<Held, Fail> {
        let id = id.ok_or_else(|| fail("objectId expected"))?;
        let held = self.parse_id(id).and_then(|i| Some(self.held.borrow().get(&i)?.value.clone()));
        held.ok_or_else(|| fail("Could not find object with given id"))
    }
    pub fn value(&self, ctx: &mut Context, id: Option<&str>) -> Result<Value, Fail> {
        match self.held(id)? {
            Held::Value(v) => Ok(v),
            Held::Scope(vars) => {
                let o = ctx.new_object_with_proto(None);
                for v in &vars {
                    ctx.def(&o, &*v.name, v.get().unwrap_or_default(), nw_js::ALL);
                }
                Ok(o.into())
            }
        }
    }
    /// A `CallArgument`
    pub fn argument(&self, ctx: &mut Context, a: &Json) -> Result<Value, Fail> {
        if a["objectId"].is_string() {
            return self.value(ctx, a["objectId"].as_str());
        }
        let source = match (a["unserializableValue"].as_str(), a.get("value")) {
            // NaN, -0, 12n and so on
            (Some(s), _) => s.to_string(),
            (_, Some(v)) => {
                let json = peek(ctx, &ctx.global(), "JSON").unwrap_or_default();
                return ctx.invoke(&json, "parse", &[js(&v.to_string())]).map_err(|e| fail(ctx.describe_error(&e)));
            }
            _ => return Ok(Value::Undefined),
        };
        if !source.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return Err(fail("Invalid value"));
        }
        ctx.eval(source.as_bytes(), crate::agent::CLIENT).map_err(|e| fail(ctx.describe_error(&e)))
    }

    // ------------------------------------------------------------ values

    /// A `RemoteObject`
    pub fn remote(&self, ctx: &mut Context, v: &Value, style: &Style) -> Result<Json, Fail> {
        if let Some(p) = primitive(v) {
            return Ok(p);
        }
        let (kind, subtype) = type_of(ctx, v);
        let mut r = Map::new();
        r.insert("type".into(), kind.into());
        if let Some(s) = subtype {
            r.insert("subtype".into(), s.into());
        }
        if style.by_value {
            r.insert("value".into(), to_json(ctx, v, MAX_DEPTH)?);
            return Ok(r.into());
        }
        let description = match v {
            Value::Object(o) => {
                r.insert("className".into(), class_of(ctx, o).into());
                describe(ctx, o)
            }
            _ => brief(ctx, v),
        };
        r.insert("description".into(), description.into());
        r.insert("objectId".into(), self.hold(ctx, Held::Value(v.clone()), &style.group).into());
        if let Value::Object(o) = v
            && style.preview
            && !o.is_callable()
        {
            r.insert("preview".into(), preview(ctx, o));
        }
        Ok(r.into())
    }

    /// `Runtime.getProperties`
    // Keys compare by identity or by text that never changes.
    #[allow(clippy::mutable_key_type)]
    pub fn properties(&self, ctx: &mut Context, p: &Json) -> Result<Json, Fail> {
        let id = p["objectId"].as_str();
        let style = Style { preview: p["generatePreview"] == true, ..Style::group(&self.group_of(id.unwrap_or(""))) };
        let object = match self.held(id)? {
            Held::Value(Value::Object(o)) => o,
            Held::Value(_) => return Ok(json!({ "result": [] })),
            Held::Scope(vars) => {
                let mut out = Vec::new();
                for v in &vars {
                    // Variables whose declaration has not run have no value.
                    if let Some(x) = v.get() {
                        out.push(json!({ "name": &*v.name, "value": self.remote(ctx, &x, &style)?, "writable": true,
                            "configurable": true, "enumerable": true, "isOwn": true }));
                    }
                }
                return Ok(json!({ "result": out }));
            }
        };
        let accessors_only = p["accessorPropertiesOnly"] == true;
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut at = Some(object.clone());
        while let Some(o) = at.filter(|o| !matches!(o.kind(), Kind::Proxy(_))) {
            let is_own = o == object;
            for k in ctx.own_keys(&o).unwrap_or_default() {
                if !seen.insert(k.clone()) {
                    continue;
                }
                let Ok(Some(prop)) = ctx.get_own(&o, &k) else { continue };
                if accessors_only && !matches!(prop.slot, Slot::Accessor(_)) {
                    continue;
                }
                out.push(self.property(ctx, &k, &prop, is_own, &style)?);
            }
            at = if p["ownProperties"] == true { None } else { o.raw_proto() };
        }
        let mut internal = Vec::new();
        if !accessors_only {
            for (name, v) in internals(ctx, &object) {
                let mut value = self.remote(ctx, &v, &style)?;
                if name == "[[Entries]]" {
                    value["subtype"] = "internal#entry".into();
                }
                internal.push(json!({ "name": name, "value": value }));
            }
            if let Some((source, pos)) = function_place(&object)
                && let Some(place) = self.location(&source, pos)
            {
                internal.push(json!({ "name": "[[FunctionLocation]]", "value": {
                    "type": "object", "subtype": "internal#location", "value": place, "description": "Object",
                } }));
            }
        }
        Ok(json!({ "result": out, "internalProperties": internal }))
    }
    fn property(&self, ctx: &mut Context, k: &PropKey, prop: &Prop, is_own: bool, style: &Style) -> Result<Json, Fail> {
        let mut d = json!({ "name": key_text(k), "configurable": prop.configurable(), "enumerable": prop.enumerable(), "isOwn": is_own });
        match &prop.slot {
            Slot::Accessor(a) => {
                d["get"] = self.remote(ctx, &a.get.as_ref().into(), style)?;
                d["set"] = self.remote(ctx, &a.set.as_ref().into(), style)?;
            }
            Slot::Value(v) => d["value"] = self.remote(ctx, v, style)?,
            Slot::Cell(c) => d["value"] = self.remote(ctx, &c.get(), style)?,
        }
        if !matches!(prop.slot, Slot::Accessor(_)) {
            d["writable"] = prop.writable().into();
        }
        if let Some(a) = k.as_atom().filter(|a| a.is_symbol()) {
            d["symbol"] = self.remote(ctx, &Value::Symbol(a.clone()), style)?;
        }
        Ok(d)
    }
}

/// What an object holds besides properties
fn internals(ctx: &mut Context, o: &Object) -> Vec<(&'static str, Value)> {
    let mut out = Vec::new();
    if let Some(p) = o.raw_proto() {
        out.push(("[[Prototype]]", p.into()));
    }
    match o.kind() {
        Kind::Proxy(p) => {
            if let Some((target, handler)) = p.pair.borrow().clone() {
                out.push(("[[Handler]]", handler.into()));
                out.push(("[[Target]]", target.into()));
            }
        }
        Kind::Promise(_) => {
            if let Some((state, v)) = ctx.promise_state(o) {
                let state = match state {
                    PromiseState::Pending => "pending",
                    PromiseState::Fulfilled => "fulfilled",
                    PromiseState::Rejected => "rejected",
                };
                out.push(("[[PromiseState]]", js(state)));
                out.push(("[[PromiseResult]]", v));
            }
        }
        Kind::String(s) => out.push(("[[PrimitiveValue]]", s.clone().into())),
        Kind::Number(n) => out.push(("[[PrimitiveValue]]", Value::num(*n))),
        Kind::Boolean(b) => out.push(("[[PrimitiveValue]]", (*b).into())),
        _ => {
            let entries = collection_entries(ctx, o);
            if matches!(subtype(o), Some("map" | "set")) {
                let list = entries.into_iter().map(|(k, v)| {
                    let e = ctx.new_object_with_proto(None);
                    if let Some(k) = k {
                        ctx.def(&e, "key", k, nw_js::ALL);
                    }
                    ctx.def(&e, "value", v, nw_js::ALL);
                    e.into()
                });
                let list = list.collect();
                out.push(("[[Entries]]", ctx.new_array(list).into()));
            }
        }
    }
    out
}

/// An `ObjectPreview`
fn preview(ctx: &mut Context, o: &Object) -> Json {
    let is_list = matches!(subtype(o), Some("array" | "typedarray"));
    let max = if is_list { MAX_ARRAY_PREVIEW } else { MAX_PREVIEW };
    let mut overflow = false;
    let mut properties = Vec::new();
    let keys = if matches!(o.kind(), Kind::Proxy(_)) { Vec::new() } else { ctx.own_keys(o).unwrap_or_default() };
    for k in keys {
        let Ok(Some(prop)) = ctx.get_own(o, &k) else { continue };
        if !prop.enumerable() {
            continue;
        }
        if properties.len() == max {
            overflow = true;
            break;
        }
        properties.push(match prop.slot {
            Slot::Accessor(_) => json!({ "name": key_text(&k), "type": "accessor" }),
            Slot::Value(v) => preview_value(ctx, &key_text(&k), &v),
            Slot::Cell(c) => preview_value(ctx, &key_text(&k), &c.get()),
        });
    }
    let mut r = json!({ "type": "object", "description": describe(ctx, o), "properties": properties });
    if let Some(s) = subtype(o) {
        r["subtype"] = s.into();
    }
    if matches!(subtype(o), Some("map" | "set")) {
        let entries = collection_entries(ctx, o);
        overflow |= entries.len() > MAX_PREVIEW;
        let mut list = Vec::new();
        for (k, v) in entries.into_iter().take(MAX_PREVIEW) {
            let mut e = json!({ "value": preview_entry(ctx, &v) });
            if let Some(k) = k {
                e["key"] = preview_entry(ctx, &k);
            }
            list.push(e);
        }
        r["entries"] = list.into();
    }
    r["overflow"] = overflow.into();
    r
}
fn preview_value(ctx: &mut Context, name: &str, v: &Value) -> Json {
    let (kind, subtype) = type_of(ctx, v);
    let mut r = json!({ "name": name, "type": kind, "value": brief(ctx, v) });
    if let Some(s) = subtype {
        r["subtype"] = s.into();
    }
    r
}
fn preview_entry(ctx: &mut Context, v: &Value) -> Json {
    let (kind, subtype) = type_of(ctx, v);
    let mut r = json!({ "type": kind, "description": brief(ctx, v), "overflow": false, "properties": [] });
    if let Some(s) = subtype {
        r["subtype"] = s.into();
    }
    r
}
