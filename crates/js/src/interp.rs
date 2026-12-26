//! stub
use crate::*;
impl Context {
    pub fn call(&mut self, f: &Value, this: &Value, args: &[Value]) -> JsResult<Value> {
        let _ = (f, this, args);
        todo!()
    }
    pub fn construct(&mut self, f: &Object, args: &[Value], new_target: Option<&Object>) -> JsResult<Value> {
        let _ = (f, args, new_target);
        todo!()
    }
}
