//! RegExp, its symbol-keyed methods and the legacy static properties.

use super::string::{Substitution, is_regexp};
use crate::function::NativeFn;
use crate::object::RegExpData;
use crate::shape::Shape;
use crate::*;
use nw_regexp::{ExecError, Input, Regex};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use thin_vec::{ThinVec, thin_vec};

/// Start and end of each group, group 0 being the whole match.
type Captures = Vec<Option<(usize, usize)>>;

const FLAGS: [(K, u8, NativeFn); 8] = [
    (K::hasIndices, b'd', |c, t, _| flag(c, t, b'd')),
    (K::global, b'g', |c, t, _| flag(c, t, b'g')),
    (K::ignoreCase, b'i', |c, t, _| flag(c, t, b'i')),
    (K::multiline, b'm', |c, t, _| flag(c, t, b'm')),
    (K::dotAll, b's', |c, t, _| flag(c, t, b's')),
    (K::unicode, b'u', |c, t, _| flag(c, t, b'u')),
    (K::unicodeSets, b'v', |c, t, _| flag(c, t, b'v')),
    (K::sticky, b'y', |c, t, _| flag(c, t, b'y')),
];

/// What `RegExp.$1`, `RegExp.lastMatch` and friends report.
pub(crate) struct RegExpStatics {
    /// `RegExp.input`, which scripts can also assign.
    input: JsStr,
    string: JsStr,
    captures: Captures,
}
impl Default for RegExpStatics {
    fn default() -> Self {
        RegExpStatics { input: JsStr::empty(), string: JsStr::empty(), captures: Vec::new() }
    }
}

pub(crate) fn init(ctx: &mut Context) {
    let (ctor, proto) = ctx.new_class("RegExp", 2, regexp_ctor, I::ObjectP, Some(I::RegExpP));
    ctx.realm.set_intr(I::RegExp, &ctor);
    ctx.getter(&ctor, Sym::Species, species);
    ctx.method(&ctor, "escape", 1, escape);
    let exec = ctx.method(&proto, K::exec, 1, exec);
    ctx.realm.set_intr(I::RegExpExec, &exec);
    ctx.methods(&proto, &[("compile", 2, compile_method), ("test", 1, test), ("toString", 0, to_string)]);
    ctx.getter(&proto, K::flags, flags);
    ctx.getter(&proto, K::source, source);
    for (key, _, get) in FLAGS {
        ctx.getter(&proto, key, get);
    }
    ctx.method(&proto, Sym::Match, 1, match_);
    ctx.method(&proto, Sym::MatchAll, 1, match_all);
    ctx.method(&proto, Sym::Replace, 2, replace);
    ctx.method(&proto, Sym::Search, 1, search);
    ctx.method(&proto, Sym::Split, 2, split);

    for name in ["input", "$_"] {
        ctx.accessor(&ctor, name, Some(static_input), Some(set_static_input), CONFIG);
    }
    let statics: [(&str, &str, NativeFn); 4] = [
        ("lastMatch", "$&", |c, t, _| static_text(c, t, |s| s.captures.first().copied().flatten())),
        ("lastParen", "$+", |c, t, _| static_text(c, t, |s| s.captures.get(1..)?.last().copied().flatten())),
        ("leftContext", "$`", |c, t, _| static_text(c, t, |s| Some((0, s.captures.first()?.as_ref()?.0)))),
        ("rightContext", "$'", |c, t, _| {
            static_text(c, t, |s| Some((s.captures.first()?.as_ref()?.1, s.string.len())))
        }),
    ];
    for (name, short, get) in statics {
        ctx.getter(&ctor, name, get);
        ctx.getter(&ctor, short, get);
    }
    let groups: [NativeFn; 9] = [
        static_group::<1>,
        static_group::<2>,
        static_group::<3>,
        static_group::<4>,
        static_group::<5>,
        static_group::<6>,
        static_group::<7>,
        static_group::<8>,
        static_group::<9>,
    ];
    for (i, get) in groups.into_iter().enumerate() {
        ctx.getter(&ctor, format!("${}", i + 1).as_str(), get);
    }

    let it = Object::new(Kind::Ordinary, Some(ctx.intr(I::IteratorP)));
    ctx.realm.set_intr(I::RegExpStringIteratorP, &it);
    ctx.method(&it, K::next, 0, iterator_next);
    ctx.def(&it, Sym::ToStringTag, "RegExp String Iterator", CONFIG);
}

// ---------------------------------------------------------------- creation

fn species(_: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    Ok(this.clone())
}

fn has(flags: &JsStr, f: u8) -> bool {
    matches!(flags.flat(), Flat::Latin1(b) if b.contains(&f))
}
fn is_unicode(flags: &JsStr) -> bool {
    has(flags, b'u') || has(flags, b'v')
}

