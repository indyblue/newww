//! stub
use crate::heap::Tracer;
use crate::*;
#[derive(Default)]
pub struct PromiseData {}
impl PromiseData {
    pub(crate) fn trace(&self, _t: &mut Tracer) {}
}
pub(crate) fn init(_ctx: &mut Context) {}
