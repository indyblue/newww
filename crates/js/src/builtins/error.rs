//! `Error` and its subclasses.

use super::object::set_ignoring_proto;
use crate::context::*;
use crate::function::NativeCtor;
use crate::object::*;
use crate::shape::*;
use crate::*;
use std::rc::Rc;

pub(crate) fn init(ctx: &mut Context) {
    let (error, proto) = ctx.new_class("Error", 1, |c, a, nt| construct(c, a, nt, I::ErrorP), I::ObjectP, Some(I::ErrorP));
    ctx.def(&proto, K::name, "Error", HIDDEN);
    ctx.def(&proto, K::message, "", HIDDEN);
    ctx.method(&proto, K::toString, 0, to_string);
    ctx.accessor(&proto, K::stack, Some(get_stack), Some(set_stack), CONFIG);
    ctx.method(&error, "isError", 1, |_, _, a| {
        Ok(matches!(a.at(0), Value::Object(o) if matches!(o.kind(), Kind::Error)).into())
    });
    ctx.method(&error, "captureStackTrace", 2, capture_stack_trace);

    let list: [(&str, I, NativeCtor); 6] = [
        ("EvalError", I::EvalErrorP, |c, a, nt| construct(c, a, nt, I::EvalErrorP)),
        ("RangeError", I::RangeErrorP, |c, a, nt| construct(c, a, nt, I::RangeErrorP)),
        ("ReferenceError", I::ReferenceErrorP, |c, a, nt| construct(c, a, nt, I::ReferenceErrorP)),
        ("SyntaxError", I::SyntaxErrorP, |c, a, nt| construct(c, a, nt, I::SyntaxErrorP)),
        ("TypeError", I::TypeErrorP, |c, a, nt| construct(c, a, nt, I::TypeErrorP)),
        ("URIError", I::UriErrorP, |c, a, nt| construct(c, a, nt, I::UriErrorP)),
    ];
    let more: [(&str, I, NativeCtor); 2] = [
        ("AggregateError", I::AggregateErrorP, aggregate_ctor),
        ("SuppressedError", I::SuppressedErrorP, suppressed_ctor),
    ];
    for (name, id, f) in list.into_iter().chain(more) {
        let len = match id {
            I::AggregateErrorP => 2,
            I::SuppressedErrorP => 3,
            _ => 1,
        };
        let (ctor, proto) = ctx.new_class(name, len, f, I::ErrorP, Some(id));
        ctor.set_raw_proto(Some(error.clone()));
        ctx.def(&proto, K::name, name, HIDDEN);
        ctx.def(&proto, K::message, "", HIDDEN);
    }
}

/// Creates the error with its message and cause, but without a stack yet.
fn create(ctx: &mut Context, message: &Value, options: &Value, nt: Option<&Object>, id: I) -> JsResult<Object> {
    let proto = ctx.proto_from_ctor(nt, id)?;
    let e = Object::new(Kind::Error, Some(proto));
    if !message.is_undefined() {
        let m = ctx.to_string(message)?;
        ctx.def(&e, K::message, m, HIDDEN);
    }
    if let Value::Object(o) = options
        && ctx.has_property(o, K::cause)?
    {
        let c = ctx.get(o, K::cause)?;
        ctx.def(&e, K::cause, c, HIDDEN);
    }
    Ok(e)
}

fn construct(ctx: &mut Context, args: &[Value], nt: Option<&Object>, id: I) -> JsResult<Value> {
    let e = create(ctx, args.at(0), args.at(1), nt, id)?;
    ctx.attach_stack(&e, 0);
    Ok(e.into())
}

fn aggregate_ctor(ctx: &mut Context, args: &[Value], nt: Option<&Object>) -> JsResult<Value> {
    let e = create(ctx, args.at(1), args.at(2), nt, I::AggregateErrorP)?;
    let list = ctx.iterate_to_vec(args.at(0))?;
    let list = ctx.new_array(list);
    ctx.def(&e, K::errors, list, HIDDEN);
    ctx.attach_stack(&e, 0);
    Ok(e.into())
}

fn suppressed_ctor(ctx: &mut Context, args: &[Value], nt: Option<&Object>) -> JsResult<Value> {
    let e = create(ctx, args.at(2), &Value::Undefined, nt, I::SuppressedErrorP)?;
    fill_suppressed(ctx, &e, args.at(0), args.at(1));
    Ok(e.into())
}
fn fill_suppressed(ctx: &mut Context, e: &Object, error: &Value, suppressed: &Value) {
    ctx.def(e, "error", error.clone(), HIDDEN);
    ctx.def(e, "suppressed", suppressed.clone(), HIDDEN);
    ctx.attach_stack(e, 0);
}
/// For an error thrown while `suppressed` was already on its way.
pub(super) fn new_suppressed_error(ctx: &mut Context, error: &Value, suppressed: &Value) -> Value {
    let e = Object::new(Kind::Error, Some(ctx.intr(I::SuppressedErrorP)));
    fill_suppressed(ctx, &e, error, suppressed);
    e.into()
}

fn to_string(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let Value::Object(o) = this else {
        return Err(ctx.type_error("Error.prototype.toString called on non-object"));
    };
    let name = match ctx.get(o, K::name)? {
        Value::Undefined => JsStr::from("Error"),
        v => ctx.to_string(&v)?,
    };
    let msg = match ctx.get(o, K::message)? {
        Value::Undefined => JsStr::empty(),
        v => ctx.to_string(&v)?,
    };
    if name.is_empty() || msg.is_empty() {
        return Ok(name.concat(&msg).into());
    }
    Ok(name.concat(&JsStr::from(": ")).concat(&msg).into())
}

fn get_stack(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    match this {
        Value::Object(o) if matches!(o.kind(), Kind::Error) => {
            Ok(ctx.captured_stack(o).unwrap_or_else(JsStr::empty).into())
        }
        Value::Object(_) => Ok(Value::Undefined),
        _ => Err(ctx.type_error("Error.prototype.stack getter called on non-object")),
    }
}

fn set_stack(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    if !this.is_object() || !args.at(0).is_string() {
        return Err(ctx.type_error("Error.prototype.stack setter requires an object and a string"));
    }
    let home = ctx.intr(I::ErrorP);
    set_ignoring_proto(ctx, this, &home, K::stack, args.at(0))
}

/// V8's `Error.captureStackTrace(target, hideAbove)`.
fn capture_stack_trace(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let Value::Object(o) = args.at(0) else {
        return Err(ctx.type_error("Error.captureStackTrace called on non-object"));
    };
    let mut skip = 0;
    if let Value::Object(f) = args.at(1)
        && let Kind::Function(f) = f.kind()
        && let Some(i) = ctx.activations.iter().rev().position(|a| Rc::ptr_eq(&a.code, &f.code))
    {
        skip = i + 1;
    }
    let s = ctx.stack_string(o, skip);
    ctx.define_or_throw(o, K::stack, Desc::data(s, HIDDEN))?;
    Ok(Value::Undefined)
}