/// Compiles a pattern, reusing recent programs.
fn compile(ctx: &mut Context, source: &JsStr, flags: &JsStr) -> JsResult<Rc<Regex>> {
    type Entry = Option<(JsStr, JsStr, Rc<Regex>)>;
    thread_local! {
        static CACHE: RefCell<[Entry; 64]> = const { RefCell::new([const { None }; 64]) };
    }
    let slot = (source.hash() ^ flags.hash().rotate_left(3)) as usize % 64;
    let hit = CACHE.with_borrow(|c| match &c[slot] {
        Some((s, f, r)) if s == source && f == flags => Some(r.clone()),
        _ => None,
    });
    if let Some(r) = hit {
        return Ok(r);
    }
    match Regex::compile(&source.units(), &flags.to_string()) {
        Ok(r) => {
            let r = Rc::new(r);
            CACHE.with_borrow_mut(|c| c[slot] = Some((source.clone(), flags.clone(), r.clone())));
            Ok(r)
        }
        Err(e) => Err(ctx.syntax_error(&format!("Invalid regular expression: /{source}/{flags}: {}", e.message))),
    }
}

fn alloc(source: &JsStr, flags: &JsStr, program: Rc<Regex>, legacy: Option<Rc<Realm>>, proto: Object) -> Object {
    thread_local! {
        static SHAPE: Rc<Shape> = {
            let mut s = Shape::root();
            Shape::add(&mut s, &Atom::from("lastIndex"), WRITABLE);
            s
        };
    }
    let data = RegExpData {
        source: RefCell::new(source.clone()),
        flags: RefCell::new(flags.clone()),
        program: RefCell::new(program),
        legacy,
    };
    Object::with_layout(
        Kind::RegExp(Box::new(data)),
        Some(proto),
        SHAPE.with(|s| s.clone()),
        thin_vec![Slot::Value(Value::int(0))],
        ThinVec::new(),
    )
}

/// The value of a regular expression literal.
pub(crate) fn new_regexp(ctx: &Context, source: &JsStr, flags: &JsStr, program: Rc<Regex>) -> Object {
    alloc(source, flags, program, Some(ctx.realm.clone()), ctx.intr(I::RegExpP))
}

/// RegExpCreate.
pub(super) fn create(ctx: &mut Context, source: &JsStr, flags: &JsStr) -> JsResult<Object> {
    let program = compile(ctx, source, flags)?;
    Ok(new_regexp(ctx, source, flags, program))
}

fn string_or_empty(ctx: &mut Context, v: &Value) -> JsResult<JsStr> {
    if v.is_undefined() { Ok(JsStr::empty()) } else { ctx.to_string(v) }
}

fn regexp_ctor(ctx: &mut Context, args: &[Value], nt: Option<&Object>) -> JsResult<Value> {
    let (pattern, flags) = (args.at(0), args.at(1));
    let like = is_regexp(ctx, pattern)?;
    let ctor = ctx.intr(I::RegExp);
    if nt.is_none() && like && flags.is_undefined() {
        let c = ctx.get_v(pattern, K::constructor)?;
        if c.as_object() == Some(&ctor) {
            return Ok(pattern.clone());
        }
    }
    let (p, f) = match pattern {
        Value::Object(o) if let Kind::RegExp(d) = o.kind() => {
            let f = if flags.is_undefined() { d.flags.borrow().clone().into() } else { flags.clone() };
            (d.source.borrow().clone().into(), f)
        }
        Value::Object(o) if like => {
            let p = ctx.get(o, K::source)?;
            (p, if flags.is_undefined() { ctx.get(o, K::flags)? } else { flags.clone() })
        }
        _ => (pattern.clone(), flags.clone()),
    };
    let proto = ctx.proto_from_ctor(nt, I::RegExpP)?;
    let source = string_or_empty(ctx, &p)?;
    let flags = string_or_empty(ctx, &f)?;
    let program = compile(ctx, &source, &flags)?;
    let legacy = nt.is_none_or(|n| *n == ctor).then(|| ctx.realm.clone());
    Ok(alloc(&source, &flags, program, legacy, proto).into())
}

/// `this` as a genuine regular expression.
fn this_regexp<'a>(ctx: &mut Context, this: &'a Value) -> JsResult<(&'a Object, &'a RegExpData)> {
    if let Value::Object(o) = this
        && let Kind::RegExp(d) = o.kind()
    {
        return Ok((o, d));
    }
    Err(ctx.type_error("Receiver is not a RegExp"))
}
fn this_object<'a>(ctx: &mut Context, this: &'a Value) -> JsResult<&'a Object> {
    match this {
        Value::Object(o) => Ok(o),
        _ => Err(ctx.type_error("RegExp method called on a non-object")),
    }
}

