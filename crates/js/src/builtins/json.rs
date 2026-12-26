//! JSON.

use crate::shape::Shape;
use crate::*;
use rustc_hash::FxHashSet;
use std::rc::Rc;
use thin_vec::ThinVec;

pub(crate) fn init(ctx: &mut Context) {
    let json = ctx.new_object();
    ctx.def(&ctx.global(), "JSON", &json, HIDDEN);
    ctx.methods(
        &json,
        &[
            ("isRawJSON", 1, |_, _, a| Ok(a.at(0).as_object().is_some_and(is_raw).into())),
            ("parse", 2, parse),
            ("rawJSON", 1, raw_json),
            ("stringify", 3, stringify),
        ],
    );
    ctx.def(&json, Sym::ToStringTag, "JSON", CONFIG);
}

// ---------------------------------------------------------------- parsing

/// A code unit of the text: `u8` for Latin-1 or `u16`.
trait Unit: Copy + Eq + Into<u32> {
    fn string(s: &[Self]) -> JsStr;
}
impl Unit for u8 {
    fn string(s: &[u8]) -> JsStr {
        JsStr::from_latin1(s)
    }
}
impl Unit for u16 {
    fn string(s: &[u16]) -> JsStr {
        JsStr::from_utf16(s)
    }
}
fn make_string<T: Unit>(s: &[T]) -> JsStr {
    match s {
        [] => JsStr::empty(),
        [c] => JsStr::from_unit((*c).into() as u16),
        _ => T::string(s),
    }
}

/// Builds the parse records a reviver needs, or nothing.
trait Recorder {
    type Node;
    const ON: bool;
    fn leaf(v: &Value, start: usize, end: usize) -> Self::Node;
    fn array(v: &Value, items: Vec<Self::Node>) -> Self::Node;
    fn object(v: &Value, items: Vec<(PropKey, Self::Node)>) -> Self::Node;
}
struct NoRecord;
impl Recorder for NoRecord {
    type Node = ();
    const ON: bool = false;
    fn leaf(_: &Value, _: usize, _: usize) {}
    fn array(_: &Value, _: Vec<()>) {}
    fn object(_: &Value, _: Vec<(PropKey, ())>) {}
}

/// JSON Parse Record: the value as parsed and where it came from.
struct Record {
    value: Value,
    parts: Parts,
}
enum Parts {
    Leaf(usize, usize),
    Array(Vec<Record>),
    Object(Vec<(PropKey, Record)>),
}
impl Recorder for Record {
    type Node = Record;
    const ON: bool = true;
    fn leaf(v: &Value, start: usize, end: usize) -> Record {
        Record { value: v.clone(), parts: Parts::Leaf(start, end) }
    }
    fn array(v: &Value, items: Vec<Record>) -> Record {
        Record { value: v.clone(), parts: Parts::Array(items) }
    }
    fn object(v: &Value, items: Vec<(PropKey, Record)>) -> Record {
        Record { value: v.clone(), parts: Parts::Object(items) }
    }
}

struct Parser<'a, T> {
    ctx: &'a mut Context,
    s: &'a [T],
    i: usize,
    object_proto: Object,
    /// Recently seen keys by hash, to skip interning.
    keys: Vec<Option<PropKey>>,
    /// Property count of the last object, a good guess for the next one.
    last_size: usize,
}

const KEY_CACHE: usize = 256;

fn parse_text<R: Recorder>(ctx: &mut Context, s: &JsStr) -> JsResult<(Value, R::Node)> {
    fn go<T: Unit, R: Recorder>(ctx: &mut Context, s: &[T]) -> JsResult<(Value, R::Node)> {
        let object_proto = ctx.intr(I::ObjectP);
        // Not worth setting up for short texts.
        let keys = vec![None; if s.len() < 1024 { 0 } else { KEY_CACHE }];
        let mut p = Parser { ctx, s, i: 0, object_proto, keys, last_size: 0 };
        let r = p.value::<R>()?;
        p.space();
        if p.i < s.len() {
            return Err(p.unexpected());
        }
        Ok(r)
    }
    match s.flat() {
        Flat::Latin1(b) => go::<_, R>(ctx, b),
        Flat::Utf16(u) => go::<_, R>(ctx, u),
    }
}

