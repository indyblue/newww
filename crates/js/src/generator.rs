//! stub
use crate::heap::Tracer;
pub struct GeneratorData {}
impl GeneratorData {
    pub(crate) fn trace(&self, _t: &mut Tracer) {}
    pub(crate) fn clear(&self) {}
}