fn compile_method(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let (o, d) = this_regexp(ctx, this)?;
    if !d.legacy.as_ref().is_some_and(|r| Rc::ptr_eq(r, &ctx.realm)) {
        return Err(ctx.type_error("compile called on a RegExp from another realm or class"));
    }
    let (pattern, flags) = (args.at(0), args.at(1));
    let (source, flags) = match pattern {
        Value::Object(p) if let Kind::RegExp(p) = p.kind() => {
            if !flags.is_undefined() {
                return Err(ctx.type_error("flags must be undefined when the pattern is a RegExp"));
            }
            (p.source.borrow().clone(), p.flags.borrow().clone())
        }
        _ => (string_or_empty(ctx, pattern)?, string_or_empty(ctx, flags)?),
    };
    let program = compile(ctx, &source, &flags)?;
    d.source.replace(source);
    d.flags.replace(flags);
    d.program.replace(program);
    set_last_index(ctx, o, 0)?;
    Ok(this.clone())
}

// ---------------------------------------------------------------- matching

/// `lastIndex` of a genuine RegExp: always its first slot, as it cannot be deleted.
fn last_index(o: &Object) -> Value {
    match &o.0.d.borrow().slots[0] {
        Slot::Value(v) => v.clone(),
        _ => Value::Undefined,
    }
}
fn set_last_index(ctx: &mut Context, o: &Object, i: usize) -> JsResult<()> {
    let mut d = o.0.d.borrow_mut();
    if d.shape.flags(0) & WRITABLE == 0 {
        drop(d);
        return Err(ctx.type_error("Cannot assign to read only property 'lastIndex' of object"));
    }
    let old = std::mem::replace(&mut d.slots[0], Slot::Value(Value::from(i)));
    drop(d);
    drop(old);
    Ok(())
}

fn run(ctx: &mut Context, program: &Regex, s: &JsStr, at: usize) -> JsResult<Option<Captures>> {
    let input = match s.flat() {
        Flat::Latin1(b) => Input::Latin1(b),
        Flat::Utf16(u) => Input::Utf16(u),
    };
    ctx.poll()?;
    let interrupt = ctx.interrupt.clone();
    match program.exec(input, at, &mut || interrupt.as_ref().is_some_and(|f| f())) {
        Ok(m) => Ok(m),
        Err(ExecError::Interrupted) => {
            ctx.terminated = true;
            Err(ctx.error("interrupted"))
        }
        Err(ExecError::OutOfMemory) => Err(ctx.range_error("Regular expression too large")),
    }
}

/// Remembers a match for the legacy static properties.
fn record(ctx: &Context, s: &JsStr, captures: Captures) {
    *ctx.realm.regexp_statics.borrow_mut() =
        RegExpStatics { input: s.clone(), string: s.clone(), captures };
}

/// RegExpBuiltinExec without building the result object.
fn exec_raw(ctx: &mut Context, o: &Object, d: &RegExpData, s: &JsStr) -> JsResult<Option<Captures>> {
    let li = last_index(o);
    let mut at = ctx.to_length(&li)? as usize;
    // Conversion can run code that recompiles this very object.
    let flags = d.flags.borrow().clone();
    let program = d.program.borrow().clone();
    let stateful = has(&flags, b'g') || has(&flags, b'y');
    if !stateful {
        at = 0;
    }
    let m = if at > s.len() { None } else { run(ctx, &program, s, at)? };
    if stateful {
        set_last_index(ctx, o, m.as_ref().map_or(0, |m| end_of(m)))?;
    }
    Ok(m)
}

fn whole(m: &Captures) -> (usize, usize) {
    m.first().copied().flatten().unwrap_or((0, 0))
}
fn end_of(m: &Captures) -> usize {
    whole(m).1
}

fn capture(s: &JsStr, c: Option<(usize, usize)>) -> Value {
    c.map(|(a, b)| s.substring(a, b)).into()
}

/// The `groups` object, or undefined when the pattern has no named groups.
fn groups_object(ctx: &mut Context, program: &Regex, value: impl Fn(&mut Context, u32) -> Value) -> Value {
    if program.group_names().is_empty() {
        return Value::Undefined;
    }
    let o = ctx.new_object_with_proto(None);
    for (name, i) in program.group_names() {
        let key = PropKey::from(&**name);
        let v = value(ctx, *i);
        // Of groups sharing a name at most one takes part in a match.
        if !v.is_undefined() || o.raw_get(&key).is_none() {
            o.raw_put(&key, Slot::Value(v), ALL);
        }
    }
    o.into()
}

fn match_object(ctx: &mut Context, d: &RegExpData, s: &JsStr, m: &Captures) -> Object {
    thread_local! {
        static SHAPES: [Rc<Shape>; 2] = {
            let mut s = Shape::root();
            for k in ["index", "input", "groups"] {
                Shape::add(&mut s, &Atom::from(k), ALL);
            }
            let mut t = s.clone();
            Shape::add(&mut t, &Atom::from("indices"), ALL);
            [s, t]
        };
    }
    let program = d.program.borrow().clone();
    let elems = m.iter().map(|&c| capture(s, c)).collect::<ThinVec<_>>();
    let groups = groups_object(ctx, &program, |_, i| elems[i as usize].clone());
    let mut slots = thin_vec![
        Slot::Value(whole(m).0.into()),
        Slot::Value(s.into()),
        Slot::Value(groups),
    ];
    let indices = has(&d.flags.borrow(), b'd');
    if indices {
        let pairs = m
            .iter()
            .map(|c| match c {
                Some((a, b)) => ctx.array_of(thin_vec![(*a).into(), (*b).into()]).into(),
                None => Value::Undefined,
            })
            .collect::<ThinVec<Value>>();
        let groups = groups_object(ctx, &program, |_, i| pairs[i as usize].clone());
        let a = ctx.array_of(pairs);
        ctx.def(&a, K::groups, groups, ALL);
        slots.push(Slot::Value(a.into()));
    }
    let a = ctx.array_of(elems);
    let mut d = a.0.d.borrow_mut();
    d.shape = SHAPES.with(|s| s[indices as usize].clone());
    d.slots = slots;
    drop(d);
    a
}

