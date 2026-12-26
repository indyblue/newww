//! Plain values passed between the main process and the UI thread.

use nw_js::{ALL, Args, Context, Host, JsResult, JsStr, Object, Value};
use nw_node::clone::{self, Message};
use std::cell::RefCell;

pub enum Data {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Bytes(Vec<u8>),
    List(Vec<Data>),
    Map(Vec<(String, Data)>),
    /// A structured clone nobody looks into on the way.
    Message(Message),
}

/// JS wrapper of a [`Message`].
struct Packed(RefCell<Option<Message>>);
impl Host for Packed {}

impl Data {
    pub fn from_js(ctx: &mut Context, v: &Value) -> JsResult<Data> {
        if let Some(b) = nw_node::util::with_bytes(v, <[u8]>::to_vec) {
            return Ok(Data::Bytes(b));
        }
        Ok(match v {
            Value::Undefined | Value::Null => Data::Null,
            Value::Bool(b) => Data::Bool(b.get()),
            Value::String(s) => Data::Str(s.to_string()),
            Value::Object(o) if o.host::<Packed>().is_some() => {
                match o.host::<Packed>().and_then(|p| p.0.take()) {
                    Some(m) => Data::Message(m),
                    None => return Err(ctx.type_error("message was already sent")),
                }
            }
            Value::Object(o) if o.is_array() => {
                let items = ctx.list_from_array_like(v)?;
                Data::List(items.iter().map(|v| Data::from_js(ctx, v)).collect::<JsResult<_>>()?)
            }
            Value::Object(o) if !o.is_callable() => {
                let mut out = Vec::new();
                for k in ctx.enumerable_keys(o)? {
                    let v = ctx.get(o, &k)?;
                    // Class instances and functions among the options do not concern the window.
                    if !v.as_object().is_some_and(|o| o.is_callable()) {
                        out.push((k.to_js_str().to_string(), Data::from_js(ctx, &v)?));
                    }
                }
                Data::Map(out)
            }
            Value::Object(_) => Data::Null,
            v => Data::Num(ctx.to_number(v)?),
        })
    }
    pub fn into_js(self, ctx: &mut Context) -> JsResult<Value> {
        Ok(match self {
            Data::Null => Value::Null,
            Data::Bool(b) => b.into(),
            Data::Num(n) => Value::num(n),
            Data::Str(s) => JsStr::from(s.as_str()).into(),
            Data::Bytes(b) => ctx.new_typed_array(nw_js::typed::ElemType::U8, b).into(),
            Data::List(l) => {
                let items = l.into_iter().map(|d| d.into_js(ctx)).collect::<JsResult<Vec<_>>>()?;
                ctx.new_array(items).into()
            }
            Data::Map(m) => {
                let o = ctx.new_object();
                for (k, v) in m {
                    let v = v.into_js(ctx)?;
                    ctx.def(&o, k.as_str(), v, ALL);
                }
                o.into()
            }
            Data::Message(m) => wrap(ctx, m).into(),
        })
    }

    pub fn get(&self, key: &str) -> &Data {
        match self {
            Data::Map(m) => m.iter().find(|(k, _)| k == key).map_or(&Data::Null, |(_, v)| v),
            _ => &Data::Null,
        }
    }
    pub fn at(&self, i: usize) -> &Data {
        match self {
            Data::List(l) => l.get(i).unwrap_or(&Data::Null),
            _ => &Data::Null,
        }
    }
    pub fn list(&self) -> &[Data] {
        if let Data::List(l) = self { l } else { &[] }
    }
    pub fn str(&self) -> Option<&str> {
        if let Data::Str(s) = self { Some(s) } else { None }
    }
    pub fn bytes(&self) -> Option<&[u8]> {
        if let Data::Bytes(b) = self { Some(b) } else { None }
    }
    pub fn num(&self) -> Option<f64> {
        if let Data::Num(n) = self { Some(*n) } else { None }
    }
    pub fn bool(&self) -> Option<bool> {
        if let Data::Bool(b) = self { Some(*b) } else { None }
    }
    /// Takes element `i` of a list, leaving null.
    pub fn take(&mut self, i: usize) -> Data {
        match self {
            Data::List(l) if i < l.len() => std::mem::replace(&mut l[i], Data::Null),
            _ => Data::Null,
        }
    }
}
impl From<&str> for Data {
    fn from(s: &str) -> Data {
        Data::Str(s.into())
    }
}
impl From<String> for Data {
    fn from(s: String) -> Data {
        Data::Str(s)
    }
}
impl From<bool> for Data {
    fn from(b: bool) -> Data {
        Data::Bool(b)
    }
}
impl From<f64> for Data {
    fn from(n: f64) -> Data {
        Data::Num(n)
    }
}
/// `map([("x", 1.0.into())])`
pub fn map<const N: usize>(items: [(&str, Data); N]) -> Data {
    Data::Map(items.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

fn wrap(ctx: &mut Context, m: Message) -> Object {
    let proto = ctx.intr(nw_js::I::ObjectP);
    ctx.new_host(Packed(RefCell::new(Some(m))), proto)
}
/// Defines `pack(value, transfer)` and `unpack(packed, ports)` on a binding object. Ports that came
/// along are added to `ports`, an array.
pub fn install_packing(ctx: &mut Context, o: &Object) {
    ctx.methods(
        o,
        &[
            ("pack", 2, |ctx, _, args| {
                let v = args.first().cloned().unwrap_or_default();
                let transfer = nw_node::ports::transfer_arg(ctx, args.at(1))?;
                let m = clone::serialize(ctx, &v, &transfer)?;
                Ok(wrap(ctx, m).into())
            }),
            ("unpack", 2, |ctx, _, args| {
                let m = args.first().and_then(|v| v.as_object()).and_then(|o| o.host::<Packed>()?.0.take());
                match m {
                    Some(m) => {
                        let (v, ports) = m.deserialize(ctx)?;
                        if !args.at(1).is_undefined() {
                            ctx.invoke(args.at(1), "push", &ports)?;
                        }
                        Ok(v)
                    }
                    None => Err(ctx.type_error("message was already read")),
                }
            }),
        ],
    );
}
