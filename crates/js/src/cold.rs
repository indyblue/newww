//! Instructions that work on the stack registers. They are kept out of the main loop, which is
//! faster the less there is in it.

use crate::builtins::new_dispose_scope;
use crate::bytecode::*;
use crate::context::*;
use crate::heap::VarCell;
use crate::interp::*;
use crate::object::*;
use crate::shape::*;
use crate::value::{JsType, Value};
use std::rc::Rc;
use thin_vec::ThinVec;

/// What to do after an instruction.
pub(crate) enum Flow {
    /// Continue at this instruction.
    Go(usize),
    /// Does not hold a value: only `ReturnR` returns one.
    End(End),
}

/// The stack registers in use. Popped registers own nothing.
struct Stack<'a> {
    regs: &'a mut [Value],
    len: usize,
}

impl Stack<'_> {
    fn len(&self) -> usize {
        self.len
    }
    #[inline]
    fn push(&mut self, v: Value) {
        self.regs[self.len].store(v);
        self.len += 1;
    }
    #[inline]
    fn pop(&mut self) -> Value {
        self.len -= 1;
        std::mem::take(&mut self.regs[self.len])
    }
    fn truncate(&mut self, len: usize) {
        self.regs[len..self.len].iter_mut().for_each(Value::release);
        self.len = len;
    }
    /// Removes the values from `at` on.
    fn take_from(&mut self, at: usize) -> impl ExactSizeIterator<Item = Value> {
        let end = std::mem::replace(&mut self.len, at);
        self.regs[at..end].iter_mut().map(std::mem::take)
    }
}
impl std::ops::Index<usize> for Stack<'_> {
    type Output = Value;
    fn index(&self, i: usize) -> &Value {
        &self.regs[i]
    }
}
impl std::ops::IndexMut<usize> for Stack<'_> {
    fn index_mut(&mut self, i: usize) -> &mut Value {
        &mut self.regs[i]
    }
}