fn exec(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let (o, d) = this_regexp(ctx, this)?;
    let s = ctx.to_string(args.at(0))?;
    let Some(m) = exec_raw(ctx, o, d, &s)? else { return Ok(Value::Null) };
    let r = match_object(ctx, d, &s, &m);
    record(ctx, &s, m);
    Ok(r.into())
}

/// Outcome of RegExpExec: raw captures when nothing overrides `exec`.
enum Found {
    Raw(Captures),
    Object(Object),
}

/// RegExpExec, postponing the result object.
fn exec_lazy(ctx: &mut Context, r: &Object, s: &JsStr) -> JsResult<Option<Found>> {
    let f = ctx.get(r, K::exec)?;
    if let Kind::RegExp(d) = r.kind()
        && (Context::is_native_fn(&f, exec) || !f.is_callable())
    {
        return Ok(exec_raw(ctx, r, d, s)?.map(Found::Raw));
    }
    if !f.is_callable() {
        return Err(ctx.type_error("Receiver is not a RegExp"));
    }
    match ctx.call(&f, &r.into(), &[s.into()])? {
        Value::Null => Ok(None),
        Value::Object(o) => Ok(Some(Found::Object(o))),
        _ => Err(ctx.type_error("exec must return an object or null")),
    }
}

/// RegExpExec.
fn exec_abstract(ctx: &mut Context, r: &Object, s: &JsStr) -> JsResult<Option<Object>> {
    Ok(match (exec_lazy(ctx, r, s)?, r.kind()) {
        (Some(Found::Raw(m)), Kind::RegExp(d)) => {
            let o = match_object(ctx, d, s, &m);
            record(ctx, s, m);
            Some(o)
        }
        (Some(Found::Object(o)), _) => Some(o),
        _ => None,
    })
}

fn test(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let r = this_object(ctx, this)?;
    let s = ctx.to_string(args.at(0))?;
    let m = exec_lazy(ctx, r, &s)?;
    let found = m.is_some();
    if let Some(Found::Raw(m)) = m {
        record(ctx, &s, m);
    }
    Ok(found.into())
}

/// AdvanceStringIndex.
fn advance(s: &JsStr, i: usize, unicode: bool) -> usize {
    if unicode && i < s.len() { i + s.code_point_at(i).1 } else { i + 1 }
}

/// Moves `lastIndex` past an empty match.
fn bump_last_index(ctx: &mut Context, r: &Object, s: &JsStr, unicode: bool) -> JsResult<()> {
    let li = ctx.get(r, K::lastIndex)?;
    let li = ctx.to_length(&li)? as usize;
    ctx.put(r, K::lastIndex, advance(s, li, unicode))
}

/// The data of a RegExp whose behaviour nobody has overridden, so that the symbol-keyed
/// methods can skip unobservable steps.
fn pristine<'a>(ctx: &Context, o: &'a Object) -> Option<&'a RegExpData> {
    let Kind::RegExp(data) = o.kind() else { return None };
    let p = ctx.intr(I::RegExpP);
    {
        let d = o.0.d.borrow();
        if d.shape.props.len() != 1
            || d.shape.flags(0) & WRITABLE == 0
            || !matches!(d.slots[0], Slot::Value(Value::Int(0..)))
            || d.proto.as_ref() != Some(&p)
        {
            return None;
        }
    }
    let d = p.0.d.borrow();
    let slot = |k: K| d.shape.find(ctx.atom(k)).map(|i| &d.slots[i]);
    let getter = |k: K, f: NativeFn| match slot(k) {
        Some(Slot::Accessor(a)) => {
            a.get.as_ref().is_some_and(|g| matches!(g.kind(), Kind::Native(n) if n.is(f)))
        }
        _ => false,
    };
    let ok = matches!(slot(K::exec), Some(Slot::Value(v)) if Context::is_native_fn(v, exec))
        && getter(K::flags, flags)
        && FLAGS.iter().all(|&(k, _, f)| getter(k, f));
    ok.then_some(data)
}

