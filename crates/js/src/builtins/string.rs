//! String, String.prototype and string iterators.

use crate::convert::{is_space, trim_range};
use crate::string::MAX_LEN;
use crate::*;
use super::intl::prepare_case;
use nw_regexp::unicode::{self, Normalization};
use std::cell::Cell;

pub(crate) fn init(ctx: &mut Context) {
    let proto = Object::new(Kind::String(JsStr::empty()), Some(ctx.intr(I::ObjectP)));
    ctx.realm.set_intr(I::StringP, &proto);
    let ctor = ctx.new_ctor("String", 1, string_ctor);
    ctx.link_class(&ctor, &proto);
    ctx.def(&ctx.global(), "String", &ctor, HIDDEN);
    ctx.methods(
        &ctor,
        &[("fromCharCode", 1, from_char_code), ("fromCodePoint", 1, from_code_point), ("raw", 1, raw)],
    );
    ctx.methods(
        &proto,
        &[
            ("toString", 0, value_of),
            ("valueOf", 0, value_of),
            ("at", 1, at),
            ("charAt", 1, char_at),
            ("charCodeAt", 1, char_code_at),
            ("codePointAt", 1, code_point_at),
            ("concat", 1, concat),
            ("endsWith", 1, ends_with),
            ("includes", 1, includes),
            ("indexOf", 1, index_of),
            ("isWellFormed", 0, is_well_formed),
            ("lastIndexOf", 1, last_index_of),
            ("localeCompare", 1, locale_compare),
            ("match", 1, match_),
            ("matchAll", 1, match_all),
            ("normalize", 0, normalize),
            ("padEnd", 1, pad_end),
            ("padStart", 1, pad_start),
            ("repeat", 1, repeat),
            ("replace", 2, replace),
            ("replaceAll", 2, replace_all),
            ("search", 1, search),
            ("slice", 2, slice),
            ("split", 2, split),
            ("startsWith", 1, starts_with),
            ("substr", 2, substr),
            ("substring", 2, substring),
            ("toLocaleLowerCase", 0, to_locale_lower_case),
            ("toLocaleUpperCase", 0, to_locale_upper_case),
            ("toLowerCase", 0, to_lower_case),
            ("toUpperCase", 0, to_upper_case),
            ("toWellFormed", 0, to_well_formed),
            ("trim", 0, trim),
            ("anchor", 1, |c, t, a| html(c, t, "a", Some(("name", a.at(0))))),
            ("big", 0, |c, t, _| html(c, t, "big", None)),
            ("blink", 0, |c, t, _| html(c, t, "blink", None)),
            ("bold", 0, |c, t, _| html(c, t, "b", None)),
            ("fixed", 0, |c, t, _| html(c, t, "tt", None)),
            ("fontcolor", 1, |c, t, a| html(c, t, "font", Some(("color", a.at(0))))),
            ("fontsize", 1, |c, t, a| html(c, t, "font", Some(("size", a.at(0))))),
            ("italics", 0, |c, t, _| html(c, t, "i", None)),
            ("link", 1, |c, t, a| html(c, t, "a", Some(("href", a.at(0))))),
            ("small", 0, |c, t, _| html(c, t, "small", None)),
            ("strike", 0, |c, t, _| html(c, t, "strike", None)),
            ("sub", 0, |c, t, _| html(c, t, "sub", None)),
            ("sup", 0, |c, t, _| html(c, t, "sup", None)),
        ],
    );
    let end = ctx.method(&proto, "trimEnd", 0, trim_end);
    let start = ctx.method(&proto, "trimStart", 0, trim_start);
    ctx.def(&proto, "trimRight", end, HIDDEN);
    ctx.def(&proto, "trimLeft", start, HIDDEN);
    ctx.method(&proto, Sym::Iterator, 0, iterator);

    let it = Object::new(Kind::Ordinary, Some(ctx.intr(I::IteratorP)));
    ctx.realm.set_intr(I::StringIteratorP, &it);
    ctx.method(&it, K::next, 0, iterator_next);
    ctx.def(&it, Sym::ToStringTag, "String Iterator", CONFIG);
}

