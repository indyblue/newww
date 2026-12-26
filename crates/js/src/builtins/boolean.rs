//! Boolean.

use crate::*;

fn boolean_ctor(ctx: &mut Context, args: &[Value], nt: Option<&Object>) -> JsResult<Value> {
    let b = args.at(0).truthy();
    if nt.is_none() {
        return Ok(b.into());
    }
    let proto = ctx.proto_from_ctor(nt, I::BooleanP)?;
    Ok(Object::new(Kind::Boolean(b), Some(proto)).into())
}
fn this_boolean(ctx: &mut Context, this: &Value) -> JsResult<bool> {
    match this {
        Value::Bool(b) => return Ok(b.get()),
        Value::Object(o) => {
            if let Kind::Boolean(b) = o.kind() {
                return Ok(*b);
            }
        }
        _ => {}
    }
    Err(ctx.type_error("Boolean.prototype method called on incompatible receiver"))
}

pub(crate) fn init(ctx: &mut Context) {
    // The prototype is itself a Boolean object.
    let p = Object::new(Kind::Boolean(false), Some(ctx.intr(I::ObjectP)));
    ctx.realm.set_intr(I::BooleanP, &p);
    let ctor = ctx.new_ctor("Boolean", 1, boolean_ctor);
    ctx.link_class(&ctor, &p);
    ctx.def(&ctx.global(), "Boolean", ctor, HIDDEN);
    ctx.methods(
        &p,
        &[
            ("toString", 0, |c, t, _| Ok(if this_boolean(c, t)? { "true" } else { "false" }.into())),
            ("valueOf", 0, |c, t, _| Ok(this_boolean(c, t)?.into())),
        ],
    );
}