/// Whether SpeciesConstructor would pick `%RegExp%` for a pristine RegExp.
fn default_species(ctx: &Context) -> bool {
    let (p, c) = (ctx.intr(I::RegExpP), ctx.intr(I::RegExp));
    let same = matches!(p.raw_get(&K::constructor.to_key(ctx)),
        Some(Prop { slot: Slot::Value(Value::Object(o)), .. }) if o == c);
    same && matches!(c.raw_get(&Sym::Species.to_key(ctx)), Some(Prop { slot: Slot::Accessor(a), .. })
        if a.get.as_ref().is_some_and(|g| matches!(g.kind(), Kind::Native(n) if n.is(species))))
}

/// Calls `f` for each match of a pristine `g` RegExp (or the first match otherwise), with the
/// same effect on `lastIndex` as the generic algorithms.
fn each_match(
    ctx: &mut Context,
    o: &Object,
    d: &RegExpData,
    s: &JsStr,
    mut f: impl FnMut(&mut Context, &Captures) -> JsResult<()>,
) -> JsResult<()> {
    let flags = d.flags.borrow().clone();
    if !has(&flags, b'g') {
        if let Some(m) = exec_raw(ctx, o, d, s)? {
            f(ctx, &m)?;
            record(ctx, s, m);
        }
        return Ok(());
    }
    let program = d.program.borrow().clone();
    let unicode = is_unicode(&flags);
    set_last_index(ctx, o, 0)?;
    let mut at = 0;
    let mut last = None;
    while at <= s.len() {
        let Some(m) = run(ctx, &program, s, at)? else { break };
        f(ctx, &m)?;
        let (a, b) = whole(&m);
        at = if a == b { advance(s, b, unicode) } else { b };
        last = Some(m);
    }
    if let Some(m) = last {
        record(ctx, s, m);
    }
    Ok(())
}

// ---------------------------------------------------------------- symbol-keyed methods

fn match_(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let r = this_object(ctx, this)?;
    let s = ctx.to_string(args.at(0))?;
    if let Some(d) = pristine(ctx, r)
        && has(&d.flags.borrow(), b'g')
    {
        let mut out: Vec<Value> = Vec::new();
        each_match(ctx, r, d, &s, |_, m| {
            out.push(capture(&s, m[0]));
            Ok(())
        })?;
        return Ok(if out.is_empty() { Value::Null } else { ctx.new_array(out).into() });
    }
    let flags = ctx.get(r, K::flags)?;
    let flags = ctx.to_string(&flags)?;
    if !has(&flags, b'g') {
        return Ok(exec_abstract(ctx, r, &s)?.map_or(Value::Null, Value::Object));
    }
    let unicode = is_unicode(&flags);
    ctx.put(r, K::lastIndex, 0)?;
    let mut out: Vec<Value> = Vec::new();
    while let Some(m) = exec_abstract(ctx, r, &s)? {
        let v = ctx.get(&m, 0u32)?;
        let v = ctx.to_string(&v)?;
        if v.is_empty() {
            bump_last_index(ctx, r, &s, unicode)?;
        }
        out.push(v.into());
    }
    Ok(if out.is_empty() { Value::Null } else { ctx.new_array(out).into() })
}

fn match_all(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let r = this_object(ctx, this)?;
    let s = ctx.to_string(args.at(0))?;
    let c = ctx.species_ctor(r, &ctx.intr(I::RegExp))?;
    let flags = ctx.get(r, K::flags)?;
    let flags = ctx.to_string(&flags)?;
    let matcher = ctx.construct(&c, &[r.into(), (&flags).into()], None)?;
    let matcher = this_object(ctx, &matcher)?.clone();
    let li = ctx.get(r, K::lastIndex)?;
    let li = ctx.to_length(&li)?;
    ctx.put(&matcher, K::lastIndex, li)?;
    let it = MatchIter {
        matcher: RefCell::new(Some(matcher)),
        s,
        global: has(&flags, b'g'),
        unicode: is_unicode(&flags),
        done: Cell::new(false),
    };
    Ok(ctx.new_host(it, ctx.intr(I::RegExpStringIteratorP)).into())
}

fn search(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let r = this_object(ctx, this)?;
    let s = ctx.to_string(args.at(0))?;
    let previous = ctx.get(r, K::lastIndex)?;
    if !previous.same_value(&Value::int(0)) {
        ctx.put(r, K::lastIndex, 0)?;
    }
    let m = exec_lazy(ctx, r, &s)?;
    let current = ctx.get(r, K::lastIndex)?;
    if !current.same_value(&previous) {
        ctx.put(r, K::lastIndex, previous)?;
    }
    match m {
        None => Ok(Value::int(-1)),
        Some(Found::Raw(m)) => {
            let i = whole(&m).0;
            record(ctx, &s, m);
            Ok(i.into())
        }
        Some(Found::Object(m)) => ctx.get(&m, K::index),
    }
}