/// RequireObjectCoercible(this), then ToString.
fn this_str(ctx: &mut Context, this: &Value) -> JsResult<JsStr> {
    coercible(ctx, this)?;
    ctx.to_string(this)
}
fn coercible(ctx: &mut Context, this: &Value) -> JsResult<()> {
    if this.is_nullish() {
        return Err(ctx.type_error("String.prototype method called on null or undefined"));
    }
    Ok(())
}


fn string_ctor(ctx: &mut Context, args: &[Value], nt: Option<&Object>) -> JsResult<Value> {
    let s = match (args.first(), nt) {
        (None, _) => JsStr::empty(),
        (Some(Value::Symbol(a)), None) => {
            let d = a.description().unwrap_or_else(JsStr::empty);
            JsStr::from("Symbol(").concat(&d).concat(&JsStr::from(")"))
        }
        (Some(v), _) => ctx.to_string(v)?,
    };
    if nt.is_none() {
        return Ok(s.into());
    }
    let proto = ctx.proto_from_ctor(nt, I::StringP)?;
    Ok(Object::new(Kind::String(s), Some(proto)).into())
}

fn value_of(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    match this {
        Value::String(_) => return Ok(this.clone()),
        Value::Object(o) => {
            if let Kind::String(s) = o.kind() {
                return Ok(s.into());
            }
        }
        _ => {}
    }
    Err(ctx.type_error("String.prototype.valueOf requires that 'this' be a String"))
}

// ---------------------------------------------------------------- static methods

fn from_char_code(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    if let [v] = args {
        return Ok(JsStr::from_unit(ctx.to_i32(v)? as u16).into());
    }
    let mut b = StrBuilder::new();
    for v in args {
        b.push_unit(ctx.to_i32(v)? as u16);
    }
    ctx.finish_string(b)
}

fn from_code_point(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let mut b = StrBuilder::new();
    for v in args {
        let n = ctx.to_number(v)?;
        if n.fract() != 0.0 || !(0.0..=1114111.0).contains(&n) {
            let n = convert::number_to_js(n);
            return Err(ctx.range_error(&format!("Invalid code point {n}")));
        }
        b.push_code_point(n as u32);
    }
    ctx.finish_string(b)
}

fn raw(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let cooked = ctx.to_object(args.at(0))?;
    let raw = ctx.get(&cooked, K::raw)?;
    let raw = ctx.to_object(&raw)?;
    let len = ctx.length_of(&raw)?;
    let mut b = StrBuilder::new();
    let mut i = 0usize;
    while (i as f64) < len {
        let v = ctx.get(&raw, i)?;
        b.push(&ctx.to_string(&v)?);
        i += 1;
        if (i as f64) < len
            && let Some(v) = args.get(i)
        {
            b.push(&ctx.to_string(v)?);
        }
        ctx.check_string_len(b.len())?;
        ctx.poll()?;
    }
    ctx.finish_string(b)
}

// ---------------------------------------------------------------- character access

fn at(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let s = this_str(ctx, this)?;
    let i = ctx.to_integer(args.at(0))?;
    let i = if i < 0.0 { i + s.len() as f64 } else { i };
    Ok(if i >= 0.0 && i < s.len() as f64 { JsStr::from_unit(s.at(i as usize)).into() } else { Value::Undefined })
}