impl<T: Unit> Parser<'_, T> {
    /// Unit at the current position, or `u32::MAX` at the end.
    #[inline]
    fn peek(&self) -> u32 {
        self.s.get(self.i).map_or(u32::MAX, |&c| c.into())
    }
    #[inline]
    fn space(&mut self) {
        while matches!(self.peek(), 32 | 10 | 13 | 9) {
            self.i += 1;
        }
    }
    #[cold]
    fn unexpected(&mut self) -> Value {
        if self.i >= self.s.len() {
            return self.ctx.syntax_error("Unexpected end of JSON input");
        }
        let c = make_string(&self.s[self.i..=self.i]);
        self.ctx.syntax_error(&format!("Unexpected token '{c}' in JSON at position {}", self.i))
    }

    fn value<R: Recorder>(&mut self) -> JsResult<(Value, R::Node)> {
        self.space();
        let start = self.i;
        let v = match self.peek() {
            0x22 => {
                self.i += 1;
                self.string()?.into()
            }
            0x7B => return self.object::<R>(),
            0x5B => return self.array::<R>(),
            0x2D | 0x30..=0x39 => self.number()?,
            0x74 => self.word("true", Value::TRUE)?,
            0x66 => self.word("false", Value::FALSE)?,
            0x6E => self.word("null", Value::Null)?,
            _ => return Err(self.unexpected()),
        };
        let node = R::leaf(&v, start, self.i);
        Ok((v, node))
    }

    fn word(&mut self, w: &str, v: Value) -> JsResult<Value> {
        for c in w.bytes() {
            if self.peek() != c as u32 {
                return Err(self.unexpected());
            }
            self.i += 1;
        }
        Ok(v)
    }

    fn digits(&mut self) -> JsResult<()> {
        if !matches!(self.peek(), 0x30..=0x39) {
            return Err(self.unexpected());
        }
        while matches!(self.peek(), 0x30..=0x39) {
            self.i += 1;
        }
        Ok(())
    }

    fn number(&mut self) -> JsResult<Value> {
        let start = self.i;
        let negative = self.peek() == 0x2D;
        self.i += negative as usize;
        let first = self.i;
        if self.peek() == 0x30 {
            self.i += 1;
        } else {
            self.digits()?;
        }
        let mut int = true;
        if self.peek() == 0x2E {
            int = false;
            self.i += 1;
            self.digits()?;
        }
        if matches!(self.peek(), 0x65 | 0x45) {
            int = false;
            self.i += 1;
            if matches!(self.peek(), 0x2B | 0x2D) {
                self.i += 1;
            }
            self.digits()?;
        }
        if int && self.i - first <= 15 {
            let n = self.s[first..self.i].iter().fold(0u64, |n, &c| n * 10 + (c.into() - 48) as u64) as f64;
            return Ok(Value::num(if negative { -n } else { n }));
        }
        let text: String = self.s[start..self.i].iter().map(|&c| c.into() as u8 as char).collect();
        Ok(Value::num(text.parse().unwrap_or(f64::NAN)))
    }

    /// Finds the end of a run without escapes. The opening quote is already consumed.
    #[inline]
    fn plain_run(&self) -> usize {
        let rest = &self.s[self.i..];
        self.i + rest.iter().position(|&c| matches!(c.into(), 0x22 | 0x5C | 0..0x20)).unwrap_or(rest.len())
    }

    fn string(&mut self) -> JsResult<JsStr> {
        let end = self.plain_run();
        if end < self.s.len() && self.s[end].into() == 0x22 {
            let r = make_string(&self.s[self.i..end]);
            self.i = end + 1;
            return Ok(r);
        }
        self.string_slow()
    }

    fn string_slow(&mut self) -> JsResult<JsStr> {
        let mut b = StrBuilder::new();
        loop {
            let end = self.plain_run();
            self.s[self.i..end].iter().for_each(|&c| b.push_unit(c.into() as u16));
            self.i = end;
            match self.peek() {
                0x22 => {
                    self.i += 1;
                    return Ok(b.finish());
                }
                0x5C => self.i += 1,
                _ => return Err(self.unexpected()),
            }
            let c = match self.peek() {
                c @ (0x22 | 0x5C | 0x2F) => c,
                0x62 => 8,
                0x66 => 12,
                0x6E => 10,
                0x72 => 13,
                0x74 => 9,
                0x75 => {
                    let mut v = 0;
                    for _ in 0..4 {
                        self.i += 1;
                        match char::from_u32(self.peek()).and_then(|c| c.to_digit(16)) {
                            Some(d) => v = v * 16 + d,
                            None => return Err(self.unexpected()),
                        }
                    }
                    v
                }
                _ => return Err(self.unexpected()),
            };
            self.i += 1;
            b.push_unit(c as u16);
        }
    }

    fn key(&mut self) -> JsResult<PropKey> {
        let end = self.plain_run();
        if end >= self.s.len() || self.s[end].into() != 0x22 {
            return Ok(PropKey::from_js(&self.string_slow()?));
        }
        let text = &self.s[self.i..end];
        self.i = end + 1;
        if self.keys.is_empty() {
            return Ok(PropKey::from_js(&make_string(text)));
        }
        let hash = text.iter().fold(text.len() as u32, |h, &c| {
            (h.rotate_left(5) ^ c.into()).wrapping_mul(0x9E37_79B9)
        });
        let slot = (hash >> 24) as usize % KEY_CACHE;
        if let Some(PropKey::Atom(a)) = &self.keys[slot]
            && let Flat::Latin1(b) = a.as_str().flat()
            && b.len() == text.len()
            && b.iter().zip(text).all(|(&a, &b)| a as u32 == b.into())
        {
            return Ok(PropKey::Atom(a.clone()));
        }
        let key = PropKey::from_js(&make_string(text));
        self.keys[slot] = Some(key.clone());
        Ok(key)
    }

    fn array<R: Recorder>(&mut self) -> JsResult<(Value, R::Node)> {
        self.ctx.check_stack()?;
        self.i += 1;
        let (mut out, mut nodes) = (ThinVec::new(), Vec::new());
        self.space();
        if self.peek() == 0x5D {
            self.i += 1;
        } else {
            loop {
                let (v, n) = self.value::<R>()?;
                out.push(v);
                nodes.push(n);
                self.space();
                match self.peek() {
                    0x2C => self.i += 1,
                    0x5D => {
                        self.i += 1;
                        break;
                    }
                    _ => return Err(self.unexpected()),
                }
            }
        }
        let v = Value::Object(self.ctx.array_of(out));
        let node = R::array(&v, nodes);
        Ok((v, node))
    }

    fn object<R: Recorder>(&mut self) -> JsResult<(Value, R::Node)> {
        self.ctx.check_stack()?;
        self.i += 1;
        let mut shape = Shape::root();
        let mut slots: ThinVec<Slot> = ThinVec::with_capacity(self.last_size);
        let mut indexed: Vec<(PropKey, Value)> = Vec::new();
        let mut nodes = Vec::new();
        self.space();
        if self.peek() == 0x7D {
            self.i += 1;
        } else {
            loop {
                self.space();
                if self.peek() != 0x22 {
                    return Err(self.unexpected());
                }
                self.i += 1;
                let key = self.key()?;
                self.space();
                if self.peek() != 0x3A {
                    return Err(self.unexpected());
                }
                self.i += 1;
                let (v, n) = self.value::<R>()?;
                if R::ON {
                    nodes.push((key.clone(), n));
                }
                match &key {
                    PropKey::Index(_) => indexed.push((key, v)),
                    PropKey::Atom(a) => match shape.find(a) {
                        Some(i) => slots[i] = Slot::Value(v),
                        None => {
                            Shape::add(&mut shape, a, ALL);
                            slots.push(Slot::Value(v));
                        }
                    },
                }
                self.space();
                match self.peek() {
                    0x2C => self.i += 1,
                    0x7D => {
                        self.i += 1;
                        break;
                    }
                    _ => return Err(self.unexpected()),
                }
            }
        }
        self.last_size = slots.len();
        let o = Object::with_layout(Kind::Ordinary, Some(self.object_proto.clone()), shape, slots, ThinVec::new());
        for (k, v) in indexed {
            o.raw_put(&k, Slot::Value(v), ALL);
        }
        let v = Value::Object(o);
        let node = R::object(&v, nodes);
        Ok((v, node))
    }
}