fn replace(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let r = this_object(ctx, this)?;
    let s = ctx.to_string(args.at(0))?;
    let with = args.at(1);
    let template = if with.is_callable() { None } else { Some(ctx.to_string(with)?) };
    if let Some(d) = pristine(ctx, r) {
        return replace_fast(ctx, r, d, &s, with, template.as_ref());
    }
    let flags = ctx.get(r, K::flags)?;
    let flags = ctx.to_string(&flags)?;
    let global = has(&flags, b'g');
    if global {
        ctx.put(r, K::lastIndex, 0)?;
    }
    let unicode = is_unicode(&flags);
    let mut results = Vec::new();
    while let Some(m) = exec_abstract(ctx, r, &s)? {
        results.push(m.clone());
        if !global {
            break;
        }
        let v = ctx.get(&m, 0u32)?;
        if ctx.to_string(&v)?.is_empty() {
            bump_last_index(ctx, r, &s, unicode)?;
        }
    }
    let mut out = StrBuilder::new();
    let mut end = 0;
    for m in results {
        let n = ctx.length_of(&m)? as usize;
        let v = ctx.get(&m, 0u32)?;
        let matched = ctx.to_string(&v)?;
        let v = ctx.get(&m, K::index)?;
        let pos = ctx.to_integer(&v)?.clamp(0.0, s.len() as f64) as usize;
        let mut captures = Vec::new();
        for i in 1..n {
            ctx.poll()?;
            let v = ctx.get(&m, i)?;
            captures.push(if v.is_undefined() { v } else { ctx.to_string(&v)?.into() });
        }
        let groups = ctx.get(&m, K::groups)?;
        let mut piece = StrBuilder::new();
        match &template {
            None => {
                let mut args = vec![(&matched).into()];
                args.append(&mut captures);
                args.extend([pos.into(), (&s).into()]);
                if !groups.is_undefined() {
                    args.push(groups);
                }
                let v = ctx.call(with, &Value::Undefined, &args)?;
                piece.push(&ctx.to_string(&v)?);
            }
            Some(t) => {
                let groups = if groups.is_undefined() { None } else { Some(ctx.to_object(&groups)?) };
                let m = Substitution {
                    string: &s,
                    matched: Some(&matched),
                    start: pos,
                    end: pos + matched.len(),
                    captures: &captures,
                    groups: groups.as_ref(),
                };
                m.expand(ctx, t, &mut piece)?;
            }
        }
        if pos >= end {
            out.push_range(&s, end, pos);
            out.push(&piece.finish());
            end = pos + matched.len();
        }
        ctx.check_string_len(out.len())?;
        ctx.poll()?;
    }
    finish_replace(ctx, &s, end, out)
}

fn finish_replace(ctx: &mut Context, s: &JsStr, end: usize, mut out: StrBuilder) -> JsResult<Value> {
    out.push_range(s, end, s.len());
    ctx.finish_string(out)
}

fn replace_fast(
    ctx: &mut Context,
    r: &Object,
    d: &RegExpData,
    s: &JsStr,
    with: &Value,
    template: Option<&JsStr>,
) -> JsResult<Value> {
    let mut out = StrBuilder::new();
    let mut end = 0;
    if let Some(t) = template
        && t.index_of(&JsStr::from_unit(36), 0).is_none()
    {
        each_match(ctx, r, d, s, |ctx, m| {
            let (a, b) = whole(m);
            out.push_range(s, end, a);
            out.push(t);
            end = b;
            ctx.check_string_len(out.len())
        })?;
        return if end == 0 && out.is_empty() { Ok(s.into()) } else { finish_replace(ctx, s, end, out) };
    }
    let program = d.program.borrow().clone();
    let mut matches: Vec<Captures> = Vec::new();
    each_match(ctx, r, d, s, |_, m| {
        matches.push(m.clone());
        Ok(())
    })?;
    if matches.is_empty() {
        return Ok(s.into());
    }
    for m in &matches {
        let (a, b) = whole(m);
        out.push_range(s, end, a);
        end = b;
        let captures = || m[1..].iter().map(|&c| capture(s, c));
        let groups = groups_object(ctx, &program, |_, i| capture(s, m[i as usize]));
        match template {
            None => {
                let mut args = Vec::with_capacity(m.len() + 3);
                args.push(capture(s, m[0]));
                args.extend(captures());
                args.extend([a.into(), s.into()]);
                if !groups.is_undefined() {
                    args.push(groups);
                }
                let v = ctx.call(with, &Value::Undefined, &args)?;
                out.push(&ctx.to_string(&v)?);
            }
            Some(t) => {
                let captures = captures().collect::<Vec<_>>();
                let m = Substitution {
                    string: s,
                    matched: None,
                    start: a,
                    end: b,
                    captures: &captures,
                    groups: groups.as_object(),
                };
                m.expand(ctx, t, &mut out)?;
            }
        }
        ctx.check_string_len(out.len())?;
        ctx.poll()?;
    }
    finish_replace(ctx, s, end, out)
}