/// `this` as a string and an argument as an index into it.
fn unit_index(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<(JsStr, Option<usize>)> {
    let s = this_str(ctx, this)?;
    let i = ctx.to_integer(args.at(0))?;
    let ok = i >= 0.0 && i < s.len() as f64;
    Ok((s, ok.then_some(i as usize)))
}

fn char_at(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let (s, i) = unit_index(ctx, this, args)?;
    Ok(i.map_or_else(JsStr::empty, |i| JsStr::from_unit(s.at(i))).into())
}
fn char_code_at(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let (s, i) = unit_index(ctx, this, args)?;
    Ok(i.map_or(Value::float(f64::NAN), |i| Value::int(s.at(i) as i32)))
}
fn code_point_at(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let (s, i) = unit_index(ctx, this, args)?;
    Ok(i.map(|i| s.code_point_at(i).0).into())
}

// ---------------------------------------------------------------- building

fn concat(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let mut s = this_str(ctx, this)?;
    for v in args {
        let t = ctx.to_string(v)?;
        ctx.check_string_len(s.len() + t.len())?;
        s = s.concat(&t);
    }
    ctx.charge(s.len());
    Ok(s.into())
}

fn repeat(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let s = this_str(ctx, this)?;
    let n = ctx.to_integer(args.at(0))?;
    if n < 0.0 || n.is_infinite() {
        return Err(ctx.range_error("Invalid count value"));
    }
    if s.is_empty() || n == 0.0 {
        return Ok(JsStr::empty().into());
    }
    // Casts saturate.
    let len = (n * s.len() as f64) as usize;
    ctx.check_string_len(len)?;
    ctx.charge(len);
    Ok(repeated(&s, n as usize).into())
}

fn repeated(s: &JsStr, n: usize) -> JsStr {
    match s.flat() {
        Flat::Latin1(b) => JsStr::from_latin1(b.repeat(n)),
        Flat::Utf16(u) => JsStr::from_utf16_vec(u.repeat(n)),
    }
}

fn pad(ctx: &mut Context, this: &Value, args: &[Value], start: bool) -> JsResult<Value> {
    let s = this_str(ctx, this)?;
    let max = ctx.to_length(args.at(0))?;
    if max <= s.len() as f64 {
        return Ok(s.into());
    }
    let fill = match args.at(1) {
        Value::Undefined => JsStr::from_unit(32),
        v => ctx.to_string(v)?,
    };
    if fill.is_empty() {
        return Ok(s.into());
    }
    ctx.check_string_len(max as usize)?;
    ctx.charge(max as usize);
    let n = max as usize - s.len();
    let fill = repeated(&fill, n / fill.len() + 1).substring(0, n);
    Ok(if start { fill.concat(&s) } else { s.concat(&fill) }.into())
}
fn pad_end(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    pad(ctx, this, args, false)
}
fn pad_start(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    pad(ctx, this, args, true)
}

/// CreateHTML.
fn html(ctx: &mut Context, this: &Value, tag: &str, attr: Option<(&str, &Value)>) -> JsResult<Value> {
    let s = this_str(ctx, this)?;
    let mut b = StrBuilder::new();
    b.push_str("<");
    b.push_str(tag);
    if let Some((name, v)) = attr {
        let v = ctx.to_string(v)?;
        b.push_str(" ");
        b.push_str(name);
        b.push_str("=\"");
        for &c in v.units().iter() {
            if c == 34 { b.push_str("&quot;") } else { b.push_unit(c) }
        }
        b.push_str("\"");
    }
    b.push_str(">");
    b.push(&s);
    b.push_str("</");
    b.push_str(tag);
    b.push_str(">");
    ctx.finish_string(b)
}

// ---------------------------------------------------------------- slicing

fn slice(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let s = this_str(ctx, this)?;
    let len = s.len() as f64;
    let a = ctx.to_relative(args.at(0), len, 0.0)?;
    let b = ctx.to_relative(args.at(1), len, len)?;
    Ok(s.substring(a as usize, b as usize).into())
}

fn substring(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let s = this_str(ctx, this)?;
    let len = s.len() as f64;
    let a = ctx.to_integer(args.at(0))?.clamp(0.0, len);
    let b = match args.at(1) {
        Value::Undefined => len,
        v => ctx.to_integer(v)?.clamp(0.0, len),
    };
    Ok(s.substring(a.min(b) as usize, a.max(b) as usize).into())
}

fn substr(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let s = this_str(ctx, this)?;
    let len = s.len() as f64;
    let a = ctx.to_relative(args.at(0), len, 0.0)?;
    let n = match args.at(1) {
        Value::Undefined => len,
        v => ctx.to_integer(v)?.clamp(0.0, len),
    };
    Ok(s.substring(a as usize, (a + n).min(len) as usize).into())
}

fn trimmed(ctx: &mut Context, this: &Value, start: bool, end: bool) -> JsResult<Value> {
    let s = this_str(ctx, this)?;
    let (a, b) = trim_range(&s);
    Ok(s.substring(if start { a } else { 0 }, if end { b } else { s.len() }).into())
}
fn trim(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    trimmed(ctx, this, true, true)
}
fn trim_start(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    trimmed(ctx, this, true, false)
}
fn trim_end(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let s = this_str(ctx, this)?;
    let mut n = s.len();
    while n > 0 && is_space(s.at(n - 1)) {
        n -= 1;
    }
    Ok(s.substring(0, n).into())
}

// ---------------------------------------------------------------- searching

/// IsRegExp.
pub(super) fn is_regexp(ctx: &mut Context, v: &Value) -> JsResult<bool> {
    let Value::Object(o) = v else { return Ok(false) };
    let m = ctx.get(o, Sym::Match)?;
    if !m.is_undefined() {
        return Ok(m.truthy());
    }
    Ok(matches!(o.kind(), Kind::RegExp(_)))
}

fn search_arg(ctx: &mut Context, v: &Value) -> JsResult<JsStr> {
    if is_regexp(ctx, v)? {
        return Err(ctx.type_error("First argument must not be a regular expression"));
    }
    ctx.to_string(v)
}

fn includes(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let s = this_str(ctx, this)?;
    let n = search_arg(ctx, args.at(0))?;
    let p = ctx.to_integer(args.at(1))?.clamp(0.0, s.len() as f64);
    Ok(s.index_of(&n, p as usize).is_some().into())
}
fn starts_with(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let s = this_str(ctx, this)?;
    let n = search_arg(ctx, args.at(0))?;
    let p = ctx.to_integer(args.at(1))?.clamp(0.0, s.len() as f64);
    Ok(s.starts_with_at(&n, p as usize).into())
}
fn ends_with(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let s = this_str(ctx, this)?;
    let n = search_arg(ctx, args.at(0))?;
    let p = match args.at(1) {
        Value::Undefined => s.len(),
        v => ctx.to_integer(v)?.clamp(0.0, s.len() as f64) as usize,
    };
    Ok((n.len() <= p && s.starts_with_at(&n, p - n.len())).into())
}

fn position(i: Option<usize>) -> Value {
    i.map_or(Value::int(-1), Value::from)
}
fn index_of(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let s = this_str(ctx, this)?;
    let n = ctx.to_string(args.at(0))?;
    let p = ctx.to_integer(args.at(1))?.clamp(0.0, s.len() as f64);
    Ok(position(s.index_of(&n, p as usize)))
}
fn last_index_of(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let s = this_str(ctx, this)?;
    let n = ctx.to_string(args.at(0))?;
    let p = ctx.to_number(args.at(1))?;
    let p = if p.is_nan() { s.len() } else { p.clamp(0.0, s.len() as f64) as usize };
    Ok(position(s.last_index_of(&n, p)))
}

fn locale_compare(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let s = this_str(ctx, this)?;
    let t = ctx.to_string(args.at(0))?;
    super::intl::locale_compare(ctx, &s, &t, args.at(1), args.at(2))
}

// ---------------------------------------------------------------- regular expression methods

/// Calls `arg[symbol](this, ...)` when `arg` is an object that has such a method.
fn delegate(ctx: &mut Context, this: &Value, arg: &Value, sym: Sym, extra: Option<&Value>) -> JsResult<Option<Value>> {
    if arg.is_object()
        && let Some(f) = ctx.get_method(arg, sym)?
    {
        let mut args = vec![this.clone()];
        args.extend(extra.cloned());
        return ctx.call(&f.into(), arg, &args).map(Some);
    }
    Ok(None)
}

/// Shared tail of match, matchAll and search: `new RegExp(arg, flags)[symbol](this)`.
fn via_regexp(ctx: &mut Context, this: &Value, arg: &Value, flags: &str, sym: Sym) -> JsResult<Value> {
    let s = ctx.to_string(this)?;
    let pattern = match arg {
        Value::Undefined => JsStr::empty(),
        v => ctx.to_string(v)?,
    };
    let r = super::regexp::create(ctx, &pattern, &JsStr::from(flags))?;
    ctx.invoke(&r.into(), sym, &[s.into()])
}

fn match_(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    coercible(ctx, this)?;
    match delegate(ctx, this, args.at(0), Sym::Match, None)? {
        Some(v) => Ok(v),
        None => via_regexp(ctx, this, args.at(0), "", Sym::Match),
    }
}
fn search(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    coercible(ctx, this)?;
    match delegate(ctx, this, args.at(0), Sym::Search, None)? {
        Some(v) => Ok(v),
        None => via_regexp(ctx, this, args.at(0), "", Sym::Search),
    }
}

/// matchAll and replaceAll reject regular expressions without the `g` flag.
fn require_global(ctx: &mut Context, v: &Value) -> JsResult<()> {
    if is_regexp(ctx, v)? {
        let flags = ctx.get_v(v, K::flags)?;
        if flags.is_nullish() {
            return Err(ctx.type_error("flags must not be null or undefined"));
        }
        if !ctx.to_string(&flags)?.units().contains(&103) {
            return Err(ctx.type_error("must be called with a global RegExp"));
        }
    }
    Ok(())
}

fn match_all(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    coercible(ctx, this)?;
    if args.at(0).is_object() {
        require_global(ctx, args.at(0))?;
    }
    match delegate(ctx, this, args.at(0), Sym::MatchAll, None)? {
        Some(v) => Ok(v),
        None => via_regexp(ctx, this, args.at(0), "g", Sym::MatchAll),
    }
}

fn replace(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    replace_impl(ctx, this, args, false)
}
fn replace_all(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    replace_impl(ctx, this, args, true)
}
fn replace_impl(ctx: &mut Context, this: &Value, args: &[Value], all: bool) -> JsResult<Value> {
    coercible(ctx, this)?;
    let (pattern, with) = (args.at(0), args.at(1));
    if all && pattern.is_object() {
        require_global(ctx, pattern)?;
    }
    if let Some(v) = delegate(ctx, this, pattern, Sym::Replace, Some(with))? {
        return Ok(v);
    }
    let s = ctx.to_string(this)?;
    let needle = ctx.to_string(pattern)?;
    let template = if with.is_callable() { None } else { Some(ctx.to_string(with)?) };
    let mut b = StrBuilder::new();
    let mut end = 0;
    let mut pos = s.index_of(&needle, 0);
    if pos.is_none() {
        return Ok(s.into());
    }
    while let Some(p) = pos {
        b.push_range(&s, end, p);
        match &template {
            Some(t) => {
                let m = Substitution { string: &s, matched: None, start: p, end: p + needle.len(), captures: &[], groups: None };
                m.expand(ctx, t, &mut b)?;
            }
            None => {
                let r = ctx.call(with, &Value::Undefined, &[(&needle).into(), p.into(), (&s).into()])?;
                b.push(&ctx.to_string(&r)?);
            }
        }
        ctx.check_string_len(b.len())?;
        ctx.poll()?;
        end = p + needle.len();
        pos = if all { s.index_of(&needle, p + needle.len().max(1)) } else { None };
    }
    b.push_range(&s, end, s.len());
    ctx.finish_string(b)
}

/// Inputs of GetSubstitution. `captures` excludes the whole match.
pub(super) struct Substitution<'a> {
    pub string: &'a JsStr,
    /// The matched text, when it may differ from `start..end` of the string.
    pub matched: Option<&'a JsStr>,
    pub start: usize,
    pub end: usize,
    pub captures: &'a [Value],
    pub groups: Option<&'a Object>,
}