impl Context {
    /// Runs one instruction, which comes before `pc`.
    #[inline(never)]
    pub(crate) fn run_stack_op(
        &mut self,
        op: Op,
        &Callee { func, closure, code, body }: &Callee,
        regs: &mut [Value],
        frame: &mut State,
        mut pc: usize,
    ) -> Flow {
        let ups = &closure.cells[..];
        let cells = &mut frame.cells;
        let len = code.first_temp as usize + body.info[pc - 1].depth as usize;
        let mut stack = Stack { regs, len };

        macro_rules! pop {
            () => {
                stack.pop()
            };
        }
        macro_rules! top {
            () => {
                top!(0)
            };
            ($n:expr) => {{
                let i = stack.len() - 1 - $n;
                &mut stack[i]
            }};
        }
        macro_rules! fail {
            ($e:expr) => {{
                self.passed = $e;
                return Flow::End(End::Throw);
            }};
        }
        // Evaluates something that may throw.
        macro_rules! ok {
            ($e:expr) => {
                match $e {
                    Ok(v) => v,
                    Err(e) => fail!(e),
                }
            };
        }
        macro_rules! throw {
            ($kind:ident, $msg:expr) => {
                fail!(self.$kind($msg))
            };
        }
        macro_rules! suspend {
            ($kind:ident, $v:expr) => {{
                self.passed = $v;
                return Flow::End(End::$kind);
            }};
        }
        match op {
            // ---------------------------------------- variables
            Op::PutCellCheck(i) | Op::PutUpCheck(i) => {
                let c = if matches!(op, Op::PutCellCheck(_)) { &cells[i as usize] } else { &ups[i as usize] };
                if c.get().is_uninit() {
                    throw!(reference_error, "Cannot access variable before initialization");
                }
                c.set(pop!());
            }
            Op::UninitCell(i) => {
                let c = &mut cells[i as usize];
                if Rc::strong_count(c) == 1 {
                    c.set(Value::Uninit);
                } else {
                    *c = VarCell::new(Value::Uninit);
                }
            }
            Op::CopyCell(i) => {
                let c = &mut cells[i as usize];
                if Rc::strong_count(c) > 1 {
                    *c = VarCell::new(c.get());
                }
            }
            Op::ParamToCell(p, c) => {
                cells[c as usize].set(std::mem::take(&mut stack[p as usize]));
            }
            Op::ThrowConst(_) => throw!(type_error, "Assignment to constant variable."),
            Op::CheckThisUninit => {
                if !pop!().is_uninit() {
                    throw!(reference_error, "Super constructor may only be called once");
                }
            }
            Op::CheckThis => {
                if top!().is_uninit() {
                    throw!(
                        reference_error,
                        "Must call super constructor in derived class before accessing 'this' or returning from derived constructor"
                    );
                }
            }
            Op::GetGlobalOrUndef(i) => {
                let v = ok!(self.get_global(&code.ics[i as usize], false));
                stack.push(v);
            }
            Op::PutGlobal(i) => {
                let v = pop!();
                ok!(self.put_global(&code.ics[i as usize], v, code.strict));
            }
            Op::InitGlobalLex(i) => {
                let v = pop!();
                self.init_global_lexical(&code.ics[i as usize].atom, v);
            }
            Op::DefineGlobalFunc(a) => {
                let v = pop!();
                ok!(self.define_global_function(&code.atoms[a as usize], v, code.globals.deletable));
            }
            Op::DeleteName(a) => {
                let r = ok!(self.delete_global(&code.atoms[a as usize]));
                stack.push(Value::bool(r));
            }

            // ---------------------------------------- dynamic scopes
            Op::WithGet { atom, jump } | Op::VarGet { atom, jump } => {
                let o = pop!();
                let is_with = matches!(op, Op::WithGet { .. });
                if let Some(v) = ok!(self.with_get(&o, &code.atoms[atom as usize], is_with, code.strict)) {
                    stack.push(v);
                    pc = jump as usize;
                }
            }
            Op::WithCall { atom, jump } | Op::VarCall { atom, jump } => {
                let o = pop!();
                let is_with = matches!(op, Op::WithCall { .. });
                if let Some(v) = ok!(self.with_get(&o, &code.atoms[atom as usize], is_with, code.strict)) {
                    stack.push(if is_with { o } else { Value::Undefined });
                    stack.push(v);
                    pc = jump as usize;
                }
            }
            Op::WithRef { atom, jump } | Op::VarRef { atom, jump } => {
                let is_with = matches!(op, Op::WithRef { .. });
                let o = pop!();
                if ok!(self.with_has(&o, &code.atoms[atom as usize], is_with)) {
                    stack.push(o);
                    pc = jump as usize;
                }
            }
            Op::PutRef { atom, jump } => {
                let v = pop!();
                let o = pop!();
                if o.is_undefined() {
                    stack.push(v);
                } else {
                    ok!(self.with_put(&o, &code.atoms[atom as usize], v, code.strict));
                    pc = jump as usize;
                }
            }
            Op::GetRef { atom, jump } => {
                if let Value::Object(o) = top!() {
                    let o = o.clone();
                    let v = ok!(self.with_value(&o, &code.atoms[atom as usize], code.strict));
                    stack.push(v);
                    pc = jump as usize;
                }
            }
            Op::WithDelete { atom, jump } | Op::VarDelete { atom, jump } => {
                let is_with = matches!(op, Op::WithDelete { .. });
                let o = pop!();
                let a = &code.atoms[atom as usize];
                if ok!(self.with_has(&o, a, is_with))
                    && let Value::Object(o) = &o
                {
                    let r = ok!(self.delete(o, a));
                    stack.push(Value::bool(r));
                    pc = jump as usize;
                }
            }
            Op::NewVarObject => stack.push(self.new_object_with_proto(None).into()),
            Op::DefineVar(a) => {
                let v = pop!();
                if let Value::Object(o) = pop!() {
                    let key = crate::PropKey::Atom(code.atoms[a as usize].clone());
                    if !v.is_uninit() {
                        o.raw_put(&key, Slot::Value(v), ALL);
                    } else if o.raw_get(&key).is_none() {
                        o.raw_put(&key, Slot::Value(Value::Undefined), ALL);
                    }
                }
            }

            // ---------------------------------------- properties
            // Where the cache index is too large for the register form:
            Op::GetField(i) => {
                let o = pop!();
                let v = ok!(self.get_field(&o, &code.ics[i as usize]));
                stack.push(v);
            }
            Op::GetField2(i) => {
                let v = ok!(self.get_field(top!(), &code.ics[i as usize]));
                stack.push(v);
            }
            Op::PutField(i) => {
                let (v, o) = (pop!(), pop!());
                ok!(self.put_field(&o, &code.ics[i as usize], v, code.strict));
            }
            Op::DeleteField(i) => {
                let o = pop!();
                let key = crate::PropKey::Atom(code.ics[i as usize].atom.clone());
                let r = ok!(self.delete_value(&o, Ok(key), code.strict));
                stack.push(r);
            }
            Op::DeleteIndex => {
                let k = pop!();
                let o = pop!();
                let r = ok!(self.delete_value(&o, Err(k), code.strict));
                stack.push(r);
            }
            Op::ToKey => {
                let v = pop!();
                let k = ok!(self.to_key(&v)).to_value();
                stack.push(k);
            }
            Op::SuperBase => {
                let i = stack.len() - 2;
                let base = match &stack[i] {
                    Value::Object(h) => ok!(self.get_proto(h)),
                    _ => None,
                };
                stack[i] = base.map_or(Value::Null, Value::Object);
            }
            Op::SuperGet => {
                let (key, base, this) = (pop!(), pop!(), pop!());
                let v = ok!(self.super_get(&this, &base, &key));
                stack.push(v);
            }
            Op::SuperPut => {
                let (v, key, base, this) = (pop!(), pop!(), pop!(), pop!());
                ok!(self.super_put(&this, &base, &key, v, code.strict));
            }
            Op::GetPrivate => {
                let name = pop!();
                let o = pop!();
                let v = ok!(self.get_private(&o, &name));
                stack.push(v);
            }
            Op::GetPrivate2 => {
                let name = pop!();
                let v = ok!(self.get_private(top!(), &name));
                stack.push(v);
            }
            Op::PutPrivate => {
                let (v, name, o) = (pop!(), pop!(), pop!());
                ok!(self.put_private(&o, &name, v));
            }
            Op::DefinePrivate => {
                let (v, name) = (pop!(), pop!());
                ok!(self.define_private(top!(), &name, v));
            }
            Op::DefinePrivateMethod(kind) => {
                let (f, name) = (pop!(), pop!());
                ok!(self.define_private_method(top!(), &name, f, kind));
            }
            Op::HasPrivate => {
                let (name, o) = (pop!(), pop!());
                let r = ok!(self.has_private(&o, &name));
                stack.push(Value::bool(r));
            }
            Op::NewPrivateName(a) => {
                let a = crate::Atom::new_private(code.atoms[a as usize].as_str());
                stack.push(Value::Symbol(a));
            }

            // ---------------------------------------- literals
            Op::NewObject => stack.push(self.new_object().into()),
            Op::NewObjectLit(i) => {
                let lit = &code.literals[i as usize];
                let shape = lit.shape.get_or_init(|| {
                    let mut s = Shape::root();
                    lit.names.iter().for_each(|a| Shape::add(&mut s, a, ALL));
                    s
                });
                let at = stack.len() - lit.names.len();
                let slots = stack.take_from(at).map(Slot::Value).collect();
                let proto = self.intr(I::ObjectP);
                let o = Object::with_layout(Kind::Ordinary, Some(proto), shape.clone(), slots, ThinVec::new());
                stack.push(o.into());
            }
            Op::NewArray(n) => {
                let at = stack.len() - n as usize;
                let v = stack.take_from(at).collect();
                stack.push(self.array_of(v).into());
            }
            Op::ArrayPush => {
                let v = pop!();
                array_push(top!(), v);
            }
            Op::ArrayHole => {
                if let Value::Object(o) = top!()
                    && let Kind::Array(l) = o.kind()
                {
                    l.len.set(l.len.get() + 1);
                }
            }
            Op::ArraySpread => {
                let v = pop!();
                let items = ok!(self.iterate_to_vec(&v));
                let a = top!();
                items.into_iter().for_each(|v| array_push(a, v));
            }
            Op::CopyData => {
                let src = pop!();
                if let Value::Object(t) = top!() {
                    let t = t.clone();
                    ok!(self.copy_data(&t, &src, &[]));
                }
            }
            Op::CopyRest(n) => {
                let keys: Vec<Value> = stack.take_from(stack.len() - n as usize).collect();
                let t = self.new_object();
                ok!(self.copy_data(&t, top!(), &keys));
                stack.push(t.into());
            }
            Op::DefineField(a) => {
                let v = pop!();
                if let Value::Object(o) = top!() {
                    let key = crate::PropKey::Atom(code.atoms[a as usize].clone());
                    o.raw_put(&key, Slot::Value(v), ALL);
                }
            }
            Op::DefineIndex => {
                let (v, k) = (pop!(), pop!());
                if let Value::Object(o) = top!() {
                    let o = o.clone();
                    let key = ok!(self.to_key(&k));
                    ok!(self.create_data_or_throw(&o, key, v));
                }
            }
            Op::DefineMethod { kind, enumerable } => {
                let (f, k) = (pop!(), pop!());
                ok!(self.define_method(top!(), &k, &f, kind, enumerable));
            }
            Op::SetProto => {
                let v = pop!();
                if let Value::Object(o) = top!() {
                    match v {
                        Value::Object(p) => o.set_raw_proto(Some(p)),
                        Value::Null => o.set_raw_proto(None),
                        _ => {}
                    }
                }
            }
            Op::SetHome => {
                if let (Value::Object(h), Value::Object(f)) = (top!(1).clone(), &*top!())
                    && let Kind::Function(c) = f.kind()
                {
                    *c.links().home.borrow_mut() = Some(h);
                }
            }
            Op::SetNameComputed(_) => {
                let k = ok!(self.to_key(&stack[stack.len() - 2]));
                if let Value::Object(f) = top!() {
                    self.name_function(f, fn_name(&k, ""));
                }
            }
            Op::Closure(i) => {
                let child = &code.children[i as usize];
                let captured = child
                    .captures
                    .iter()
                    .map(|c| match *c {
                        Capture::Local(i) => cells[i as usize].clone(),
                        Capture::Up(i) => ups[i as usize].clone(),
                    })
                    .collect();
                // Arrows never look at this: they capture the outer home object.
                let f = self.make_closure(child, captured);
                stack.push(f.into());
            }
            Op::DefineClass => {
                let ctor = pop!();
                let heritage = pop!();
                let proto = ok!(self.define_class(&heritage, &ctor));
                stack.push(ctor);
                stack.push(proto.into());
            }
            Op::SetFields => {
                let f = pop!();
                if let (Value::Object(ctor), Value::Object(f)) = (&*top!(1), f)
                    && let Kind::Function(c) = ctor.kind()
                {
                    *c.links().fields.borrow_mut() = Some(f);
                }
            }
            Op::RunFields => {
                let f = pop!();
                if let (Value::Object(o), Value::Object(f)) = (&*top!(), &f)
                    && let Kind::Function(c) = f.kind()
                {
                    let o = o.clone();
                    ok!(self.run_fields(&o, c));
                }
            }
            Op::Regexp(i) => {
                let v = ok!(self.regexp_literal(&code.regexes[i as usize]));
                stack.push(v.into());
            }
            Op::TemplateObject(i) => {
                stack.push(self.template_object(&code.templates[i as usize]).into());
            }

            // ---------------------------------------- calls
            Op::CallSpread => {
                let (args, f, this) = (pop!(), pop!(), pop!());
                let args = spread_args(&args);
                let v = ok!(self.call(&f, &this, &args));
                stack.push(v);
            }
            Op::NewSpread => {
                let (args, f, _) = (pop!(), pop!(), pop!());
                let args = spread_args(&args);
                let v = ok!(self.construct_value(&f, &args, None));
                stack.push(v);
            }
            Op::SuperCtor => {
                let f = pop!();
                let p = match &f {
                    Value::Object(f) => ok!(self.get_proto(f)),
                    _ => None,
                };
                stack.push(p.map_or(Value::Null, Value::Object));
            }
            Op::SuperCall(n) => {
                let at = stack.len() - n as usize - 2;
                let nt = stack[at + 1].as_object().cloned();
                let v = ok!(self.super_call(&stack[at], &stack.regs[at + 2..at + 2 + n as usize], nt.as_ref()));
                stack.truncate(at);
                stack.push(v);
            }
            Op::SuperCallSpread => {
                let (args, nt, p) = (pop!(), pop!(), pop!());
                let args = spread_args(&args);
                let v = ok!(self.super_call(&p, &args, nt.as_object()));
                stack.push(v);
            }
            Op::Eval { argc, scope } => {
                let at = stack.len() - argc as usize - 2;
                let v = if self.is_eval(&stack[at + 1]) {
                    let arg = if argc > 0 { stack[at + 2].clone() } else { Value::Undefined };
                    stack.truncate(at);
                    ok!(self.direct_eval(&arg, code, scope, cells, ups))
                } else {
                    {
                        stack.len = at;
                        match self.call_registers(&mut stack.regs[at..], argc as usize) {
                            End::Return(v) => v,
                            _ => return Flow::End(End::Throw),
                        }
                    }
                };
                stack.push(v);
            }
            Op::EvalSpread(scope) => {
                let (args, f, this) = (pop!(), pop!(), pop!());
                let args = spread_args(&args);
                let v = if self.is_eval(&f) {
                    let arg = args.first().cloned().unwrap_or_default();
                    ok!(self.direct_eval(&arg, code, scope, cells, ups))
                } else {
                    ok!(self.call(&f, &this, &args))
                };
                stack.push(v);
            }
            Op::ImportCall => {
                let (options, spec) = (pop!(), pop!());
                let v = self.import_call(&spec, &options, &code.source.name);
                if self.is_terminated() {
                    fail!(Value::Undefined);
                }
                stack.push(v);
            }
            Op::ImportMeta => {
                let v = ok!(self.import_meta(&code.source.name));
                stack.push(v);
            }

            // ---------------------------------------- operators
            Op::Exp => {
                let (b, a) = (pop!(), pop!());
                let v = match two(&a, &b) {
                    Some((x, y)) => Value::num(crate::builtins::pow(x, y)),
                    None => ok!(self.arith(op, &a, &b)),
                };
                stack.push(v);
            }
            Op::In => {
                let (o, k) = (pop!(), pop!());
                let Value::Object(o) = &o else {
                    let msg = format!("Cannot use 'in' operator to search for a key in {o:?}");
                    throw!(type_error, &msg);
                };
                let key = ok!(self.to_key(&k));
                let r = ok!(self.has_property(o, key));
                stack.push(Value::bool(r));
            }
            Op::InstanceOf => {
                let (c, v) = (pop!(), pop!());
                let r = ok!(self.instance_of(&v, &c));
                stack.push(Value::bool(r));
            }
            Op::Neg => {
                let a = pop!();
                let v = match &a {
                    Value::Int(i) if *i != 0 && *i != i32::MIN as i64 => Value::Int(-i),
                    Value::Int(i) => Value::num(-(*i as f64)),
                    Value::Float(f) => Value::num(-f.get()),
                    a => match ok!(self.to_numeric(a)) {
                        Value::BigInt(b) => Value::bigint(-&*b),
                        n => Value::num(-n.as_f64().unwrap_or(f64::NAN)),
                    },
                };
                stack.push(v);
            }
            Op::Plus => {
                if !top!().is_number() {
                    let a = pop!();
                    let n = ok!(self.to_number(&a));
                    stack.push(Value::num(n));
                }
            }
            Op::BitNot => {
                let a = pop!();
                let v = match &a {
                    Value::Int(i) => Value::Int(!i),
                    a => match ok!(self.to_numeric(a)) {
                        Value::BigInt(b) => Value::bigint(!&*b),
                        n => Value::int(!ok!(self.to_i32(&n))),
                    },
                };
                stack.push(v);
            }
            Op::Statement(i) => ok!(self.debug_statement(code, cells, i)),
            Op::TypeOf => {
                let k = match top!().js_type() {
                    JsType::Undefined => K::undefined,
                    JsType::Object => K::object,
                    JsType::Boolean => K::boolean,
                    JsType::Number => K::number,
                    JsType::String => K::string,
                    JsType::Symbol => K::symbol,
                    JsType::BigInt => K::bigint,
                    JsType::Function => K::function,
                };
                *top!() = Value::String(self.atom(k).as_str().clone());
            }
            Op::ToStr => {
                if !top!().is_string() {
                    let a = pop!();
                    let s = ok!(self.to_string(&a));
                    stack.push(Value::String(s));
                }
            }
            // ---------------------------------------- control flow
            Op::JumpIfDefinedKeep(l) => {
                if !top!().is_undefined() {
                    pc = l as usize;
                } else {
                    stack.pop();
                }
            }
            Op::OptJump { drop, jump } => {
                if top!().is_nullish() {
                    stack.truncate(stack.len() - 1 - drop as usize);
                    stack.push(Value::Undefined);
                    pc = jump as usize;
                }
            }
            Op::CtorResult => {
                let (this, v) = (pop!(), pop!());
                // `construct_closure` rejects what is not an object, in the caller's realm.
                stack.push(if v.is_undefined() { this } else { v });
            }
            Op::Throw => {
                let e = pop!();
                fail!(e);
            }
            Op::ThrowRef(m) => {
                let msg = code.consts[m as usize].as_str().map(|s| s.to_string()).unwrap_or_default();
                throw!(reference_error, &msg);
            }
            Op::ToObjectOp => {
                let v = pop!();
                let o = ok!(self.to_object(&v));
                stack.push(o.into());
            }
            Op::Gosub(l) => {
                stack.push(Value::int(pc as i32));
                pc = l as usize;
            }
            Op::Ret => {
                if let Value::Int(p) = pop!() {
                    pc = p as usize;
                }
            }
            Op::CheckNotNullish => {
                if top!().is_nullish() {
                    let msg = format!("Cannot destructure '{:?}' as it is {0:?}.", top!());
                    throw!(type_error, &msg);
                }
            }

            // ---------------------------------------- iteration
            Op::ForInStart => {
                let v = pop!();
                let e = ok!(self.for_in_start(&v));
                stack.push(e.into());
            }
            Op::ForInNext(l) => {
                let e = top!().clone();
                match ok!(self.for_in_next(&e)) {
                    Some(k) => stack.push(k),
                    None => pc = l as usize,
                }
            }
            Op::IterStart => {
                let v = pop!();
                let it = ok!(self.get_iterator(&v));
                frame.delegate = Resume::Next;
                stack.push(it.iter.into());
                stack.push(it.next);
            }
            Op::AsyncIterStart => {
                let v = pop!();
                let it = ok!(self.get_async_iterator(&v));
                frame.delegate = Resume::Next;
                stack.push(it.iter.into());
                stack.push(it.next);
            }
            Op::ForOfNext(l) => {
                let n = stack.len();
                let r = match &stack[n - 2] {
                    Value::Object(it) => self.iter_step_raw(it, &stack[n - 1]),
                    _ => Ok(None),
                };
                match r {
                    Ok(Some(v)) => stack.push(v),
                    Ok(None) => {
                        stack[n - 2] = Value::Undefined;
                        pc = l as usize;
                    }
                    // An iterator that failed is not closed.
                    Err(e) => {
                        stack[n - 2] = Value::Undefined;
                        fail!(e);
                    }
                }
            }
            Op::IterCallNext => {
                let n = stack.len();
                let v = ok!(self.call(&stack[n - 1], &stack[n - 2], &[]));
                stack.push(v);
            }
            Op::IterUnwrap(l) | Op::DelegateCheck(l) => {
                let r = pop!();
                let Value::Object(o) = &r else {
                    throw!(type_error, "Iterator result is not an object");
                };
                let done = ok!(self.get(o, K::done)).truthy();
                let unwrap = matches!(op, Op::IterUnwrap(_));
                if done {
                    pc = l as usize;
                }
                if done != unwrap {
                    let v = ok!(self.get(o, K::value));
                    stack.push(v);
                } else if !done {
                    stack.push(r);
                }
            }
            Op::IterStep(d) => {
                let at = stack.len() - 2 - d as usize;
                let r = match &stack[at] {
                    Value::Object(it) => self.iter_step_raw(it, &stack[at + 1]),
                    _ => Ok(None),
                };
                if !matches!(r, Ok(Some(_))) {
                    stack[at] = Value::Undefined;
                }
                let v = ok!(r).unwrap_or_default();
                stack.push(v);
            }
            Op::IterRest(d) => {
                let at = stack.len() - 2 - d as usize;
                let mut out = ThinVec::new();
                let mut r = Ok(());
                while let Value::Object(it) = &stack[at] {
                    match self.iter_step_raw(it, &stack[at + 1]) {
                        Ok(Some(v)) => out.push(v),
                        Ok(None) => break,
                        Err(e) => {
                            r = Err(e);
                            break;
                        }
                    }
                }
                stack[at] = Value::Undefined;
                ok!(r);
                stack.push(self.array_of(out).into());
            }
            Op::IterClose => {
                stack.pop();
                if let Value::Object(it) = pop!() {
                    ok!(self.iter_close(&it));
                }
            }
            Op::IterCloseThrow => {
                let e = pop!();
                stack.pop();
                if let Value::Object(it) = pop!() {
                    self.iter_close_silent(&it);
                }
                fail!(e);
            }
            Op::AsyncIterClose => {
                stack.pop();
                let it = pop!();
                let v = match ok!(self.get_method(&it, K::r#return)) {
                    Some(f) => ok!(self.call(&f.into(), &it, &[])),
                    None => Value::Uninit,
                };
                stack.push(v);
            }
            Op::AsyncIterCloseCheck => {
                let v = pop!();
                if !v.is_object() && !v.is_uninit() {
                    throw!(type_error, "Iterator return method returned a non-object");
                }
            }

            // ---------------------------------------- resource management
            Op::NewDisposeScope => stack.push(new_dispose_scope().into()),
            Op::AddResource(is_async) => {
                let scope = pop!();
                ok!(self.add_resource(&scope, top!(), is_async));
            }
            Op::DisposeNext(l) => {
                let scope = pop!();
                match ok!(self.dispose_next(&scope)) {
                    Some(v) => stack.push(v),
                    None => pc = l as usize,
                }
            }
            Op::DisposeError => {
                let (scope, e) = (pop!(), pop!());
                self.dispose_error(&scope, e);
            }

            // ---------------------------------------- suspension
            Op::InitialYield | Op::ModuleBody => {
                suspend!(Yield, Value::Undefined);
            }
            Op::Yield(_) => {
                suspend!(Yield, pop!());
            }
            Op::Await => {
                if !top!().is_uninit() {
                    suspend!(Await, pop!());
                }
            }
            Op::DelegateCall { jump, .. } => {
                let v = pop!();
                let n = stack.len();
                let (it, next) = (stack[n - 2].clone(), stack[n - 1].clone());
                match ok!(self.delegate_call(&it, &next, frame.delegate, &v)) {
                    Some(r) => stack.push(r),
                    None => {
                        stack.push(v);
                        pc = jump as usize;
                    }
                }
            }
            Op::DelegateYield => {
                let r = pop!();
                if !code.is_async {
                    suspend!(YieldRaw, r);
                }
                if let Value::Object(r) = &r {
                    let v = ok!(self.get(r, K::value));
                    suspend!(YieldRaw, v);
                }
            }
            Op::ResumedByReturn => stack.push(Value::bool(frame.delegate == Resume::Return)),

            // ---------------------------------------- prologue
            Op::Arguments => {
                let o = self.new_arguments(&frame.args, None, func);
                stack.push(o.into());
            }
            Op::MappedArguments => {
                let map = code.mapped.iter().take(frame.args.len());
                let map = map.map(|c| c.map(|c| cells[c as usize].clone())).collect();
                let o = self.new_arguments(&frame.args, Some(map), func);
                stack.push(o.into());
            }
            Op::Rest(i) => {
                let rest = frame.args.get(i as usize..).unwrap_or(&[]);
                stack.push(self.array_of(rest.into()).into());
            }
            Op::PushFunc => stack.push(func.into()),
            Op::PushHome => stack.push(closure.home().into()),

            // Translated by `finish` or run by the main loop.
            _ => throw!(type_error, "unexpected instruction"),
        }
        Flow::Go(pc)
    }
}

/// Appends to an array literal under construction.
fn array_push(a: &Value, v: Value) {
    if let Value::Object(o) = a
        && let Kind::Array(l) = o.kind()
    {
        o.raw_put(&crate::PropKey::Index(l.len.get()), Slot::Value(v), ALL);
    }
}
/// Arguments collected in an array literal.
fn spread_args(a: &Value) -> Vec<Value> {
    a.as_object().and_then(|o| o.with_dense(|v| v.to_vec())).unwrap_or_default()
}