fn split(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let r = this_object(ctx, this)?;
    let s = ctx.to_string(args.at(0))?;
    let limit = args.at(1);
    let to_limit = |ctx: &mut Context| if limit.is_undefined() { Ok(u32::MAX) } else { ctx.to_u32(limit) };
    if let Some(d) = pristine(ctx, r)
        && !has(&d.flags.borrow(), b'y')
        && !limit.is_object()
        && default_species(ctx)
    {
        let program = d.program.borrow().clone();
        let unicode = is_unicode(&d.flags.borrow());
        let limit = to_limit(ctx)? as usize;
        return split_fast(ctx, &program, unicode, &s, limit);
    }
    let c = ctx.species_ctor(r, &ctx.intr(I::RegExp))?;
    let flags = ctx.get(r, K::flags)?;
    let flags = ctx.to_string(&flags)?;
    let unicode = is_unicode(&flags);
    let new_flags = if has(&flags, b'y') { flags } else { flags.concat(&JsStr::from("y")) };
    let splitter = ctx.construct(&c, &[r.into(), new_flags.into()], None)?;
    let splitter = this_object(ctx, &splitter)?.clone();
    let limit = to_limit(ctx)? as usize;
    let mut out: Vec<Value> = Vec::new();
    if limit == 0 {
        return Ok(ctx.new_array(out).into());
    }
    if s.is_empty() {
        if exec_abstract(ctx, &splitter, &s)?.is_none() {
            out.push(s.into());
        }
        return Ok(ctx.new_array(out).into());
    }
    let (mut p, mut q) = (0, 0);
    while q < s.len() {
        ctx.put(&splitter, K::lastIndex, q)?;
        let Some(m) = exec_abstract(ctx, &splitter, &s)? else {
            q = advance(&s, q, unicode);
            continue;
        };
        let e = ctx.get(&splitter, K::lastIndex)?;
        let e = (ctx.to_length(&e)? as usize).min(s.len());
        if e == p {
            q = advance(&s, q, unicode);
            continue;
        }
        out.push(s.substring(p, q).into());
        if out.len() == limit {
            return Ok(ctx.new_array(out).into());
        }
        p = e;
        for i in 1..ctx.length_of(&m)? as usize {
            ctx.poll()?;
            out.push(ctx.get(&m, i)?);
            if out.len() == limit {
                return Ok(ctx.new_array(out).into());
            }
        }
        q = p;
    }
    out.push(s.substring(p, s.len()).into());
    Ok(ctx.new_array(out).into())
}

/// Splits by searching ahead instead of trying a sticky match at every position.
fn split_fast(ctx: &mut Context, program: &Regex, unicode: bool, s: &JsStr, limit: usize) -> JsResult<Value> {
    let mut out: Vec<Value> = Vec::new();
    if limit == 0 {
        return Ok(ctx.new_array(out).into());
    }
    let mut last = None;
    let (mut p, mut q) = (0, 0);
    let size = s.len();
    if size == 0 {
        last = run(ctx, program, s, 0)?;
        if last.is_some() {
            q = usize::MAX;
        }
    }
    'search: while q < size {
        let Some(m) = run(ctx, program, s, q)? else { break };
        let (a, e) = whole(&m);
        if a >= size {
            break;
        }
        if e == p {
            q = advance(s, a, unicode);
            last = Some(m);
            continue;
        }
        out.push(s.substring(p, a).into());
        p = e;
        q = e;
        if out.len() < limit {
            for &c in &m[1..] {
                out.push(capture(s, c));
                if out.len() == limit {
                    break;
                }
            }
        }
        last = Some(m);
        if out.len() == limit {
            q = usize::MAX;
            break 'search;
        }
    }
    if q != usize::MAX {
        out.push(s.substring(p, size).into());
    }
    if let Some(m) = last {
        record(ctx, s, m);
    }
    Ok(ctx.new_array(out).into())
}

// ---------------------------------------------------------------- accessors

/// Genuine RegExp receiver of a flag or source getter; None for `RegExp.prototype` itself.
fn getter_receiver<'a>(ctx: &mut Context, this: &'a Value) -> JsResult<Option<&'a RegExpData>> {
    let o = this_object(ctx, this)?;
    match o.kind() {
        Kind::RegExp(d) => Ok(Some(d)),
        _ if *o == ctx.intr(I::RegExpP) => Ok(None),
        _ => Err(ctx.type_error("Receiver is not a RegExp")),
    }
}

fn flag(ctx: &mut Context, this: &Value, f: u8) -> JsResult<Value> {
    Ok(getter_receiver(ctx, this)?.map(|d| has(&d.flags.borrow(), f)).into())
}

fn flags(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let o = this_object(ctx, this)?;
    let mut out = String::new();
    for (key, c, _) in FLAGS {
        if ctx.get(o, key)?.truthy() {
            out.push(c as char);
        }
    }
    Ok(out.into())
}

fn source(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    Ok(match getter_receiver(ctx, this)? {
        Some(d) => escape_pattern(&d.source.borrow()),
        None => JsStr::from("(?:)"),
    }
    .into())
}