impl Substitution<'_> {
    /// Appends `template` with its `$` patterns replaced.
    pub fn expand(&self, ctx: &mut Context, template: &JsStr, out: &mut StrBuilder) -> JsResult<()> {
        const DOLLAR: u16 = 36;
        let n = template.len();
        let mut i = 0;
        while i < n {
            let next = match template.flat() {
                Flat::Latin1(b) => b[i..].iter().position(|&c| c == DOLLAR as u8),
                Flat::Utf16(u) => u[i..].iter().position(|&c| c == DOLLAR),
            };
            let Some(d) = next.map(|d| d + i).filter(|d| d + 1 < n) else {
                out.push_range(template, i, n);
                break;
            };
            out.push_range(template, i, d);
            let c = template.at(d + 1);
            i = d + 2;
            match c {
                36 => out.push_unit(DOLLAR),
                38 => match self.matched {
                    Some(m) => out.push(m),
                    None => out.push_range(self.string, self.start, self.end),
                },
                96 => out.push_range(self.string, 0, self.start),
                39 => out.push_range(self.string, self.end.min(self.string.len()), self.string.len()),
                48..=57 => {
                    let m = self.captures.len();
                    let one = (c - 48) as usize;
                    let two = (i < n)
                        .then(|| template.at(i))
                        .filter(|c| (48..58).contains(c))
                        .map(|c| one * 10 + (c - 48) as usize)
                        .filter(|k| (1..=m).contains(k));
                    let k = match two {
                        Some(k) => {
                            i += 1;
                            k
                        }
                        None => one,
                    };
                    if (1..=m).contains(&k) {
                        if let Value::String(s) = &self.captures[k - 1] {
                            out.push(s);
                        }
                    } else {
                        out.push_range(template, d, i);
                    }
                }
                60 => {
                    let close = (i..n).find(|&j| template.at(j) == 62);
                    match (self.groups, close) {
                        (Some(g), Some(j)) => {
                            let v = ctx.get(g, template.substring(i, j))?;
                            if !v.is_undefined() {
                                out.push(&ctx.to_string(&v)?);
                            }
                            i = j + 1;
                        }
                        _ => out.push_range(template, d, i),
                    }
                }
                _ => {
                    out.push_unit(DOLLAR);
                    i = d + 1;
                }
            }
            ctx.check_string_len(out.len())?;
        }
        Ok(())
    }
}

