use crate::*;

pub(super) fn from_async(ctx: &mut Context, _: &Value, _: &[Value]) -> JsResult<Value> {
    Err(ctx.type_error("Array.fromAsync is not available yet"))
}