/// `JSON.parse` without a reviver.
pub(crate) fn parse_plain(ctx: &mut Context, text: &JsStr) -> JsResult<Value> {
    Ok(parse_text::<NoRecord>(ctx, text)?.0)
}

fn parse(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let text = ctx.to_string(args.at(0))?;
    let reviver = args.at(1);
    if !reviver.is_callable() {
        return parse_plain(ctx, &text);
    }
    let (v, record) = parse_text::<Record>(ctx, &text)?;
    let root = ctx.new_object();
    ctx.def(&root, K::empty, v, ALL);
    let key = K::empty.to_key(ctx);
    revive(ctx, &root, &key, reviver, Some(&record), &text)
}

/// InternalizeJSONProperty.
fn revive(
    ctx: &mut Context,
    holder: &Object,
    key: &PropKey,
    reviver: &Value,
    record: Option<&Record>,
    text: &JsStr,
) -> JsResult<Value> {
    ctx.check_stack()?;
    let val = ctx.get(holder, key)?;
    // The record only describes the value if nobody replaced it meanwhile.
    let record = record.filter(|r| r.value.same_value(&val));
    let context = ctx.new_object();
    if let Value::Object(o) = &val {
        if ctx.is_array(&val)? {
            let len = ctx.length_of(o)?;
            let items = match record {
                Some(Record { parts: Parts::Array(items), .. }) => &items[..],
                _ => &[],
            };
            let mut i = 0usize;
            while (i as f64) < len {
                let k = i.to_key(ctx);
                let v = revive(ctx, o, &k, reviver, items.get(i), text)?;
                revived(ctx, o, &k, v)?;
                i += 1;
            }
        } else {
            let items = match record {
                Some(Record { parts: Parts::Object(items), .. }) => &items[..],
                _ => &[],
            };
            let keys = ctx.enumerable_keys(o)?;
            for (i, k) in keys.iter().enumerate() {
                // Without duplicates the record usually sits at the same position. Otherwise the
                // last one wins.
                let r = match items.get(i) {
                    Some((x, r)) if x == k && items.len() == keys.len() => Some(r),
                    _ => items.iter().rev().find(|(x, _)| x == k).map(|(_, r)| r),
                };
                let v = revive(ctx, o, k, reviver, r, text)?;
                revived(ctx, o, k, v)?;
            }
        }
    } else if let Some(Record { parts: Parts::Leaf(a, b), .. }) = record {
        ctx.def(&context, K::source, text.substring(*a, *b), ALL);
    }
    ctx.call(reviver, &holder.into(), &[key.to_js_str().into(), val, context.into()])
}