fn split(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    coercible(ctx, this)?;
    let (sep, limit) = (args.at(0), args.at(1));
    if let Some(v) = delegate(ctx, this, sep, Sym::Split, Some(limit))? {
        return Ok(v);
    }
    let s = ctx.to_string(this)?;
    let limit = if limit.is_undefined() { u32::MAX } else { ctx.to_u32(limit)? } as usize;
    let r = ctx.to_string(sep)?;
    if limit == 0 {
        return Ok(ctx.new_array(Vec::new()).into());
    }
    if sep.is_undefined() {
        return Ok(ctx.new_array(vec![s.into()]).into());
    }
    let mut out: Vec<Value> = Vec::new();
    if r.is_empty() {
        for i in 0..s.len().min(limit) {
            out.push(JsStr::from_unit(s.at(i)).into());
            ctx.poll()?;
        }
        return Ok(ctx.new_array(out).into());
    }
    let mut from = 0;
    while let Some(p) = s.index_of(&r, from) {
        out.push(s.substring(from, p).into());
        ctx.poll()?;
        if out.len() >= limit {
            return Ok(ctx.new_array(out).into());
        }
        from = p + r.len();
    }
    out.push(s.substring(from, s.len()).into());
    Ok(ctx.new_array(out).into())
}

// ---------------------------------------------------------------- case and Unicode