/// EscapeRegExpPattern: the pattern as it could appear between slashes.
fn escape_pattern(s: &JsStr) -> JsStr {
    if s.is_empty() {
        return JsStr::from("(?:)");
    }
    let special = |c: u16| matches!(c, 47 | 10 | 13 | 0x2028 | 0x2029);
    let units = s.units();
    if !units.iter().any(|&c| special(c)) {
        return s.clone();
    }
    let mut b = StrBuilder::new();
    let (mut escaped, mut class) = (false, false);
    for &c in units.iter() {
        let line = match c {
            10 => "n",
            13 => "r",
            0x2028 => "u2028",
            0x2029 => "u2029",
            _ => "",
        };
        if !line.is_empty() {
            if !escaped {
                b.push_unit(92);
            }
            b.push_str(line);
        } else {
            if c == 47 && !escaped && !class {
                b.push_unit(92);
            }
            b.push_unit(c);
        }
        match c {
            _ if escaped => {}
            91 => class = true,
            93 => class = false,
            _ => {}
        }
        escaped = c == 92 && !escaped;
    }
    b.finish()
}

fn to_string(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let o = this_object(ctx, this)?;
    let source = ctx.get(o, K::source)?;
    let source = ctx.to_string(&source)?;
    let flags = ctx.get(o, K::flags)?;
    let flags = ctx.to_string(&flags)?;
    let slash = JsStr::from("/");
    Ok(slash.concat(&source).concat(&slash).concat(&flags).into())
}

// ---------------------------------------------------------------- statics

fn check_static(ctx: &mut Context, this: &Value) -> JsResult<()> {
    if this.as_object() != Some(&ctx.intr(I::RegExp)) {
        return Err(ctx.type_error("RegExp static property accessed on an incompatible receiver"));
    }
    Ok(())
}
fn static_input(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    check_static(ctx, this)?;
    Ok((&ctx.realm.regexp_statics.borrow().input).into())
}
fn set_static_input(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    check_static(ctx, this)?;
    let s = ctx.to_string(args.at(0))?;
    ctx.realm.regexp_statics.borrow_mut().input = s;
    Ok(Value::Undefined)
}
fn static_text(
    ctx: &mut Context,
    this: &Value,
    range: impl Fn(&RegExpStatics) -> Option<(usize, usize)>,
) -> JsResult<Value> {
    check_static(ctx, this)?;
    let s = ctx.realm.regexp_statics.borrow();
    Ok(range(&s).map_or_else(JsStr::empty, |(a, b)| s.string.substring(a, b)).into())
}
fn static_group<const N: usize>(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    static_text(ctx, this, |s| s.captures.get(N).copied().flatten())
}

/// `RegExp.escape`.
fn escape(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let Value::String(s) = args.at(0) else {
        return Err(ctx.type_error("RegExp.escape requires a string"));
    };
    let mut b = StrBuilder::new();
    let mut i = 0;
    while i < s.len() {
        let (c, n) = s.code_point_at(i);
        let ch = char::from_u32(c);
        let hex = match ch {
            Some(ch) if i == 0 && ch.is_ascii_alphanumeric() => true,
            Some(ch) if "^$\\.*+?()[]{}|/".contains(ch) => {
                b.push_unit(92);
                false
            }
            Some('\t' | '\n' | '\x0B' | '\x0C' | '\r') => {
                b.push_unit(92);
                b.push_unit(b"tnvfr"[c as usize - 9] as u16);
                i += 1;
                continue;
            }
            Some(ch) => ",-=<>#&!%:;@~'`\"".contains(ch) || (n == 1 && convert::is_space(c as u16)),
            None => true,
        };
        if !hex {
            b.push_code_point(c);
        } else if c < 256 {
            b.push_str(&format!("\\x{c:02x}"));
        } else {
            b.push_str(&format!("\\u{c:04x}"));
        }
        i += n;
    }
    Ok(b.finish().into())
}

// ---------------------------------------------------------------- matchAll iterator

struct MatchIter {
    matcher: RefCell<Option<Object>>,
    s: JsStr,
    global: bool,
    unicode: bool,
    done: Cell<bool>,
}
impl Host for MatchIter {
    fn trace(&self, t: &mut heap::Tracer) {
        self.matcher.borrow().iter().for_each(|o| t.object(o));
    }
    fn clear(&self) {
        drop(self.matcher.take());
    }
    fn class_name(&self) -> &'static str {
        "RegExp String Iterator"
    }
}

fn iterator_next(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let Some(it) = this.as_object().and_then(|o| o.host::<MatchIter>()) else {
        return Err(ctx.type_error("next method called on incompatible receiver"));
    };
    let matcher = it.matcher.borrow().clone();
    // An error finishes the iteration too, so assume the end until there is a match.
    if let (Some(r), false) = (matcher, it.done.replace(true))
        && let Some(m) = exec_abstract(ctx, &r, &it.s)?
    {
        if it.global {
            let v = ctx.get(&m, 0u32)?;
            if ctx.to_string(&v)?.is_empty() {
                bump_last_index(ctx, &r, &it.s, it.unicode)?;
            }
            it.done.set(false);
        }
        return Ok(ctx.iter_result(m.into(), false).into());
    }
    Ok(ctx.iter_result(Value::Undefined, true).into())
}