fn revived(ctx: &mut Context, o: &Object, k: &PropKey, v: Value) -> JsResult<()> {
    if v.is_undefined() {
        ctx.delete(o, k)?;
    } else {
        ctx.create_data(o, k, v)?;
    }
    Ok(())
}

// ---------------------------------------------------------------- raw JSON

struct RawJson;
impl Host for RawJson {}

fn is_raw(o: &Object) -> bool {
    o.host::<RawJson>().is_some()
}

fn raw_json(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let s = ctx.to_string(args.at(0))?;
    let bad = |c: u16| matches!(c, 9 | 10 | 13 | 32);
    if s.is_empty() || bad(s.at(0)) || bad(s.at(s.len() - 1)) || matches!(s.at(0), 0x7B | 0x5B) {
        return Err(ctx.syntax_error("Invalid value for JSON.rawJSON"));
    }
    parse_text::<NoRecord>(ctx, &s)?;
    let o = Object::new_host(RawJson, None);
    ctx.def(&o, "rawJSON", s, ENUMERABLE);
    ctx.prevent_extensions(&o)?;
    Ok(o.into())
}

// ---------------------------------------------------------------- serialization

struct Serializer {
    out: StrBuilder,
    gap: JsStr,
    replacer: Option<Value>,
    keys: Option<Vec<PropKey>>,
    /// Objects being serialized, to find cycles.
    /// Addresses of the objects being written.
    open: FxHashSet<usize>,
}