/// Applies `f` to each code point of `s`, given its index and length.
fn map_code_points(ctx: &mut Context, s: &JsStr, mut f: impl FnMut(&mut StrBuilder, u32, usize, usize)) -> JsResult<Value> {
    let mut b = StrBuilder::new();
    let mut i = 0;
    while i < s.len() {
        let (c, n) = s.code_point_at(i);
        f(&mut b, c, i, n);
        i += n;
        ctx.poll()?;
    }
    ctx.finish_string(b)
}

pub(super) fn lower(ctx: &mut Context, s: &JsStr) -> JsResult<Value> {
    if let Flat::Latin1(b) = s.flat() {
        let up = |c: u8| matches!(c, b'A'..=b'Z' | 0xC0..=0xD6 | 0xD8..=0xDE);
        if !b.iter().any(|&c| up(c)) {
            return Ok(s.into());
        }
        return Ok(JsStr::from_latin1(b.iter().map(|&c| if up(c) { c + 32 } else { c }).collect::<Vec<_>>()).into());
    }
    map_code_points(ctx, s, |b, c, i, n| {
        if c == 0x3A3 && final_sigma(s, i, i + n) {
            b.push_unit(0x3C2);
        } else {
            unicode::to_lower(c).iter().for_each(|&c| b.push_code_point(c));
        }
    })
}

/// The Final_Sigma condition for a capital sigma at `start..end`.
fn final_sigma(s: &JsStr, start: usize, end: usize) -> bool {
    let mut i = start;
    let before = loop {
        if i == 0 {
            break false;
        }
        i -= 1;
        if i > 0 && unicode::is_low_surrogate(s.at(i) as u32) && unicode::is_high_surrogate(s.at(i - 1) as u32) {
            i -= 1;
        }
        let c = s.code_point_at(i).0;
        if !unicode::is_case_ignorable(c) {
            break unicode::is_cased(c);
        }
    };
    let mut i = end;
    before
        && loop {
            if i >= s.len() {
                break true;
            }
            let (c, n) = s.code_point_at(i);
            if !unicode::is_case_ignorable(c) {
                break !unicode::is_cased(c);
            }
            i += n;
        }
}

