use crate::context::*;
use crate::object::*;
use crate::*;

pub(crate) fn init(ctx: &mut Context) {
    // Placeholder prototype so that functions can be created.
    let p = Object::new(Kind::Ordinary, Some(ctx.intr(I::ObjectP)));
    ctx.realm.set_intr(I::FunctionP, &p);
}