fn stringify(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let (value, replacer) = (args.at(0), args.at(1));
    let mut s = Serializer {
        out: StrBuilder::new(),
        gap: JsStr::empty(),
        replacer: None,
        keys: None,
        open: FxHashSet::default(),
    };
    if replacer.is_callable() {
        s.replacer = Some(replacer.clone());
    } else if let Value::Object(o) = replacer
        && ctx.is_array(replacer)?
    {
        let mut keys: Vec<PropKey> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let len = ctx.length_of(o)?;
        let mut i = 0usize;
        while (i as f64) < len {
            ctx.poll()?;
            let v = ctx.get(o, i)?;
            let usable = match &v {
                Value::Object(o) => matches!(o.kind(), Kind::Number(_) | Kind::String(_)),
                v => v.is_string() || v.is_number(),
            };
            if usable {
                let k = PropKey::from_js(&ctx.to_string(&v)?);
                if seen.insert(k.clone()) {
                    keys.push(k);
                }
            }
            i += 1;
        }
        s.keys = Some(keys);
    }
    let space = match args.at(2) {
        v @ Value::Object(o) => match o.kind() {
            Kind::Number(_) => ctx.to_number(v)?.into(),
            Kind::String(_) => ctx.to_string(v)?.into(),
            _ => Value::Undefined,
        },
        v => v.clone(),
    };
    if space.is_number() {
        let n = ctx.to_integer(&space)?.clamp(0.0, 10.0);
        s.gap = JsStr::from(" ".repeat(n as usize));
    } else if let Value::String(t) = &space {
        s.gap = t.substring(0, t.len().min(10));
    }
    let key = K::empty.to_key(ctx);
    let mut v = value.clone();
    if v.is_object() || matches!(v, Value::BigInt(_)) || s.replacer.is_some() {
        // Only a replacer function can see the wrapper object.
        let wrapper = s.replacer.is_some().then(|| {
            let w = ctx.new_object();
            ctx.def(&w, K::empty, value.clone(), ALL);
            w
        });
        v = s.prepare(ctx, wrapper.as_ref(), &key, v)?;
    }
    if omitted(&v) {
        return Ok(Value::Undefined);
    }
    s.write(ctx, &v)?;
    ctx.finish_string(s.out)
}

/// Values without a JSON form, which are left out of objects.
fn omitted(v: &Value) -> bool {
    match v {
        Value::Undefined | Value::Uninit | Value::Symbol(_) => true,
        Value::Object(o) => o.is_callable() && !is_raw(o),
        _ => false,
    }
}

fn needs_escape(c: u32) -> bool {
    matches!(c, 0..0x20 | 0x22 | 0x5C | 0xD800..=0xDFFF)
}

