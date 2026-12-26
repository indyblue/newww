//! Error creation and stack traces.

use crate::context::*;
use crate::object::*;
use crate::shape::HIDDEN;
use crate::string::JsStr;
use crate::value::Value;
use std::fmt::Write;

impl Context {
    /// Error object with `message` and `stack`.
    pub fn new_error(&mut self, proto: I, msg: &str) -> Object {
        let proto = self.intr(proto);
        let e = Object::new(Kind::Error, Some(proto));
        self.def(&e, K::message, msg, HIDDEN);
        self.attach_stack(&e, 0);
        e
    }
    /// Sets the `stack` property: a header line, then one line per active call. `skip` drops
    /// the innermost activations.
    pub fn attach_stack(&mut self, e: &Object, skip: usize) {
        let name = self.peek_string(e, K::name).unwrap_or_else(|| JsStr::from("Error"));
        let msg = self.peek_string(e, K::message).unwrap_or_else(JsStr::empty);
        let mut s = name.to_string();
        if !msg.is_empty() {
            let _ = write!(s, ": {msg}");
        }
        self.write_stack(&mut s, skip);
        self.def(e, K::stack, s, HIDDEN);
    }
    /// `\n    at name (file:line:col)` for each active call.
    pub fn write_stack(&self, s: &mut String, skip: usize) {
        for a in self.activations.iter().rev().skip(skip).take(20) {
            let (line, col) = a.code.position(a.pc as usize);
            let file = &a.code.source.name;
            if a.code.name.is_empty() {
                let _ = write!(s, "\n    at {file}:{line}:{col}");
            } else {
                let _ = write!(s, "\n    at {} ({file}:{line}:{col})", a.code.name);
            }
        }
    }
    /// String data property found on the prototype chain, without running JS.
    fn peek_string(&self, o: &Object, k: K) -> Option<JsStr> {
        let key = k.to_key(self);
        let mut cur = Some(o.clone());
        while let Some(o) = cur {
            if let Some(Prop { slot: Slot::Value(Value::String(s)), .. }) = o.raw_get(&key) {
                return Some(s);
            }
            cur = o.raw_proto();
        }
        None
    }

    /// Multi-line description of a thrown value for logs: the stack for errors, otherwise the
    /// value itself. Never runs JS.
    pub fn describe_error(&self, v: &Value) -> String {
        match v {
            Value::Object(o) => {
                let head = match (self.peek_string(o, K::name), self.peek_string(o, K::message)) {
                    (Some(n), Some(m)) if !m.is_empty() => format!("{n}: {m}"),
                    (Some(n), _) => n.to_string(),
                    (None, Some(m)) => m.to_string(),
                    _ => format!("{v:?}"),
                };
                match self.peek_string(o, K::stack) {
                    // The message may have changed since the stack was captured.
                    Some(s) => {
                        let s = s.to_string();
                        let frames = s.find("\n    at ").map_or("", |i| &s[i..]);
                        format!("{head}{frames}")
                    }
                    None => head,
                }
            }
            Value::String(s) => s.to_string(),
            _ => format!("{v:?}"),
        }
    }

    #[cold]
    pub fn type_error(&mut self, msg: &str) -> Value {
        self.new_error(I::TypeErrorP, msg).into()
    }
    #[cold]
    pub fn range_error(&mut self, msg: &str) -> Value {
        self.new_error(I::RangeErrorP, msg).into()
    }
    #[cold]
    pub fn syntax_error(&mut self, msg: &str) -> Value {
        self.new_error(I::SyntaxErrorP, msg).into()
    }
    #[cold]
    pub fn reference_error(&mut self, msg: &str) -> Value {
        self.new_error(I::ReferenceErrorP, msg).into()
    }
    #[cold]
    pub fn error(&mut self, msg: &str) -> Value {
        self.new_error(I::ErrorP, msg).into()
    }
}
