use crate::*;

pub(crate) fn init(_ctx: &mut Context) {}

pub(crate) fn array_iterator_next(_ctx: &mut Context, _this: &Value, _args: &[Value]) -> JsResult<Value> {
    Ok(Value::Undefined)
}