impl Serializer {
    /// The first half of SerializeJSONProperty: `toJSON`, the replacer, and unwrapping.
    /// `holder` may be None when there is no replacer function.
    #[inline]
    fn prepare(&mut self, ctx: &mut Context, holder: Option<&Object>, key: &PropKey, v: Value) -> JsResult<Value> {
        if !v.is_object() && !matches!(v, Value::BigInt(_)) && self.replacer.is_none() {
            return Ok(v);
        }
        self.prepare_slow(ctx, holder, key, v)
    }

    fn prepare_slow(&mut self, ctx: &mut Context, holder: Option<&Object>, key: &PropKey, mut v: Value) -> JsResult<Value> {
        if v.is_object() || matches!(v, Value::BigInt(_)) {
            let f = ctx.get_v(&v, K::toJSON)?;
            if f.is_callable() {
                v = ctx.call(&f, &v, &[key.to_js_str().into()])?;
            }
        }
        if let (Some(f), Some(h)) = (&self.replacer, holder) {
            v = ctx.call(f, &h.into(), &[key.to_js_str().into(), v])?;
        }
        if let Value::Object(o) = &v {
            let plain = match o.kind() {
                Kind::Number(_) => ctx.to_number(&v)?.into(),
                Kind::String(_) => ctx.to_string(&v)?.into(),
                Kind::Boolean(b) => Value::bool(*b),
                Kind::BigInt(b) => Value::BigInt(b.clone()),
                _ => return Ok(v),
            };
            return Ok(plain);
        }
        Ok(v)
    }

    fn write(&mut self, ctx: &mut Context, v: &Value) -> JsResult<()> {
        match v {
            Value::String(s) => self.quote(s),
            Value::Int(i) => self.int(*i as i32),
            Value::Float(n) if n.get().is_finite() => self.out.push_str(&convert::number_to_string(n.get())),
            Value::Bool(b) => self.out.push_str(if b.get() { "true" } else { "false" }),
            Value::BigInt(_) => return Err(ctx.type_error("Do not know how to serialize a BigInt")),
            Value::Object(o) if is_raw(o) => {
                let s = ctx.get(o, "rawJSON")?;
                self.out.push(&ctx.to_string(&s)?);
            }
            Value::Object(o) => {
                ctx.check_stack()?;
                if !self.open.insert(o.addr()) {
                    return Err(ctx.type_error("Converting circular structure to JSON"));
                }
                let array = ctx.is_array(v)?;
                if array { self.array(ctx, o)? } else { self.object(ctx, o)? }
                self.open.remove(&o.addr());
            }
            _ => self.out.push_str("null"),
        }
        Ok(())
    }

    fn int(&mut self, i: i32) {
        let mut buf = [0u8; 11];
        let mut at = buf.len();
        let mut n = i.unsigned_abs();
        loop {
            at -= 1;
            buf[at] = b'0' + (n % 10) as u8;
            n /= 10;
            if n == 0 {
                break;
            }
        }
        if i < 0 {
            at -= 1;
            buf[at] = b'-';
        }
        self.out.push_latin1(&buf[at..]);
    }

    /// QuoteJSONString.
    fn quote(&mut self, s: &JsStr) {
        self.out.push_unit(0x22);
        let clean = match s.flat() {
            Flat::Latin1(b) => !b.iter().any(|&c| needs_escape(c as u32)),
            Flat::Utf16(u) => !u.iter().any(|&c| needs_escape(c as u32)),
        };
        if clean {
            self.out.push(s);
        } else {
            let mut i = 0;
            while i < s.len() {
                let (c, n) = s.code_point_at(i);
                i += n;
                match c {
                    8 => self.out.push_str("\\b"),
                    9 => self.out.push_str("\\t"),
                    10 => self.out.push_str("\\n"),
                    12 => self.out.push_str("\\f"),
                    13 => self.out.push_str("\\r"),
                    0x22 => self.out.push_str("\\\""),
                    0x5C => self.out.push_str("\\\\"),
                    c if needs_escape(c) => self.out.push_str(&format!("\\u{c:04x}")),
                    c => self.out.push_code_point(c),
                }
            }
        }
        self.out.push_unit(0x22);
    }