pub(super) fn upper(ctx: &mut Context, s: &JsStr) -> JsResult<Value> {
    if let Flat::Latin1(b) = s.flat()
        && b.is_ascii()
    {
        if !b.iter().any(|c| c.is_ascii_lowercase()) {
            return Ok(s.into());
        }
        return Ok(JsStr::from_latin1(b.to_ascii_uppercase()).into());
    }
    map_code_points(ctx, s, |b, c, _, _| unicode::to_upper(c).iter().for_each(|&c| b.push_code_point(c)))
}

fn to_lower_case(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let s = this_str(ctx, this)?;
    lower(ctx, &s)
}
fn to_upper_case(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let s = this_str(ctx, this)?;
    upper(ctx, &s)
}

fn to_locale_lower_case(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let s = this_str(ctx, this)?;
    let s = if args.at(0).is_undefined() { s } else { prepare_case(ctx, s, args.at(0), false)? };
    lower(ctx, &s)
}
fn to_locale_upper_case(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let s = this_str(ctx, this)?;
    let s = if args.at(0).is_undefined() { s } else { prepare_case(ctx, s, args.at(0), true)? };
    upper(ctx, &s)
}

fn normalize(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let s = this_str(ctx, this)?;
    let form = match args.at(0) {
        Value::Undefined => Normalization::Nfc,
        v => match ctx.to_string(v)?.to_string().as_str() {
            "NFC" => Normalization::Nfc,
            "NFD" => Normalization::Nfd,
            "NFKC" => Normalization::Nfkc,
            "NFKD" => Normalization::Nfkd,
            _ => return Err(ctx.range_error("The normalization form should be one of NFC, NFD, NFKC, NFKD")),
        },
    };
    if matches!(s.flat(), Flat::Latin1(b) if b.is_ascii() || form == Normalization::Nfc) {
        return Ok(s.into());
    }
    let v = unicode::normalize_within(&s.units(), form, MAX_LEN);
    ctx.check_string_len(v.as_ref().map_or(usize::MAX, Vec::len))?;
    Ok(JsStr::from_utf16_vec(v.unwrap_or_default()).into())
}

fn is_lone(c: u32) -> bool {
    (0xD800..0xE000).contains(&c)
}

fn is_well_formed(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let s = this_str(ctx, this)?;
    Ok(match s.flat() {
        Flat::Latin1(_) => true,
        Flat::Utf16(u) => char::decode_utf16(u.iter().copied()).all(|c| c.is_ok()),
    }
    .into())
}
fn to_well_formed(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let s = this_str(ctx, this)?;
    if matches!(s.flat(), Flat::Latin1(_)) {
        return Ok(s.into());
    }
    map_code_points(ctx, &s, |b, c, _, _| b.push_code_point(if is_lone(c) { 0xFFFD } else { c }))
}

// ---------------------------------------------------------------- iterator

struct StringIter {
    s: JsStr,
    index: Cell<usize>,
}
impl Host for StringIter {
    fn class_name(&self) -> &'static str {
        "String Iterator"
    }
}

fn iterator(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let s = this_str(ctx, this)?;
    Ok(ctx.new_host(StringIter { s, index: Cell::new(0) }, ctx.intr(I::StringIteratorP)).into())
}

impl StringIter {
    fn step(&self) -> Option<Value> {
        let i = self.index.get();
        if i >= self.s.len() {
            return None;
        }
        let n = self.s.code_point_at(i).1;
        self.index.set(i + n);
        Some(self.s.substring(i, i + n).into())
    }
}

fn iterator_next(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let Some(it) = this.as_object().and_then(|o| o.host::<StringIter>()) else {
        return Err(ctx.type_error("next method called on incompatible receiver"));
    };
    let v = it.step();
    let done = v.is_none();
    Ok(ctx.iter_result(v.unwrap_or_default(), done).into())
}

/// Like `collections::fast_step`.
pub(crate) fn fast_step(iter: &Object, next: &Value) -> Option<Option<Value>> {
    let it = iter.host::<StringIter>()?;
    Context::is_native_fn(next, iterator_next).then(|| it.step())
}
