use crate::*;

pub(crate) fn init(_ctx: &mut Context) {}

pub(crate) fn run_finalizer(_ctx: &mut Context, _registry: &Object, _held: Value) -> JsResult<()> {
    Ok(())
}