    /// Line break and indentation, when there is a gap.
    fn newline(&mut self, depth: usize) {
        if !self.gap.is_empty() {
            self.out.push_unit(10);
            for _ in 0..depth {
                self.out.push(&self.gap);
            }
        }
    }

    fn array(&mut self, ctx: &mut Context, o: &Object) -> JsResult<()> {
        let depth = self.open.len();
        let len = ctx.length_of(o)?;
        self.out.push_unit(0x5B);
        let mut i = 0usize;
        while (i as f64) < len {
            ctx.check_string_len(self.out.len())?;
            ctx.poll()?;
            if i > 0 {
                self.out.push_unit(0x2C);
            }
            self.newline(depth);
            let dense = match (o.kind(), &o.0.d.borrow().elems) {
                (Kind::Array(_), object::Elems::Dense(v)) => v.get(i).filter(|v| !v.is_uninit()).cloned(),
                _ => None,
            };
            let v = match dense {
                Some(v) => v,
                None => ctx.get(o, i)?,
            };
            let v = if v.is_object() || matches!(v, Value::BigInt(_)) || self.replacer.is_some() {
                self.prepare(ctx, Some(o), &i.to_key(ctx), v)?
            } else {
                v
            };
            if omitted(&v) {
                self.out.push_str("null");
            } else {
                self.write(ctx, &v)?;
            }
            i += 1;
        }
        if i > 0 {
            self.newline(depth - 1);
        }
        self.out.push_unit(0x5D);
        Ok(())
    }

    fn object(&mut self, ctx: &mut Context, o: &Object) -> JsResult<()> {
        self.out.push_unit(0x7B);
        let mut first = true;
        // Plain objects are read slot by slot for as long as their layout stays the same.
        let shape = match (o.kind(), &*o.0.d.borrow()) {
            (Kind::Ordinary, d) if self.keys.is_none() && !d.shape.is_dict() => match &d.elems {
                object::Elems::Dense(v) if v.is_empty() => Some(d.shape.clone()),
                _ => None,
            },
            _ => None,
        };
        if let Some(shape) = shape {
            for (i, p) in shape.props.iter().enumerate() {
                let Some((a, flags)) = p else { continue };
                if flags & ENUMERABLE == 0 || !a.is_string() {
                    continue;
                }
                let key = PropKey::Atom(a.clone());
                let fast = {
                    let d = o.0.d.borrow();
                    match d.slots.get(i) {
                        Some(Slot::Value(v)) if Rc::ptr_eq(&d.shape, &shape) && !v.is_uninit() => Some(v.clone()),
                        _ => None,
                    }
                };
                let v = match fast {
                    Some(v) => v,
                    None => ctx.get(o, &key)?,
                };
                self.member(ctx, o, &key, v, &mut first)?;
            }
        } else {
            let keys = match &self.keys {
                Some(k) => k.clone(),
                None => ctx.enumerable_keys(o)?,
            };
            for key in &keys {
                let v = ctx.get(o, key)?;
                self.member(ctx, o, key, v, &mut first)?;
            }
        }
        if !first {
            self.newline(self.open.len() - 1);
        }
        self.out.push_unit(0x7D);
        Ok(())
    }

    fn member(&mut self, ctx: &mut Context, o: &Object, key: &PropKey, v: Value, first: &mut bool) -> JsResult<()> {
        ctx.check_string_len(self.out.len())?;
        ctx.poll()?;
        let v = self.prepare(ctx, Some(o), key, v)?;
        if omitted(&v) {
            return Ok(());
        }
        if !std::mem::replace(first, false) {
            self.out.push_unit(0x2C);
        }
        self.newline(self.open.len());
        match key {
            PropKey::Atom(a) => self.quote(a.as_str()),
            k => self.quote(&k.to_js_str()),
        }
        self.out.push_unit(0x3A);
        if !self.gap.is_empty() {
            self.out.push_unit(0x20);
        }
        self.write(ctx, &v)
    }
}
