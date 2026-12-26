//! Error creation and stack traces.

use crate::atom::{Atom, PropKey};
use crate::bytecode::FunctionCode;
use crate::context::*;
use crate::object::*;
use crate::shape::HIDDEN;
use crate::string::JsStr;
use crate::value::Value;
use std::fmt::Write;
use std::rc::Rc;

fn write_calls<'a>(s: &mut String, calls: impl Iterator<Item = (&'a Rc<FunctionCode>, usize)>) {
    for (code, pc) in calls {
        let (line, col) = code.position(pc);
        let file = &code.source.name;
        if code.name.is_empty() {
            let _ = write!(s, "\n    at {file}:{line}:{col}");
        } else {
            let _ = write!(s, "\n    at {} ({file}:{line}:{col})", code.name);
        }
    }
}

thread_local! {
    /// Private name holding the captured stack of an error.
    static STACK: PropKey = Atom::new_private(&JsStr::from("stack")).into();
}
fn stack_key() -> PropKey {
    STACK.with(|k| k.clone())
}

/// A stack that nobody has asked for yet. Most never are, and writing one out takes a while.
struct Trace {
    /// `name: message`
    head: String,
    calls: Vec<(Rc<FunctionCode>, usize)>,
}
impl Host for Trace {}

const MAX_CALLS: usize = 20;

impl Context {
    /// Error object with `message` and a captured stack.
    pub fn new_error(&mut self, proto: I, msg: &str) -> Object {
        let proto = self.intr(proto);
        let e = Object::new(Kind::Error, Some(proto));
        self.def(&e, K::message, msg, HIDDEN);
        self.attach_stack(&e, 0);
        e
    }
    /// Captures the stack of a new error, for the `Error.prototype.stack` getter. `skip` drops
    /// the innermost activations.
    pub fn attach_stack(&mut self, e: &Object, skip: usize) {
        let calls = self.active_calls().skip(skip).take(MAX_CALLS).map(|(code, pc)| (code.clone(), pc)).collect();
        let trace = Object::new_host(Trace { head: self.stack_head(e), calls }, None);
        e.raw_put(&stack_key(), Slot::Value(trace.into()), 0);
    }
    /// What `attach_stack` captured.
    pub(crate) fn captured_stack(&self, e: &Object) -> Option<JsStr> {
        match e.raw_get(&stack_key())?.slot {
            Slot::Value(Value::String(s)) => Some(s),
            Slot::Value(Value::Object(o)) => {
                let t = o.host::<Trace>()?;
                let mut s = t.head.clone();
                write_calls(&mut s, t.calls.iter().map(|(code, pc)| (code, *pc)));
                self.charge(s.len());
                let s = JsStr::from(s);
                e.raw_put(&stack_key(), Slot::Value(s.clone().into()), 0);
                Some(s)
            }
            _ => None,
        }
    }
    /// A header line, then one line per active call.
    pub(crate) fn stack_string(&self, e: &Object, skip: usize) -> JsStr {
        let mut s = self.stack_head(e);
        self.write_stack(&mut s, skip);
        s.into()
    }
    fn stack_head(&self, e: &Object) -> String {
        let name = self.peek_string(e, K::name).unwrap_or_else(|| JsStr::from("Error"));
        let msg = self.peek_string(e, K::message).unwrap_or_else(JsStr::empty);
        let mut s = name.to_string();
        if !msg.is_empty() {
            let _ = write!(s, ": {msg}");
        }
        self.charge(s.len());
        s
    }
    /// `\n    at name (file:line:col)` for each active call.
    pub fn write_stack(&self, s: &mut String, skip: usize) {
        write_calls(s, self.active_calls().skip(skip).take(MAX_CALLS));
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
                match self.peek_string(o, K::stack).or_else(|| self.captured_stack(o)) {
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

    /// A syntax error whose stack starts at `place`, in the source that does not parse.
    pub(crate) fn syntax_error_at(&mut self, msg: &str, place: &str) -> Value {
        let e = self.new_error(I::SyntaxErrorP, msg);
        let mut s = format!("SyntaxError: {msg}\n    at {place}");
        self.write_stack(&mut s, 0);
        e.raw_put(&stack_key(), Slot::Value(JsStr::from(s).into()), 0);
        e.into()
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
