//! Last compiler pass: stack code to register code.
//!
//! The compiler emits code for a stack machine. The stack depth and the active exception
//! handler are the same every time an instruction runs, so each stack position can be a fixed
//! register after the function's variables, and handlers need no bookkeeping at run time.
//!
//! While translating, a stack position may be *pending*: a variable or constant that has not
//! been copied to its register, so that the instruction using it can read it directly. Pending
//! positions are written out before control flow joins or leaves, before the variable changes,
//! and before instructions that work on the stack registers in general.

use crate::bytecode::*;

const THIS: u16 = 0;
const NEW_TARGET: u16 = 1;

pub(crate) struct Lowered {
    pub ops: Vec<Op>,
    pub info: Vec<OpInfo>,
    pub handlers: Vec<Handler>,
    /// Old to new instruction index.
    pub map: Vec<u32>,
    pub frame_size: u32,
}

/// How an instruction changes the stack, as (values taken, values left).
struct Flow {
    /// Continuing with the next instruction, if it can.
    next: Option<(u32, u32)>,
    jump: Option<(u32, u32)>,
}

fn flow(op: Op, literals: &[ObjectLit]) -> Flow {
    let next = |pop, push| Flow { next: Some((pop, push)), jump: None };
    let both = |a, b| Flow { next: Some(a), jump: Some(b) };
    let end = Flow { next: None, jump: None };
    match op {
        Op::Undef | Op::Null | Op::True | Op::False | Op::Uninit | Op::Int(_) | Op::Const(_) | Op::This => next(0, 1),
        Op::Reserve | Op::GetLoc(_) | Op::GetLocCheck(_) | Op::GetCell(_) | Op::GetCellCheck(_) => next(0, 1),
        Op::GetUp(_) | Op::GetUpCheck(_) | Op::GetGlobal(_) | Op::GetGlobalOrUndef(_) => next(0, 1),
        Op::DeleteName(_) | Op::NewVarObject | Op::NewPrivateName(_) | Op::NewObject | Op::Closure(_) => next(0, 1),
        Op::Regexp(_) | Op::TemplateObject(_) | Op::ImportMeta | Op::PushNewTarget | Op::PushFunc => next(0, 1),
        Op::PushHome | Op::Arguments | Op::MappedArguments | Op::Rest(_) | Op::ResumedByReturn => next(0, 1),
        Op::NewDisposeScope | Op::IterStep(_) | Op::IterRest(_) => next(0, 1),
        Op::Drop | Op::PutLoc(_) | Op::PutLocCheck(_) | Op::PutCell(_) | Op::PutCellCheck(_) => next(1, 0),
        Op::PutUp(_) | Op::PutUpCheck(_) | Op::InitUp(_) | Op::PutGlobal(_) | Op::InitGlobalLex(_) => next(1, 0),
        Op::DefineGlobalFunc(_) | Op::CheckThisUninit | Op::AsyncIterCloseCheck => next(1, 0),
        Op::Pick(_) => next(0, 1),
        Op::Dup => next(1, 2),
        Op::Dup2 => next(2, 4),
        Op::Dup3 => next(3, 6),
        Op::Swap | Op::SetHome | Op::SetNameComputed(_) | Op::DefineClass | Op::ToKey2 | Op::SuperBase => next(2, 2),
        Op::Nip => next(2, 1),
        Op::Insert2 => next(2, 3),
        Op::Insert3 => next(3, 4),
        Op::Insert4 => next(4, 5),
        Op::Perm3 => next(3, 3),
        Op::Perm4 => next(4, 4),
        Op::Perm5 => next(5, 5),
        Op::UninitLoc(_) | Op::UninitCell(_) | Op::CopyCell(_) | Op::IncLoc(_) | Op::DecLoc(_) => next(0, 0),
        Op::ParamToCell(..) | Op::Statement(_) | Op::PushHandler { .. } | Op::PopHandler | Op::Unwind => next(0, 0),
        Op::InitialYield | Op::ModuleBody => next(0, 0),
        Op::DefineVar(_) | Op::PutField(_) | Op::IterClose | Op::DisposeError => next(2, 0),
        Op::WithGet { .. } | Op::VarGet { .. } | Op::WithRef { .. } | Op::VarRef { .. } => both((1, 0), (1, 1)),
        Op::WithDelete { .. } | Op::VarDelete { .. } => both((1, 0), (1, 1)),
        Op::WithCall { .. } | Op::VarCall { .. } => both((1, 0), (1, 2)),
        Op::PutRef { .. } => both((2, 1), (2, 0)),
        Op::GetRef { .. } => both((1, 1), (1, 2)),
        Op::GetField(_) | Op::GetLength | Op::DeleteField(_) | Op::ToKey | Op::ArrayHole | Op::SuperCtor => next(1, 1),
        Op::GetField2(_) | Op::PostInc | Op::PostDec | Op::IterStart | Op::AsyncIterStart => next(1, 2),
        Op::GetIndex | Op::DeleteIndex | Op::GetPrivate | Op::HasPrivate | Op::ArrayPush | Op::ArraySpread => next(2, 1),
        Op::GetIndex2 | Op::GetPrivate2 => next(2, 2),
        Op::GetIndex3 | Op::IterCallNext => next(2, 3),
        Op::PutIndex | Op::PutPrivate => next(3, 0),
        Op::SuperGet | Op::DefinePrivate | Op::DefinePrivateMethod(_) | Op::DefineIndex => next(3, 1),
        Op::DefineMethod { .. } | Op::CallSpread | Op::NewSpread | Op::SuperCallSpread | Op::EvalSpread(_) => next(3, 1),
        Op::SuperPut => next(4, 0),
        Op::NewObjectLit(i) => next(literals[i as usize].names.len() as u32, 1),
        Op::NewArray(n) => next(n, 1),
        Op::CopyRest(n) => next(n + 1, 2),
        Op::CopyData | Op::DefineField(_) | Op::SetProto | Op::RunFields | Op::ImportCall => next(2, 1),
        Op::SetFields => next(3, 2),
        Op::Call(n) | Op::New(n) | Op::SuperCall(n) => next(n + 2, 1),
        Op::Eval { argc, .. } => next(argc as u32 + 2, 1),
        Op::Add | Op::Sub | Op::Mul | Op::Div | Op::Mod | Op::Exp | Op::Shl | Op::Shr | Op::UShr => next(2, 1),
        Op::BitAnd | Op::BitOr | Op::BitXor | Op::Lt | Op::Le | Op::Gt | Op::Ge | Op::Eq | Op::Ne => next(2, 1),
        Op::StrictEq | Op::StrictNe | Op::In | Op::InstanceOf | Op::CtorResult | Op::AddResource(_) => next(2, 1),
        Op::AsyncIterClose => next(2, 1),
        Op::Neg | Op::Plus | Op::Not | Op::BitNot | Op::TypeOf | Op::TypeIs(_) | Op::Inc | Op::Dec | Op::ToStr => next(1, 1),
        Op::ToObjectOp | Op::CheckNotNullish | Op::CheckThis | Op::ForInStart | Op::Await | Op::DelegateYield => next(1, 1),
        Op::Jump(_) | Op::Loop(_) => Flow { next: None, jump: Some((0, 0)) },
        Op::JumpIf(_) | Op::JumpIfNot(_) => both((1, 0), (1, 0)),
        Op::JumpNotLt(_) | Op::JumpNotLe(_) | Op::JumpNotGt(_) | Op::JumpNotGe(_) => both((2, 0), (2, 0)),
        Op::JumpNotStrictEq(_) | Op::JumpNotStrictNe(_) => both((2, 0), (2, 0)),
        Op::JumpIfKeep(_) | Op::JumpIfNotKeep(_) | Op::JumpIfNotNullishKeep(_) | Op::JumpIfDefinedKeep(_) => {
            both((1, 0), (1, 1))
        }
        Op::OptJump { drop, .. } => both((1, 1), (1 + drop as u32, 1)),
        Op::Gosub(_) => both((0, 0), (0, 1)),
        Op::ForInNext(_) => both((1, 2), (1, 1)),
        Op::ForOfNext(_) => both((2, 3), (2, 2)),
        Op::IterUnwrap(_) | Op::DisposeNext(_) => both((1, 1), (1, 0)),
        Op::DelegateCheck(_) | Op::Yield(_) | Op::DelegateCall { .. } => both((1, 1), (1, 1)),
        // Return, throw, the end of a `finally` block, and what only exists in other phases.
        _ => end,
    }
}

/// The jump target of an instruction, except for the short relative ones.
pub(crate) fn target_mut(op: &mut Op) -> Option<&mut u32> {
    match op {
        Op::Jump(l)
        | Op::Loop(l)
        | Op::JumpIf(l)
        | Op::JumpIfNot(l)
        | Op::JumpNotLt(l)
        | Op::JumpNotLe(l)
        | Op::JumpNotGt(l)
        | Op::JumpNotGe(l)
        | Op::JumpNotStrictEq(l)
        | Op::JumpNotStrictNe(l)
        | Op::JumpIfKeep(l)
        | Op::JumpIfNotKeep(l)
        | Op::JumpIfNotNullishKeep(l)
        | Op::JumpIfDefinedKeep(l)
        | Op::OptJump { jump: l, .. }
        | Op::PushHandler { target: l, .. }
        | Op::Gosub(l)
        | Op::ForInNext(l)
        | Op::ForOfNext(l)
        | Op::IterUnwrap(l)
        | Op::Yield(l)
        | Op::DelegateCall { jump: l, .. }
        | Op::DelegateCheck(l)
        | Op::DisposeNext(l)
        | Op::WithGet { jump: l, .. }
        | Op::VarGet { jump: l, .. }
        | Op::WithCall { jump: l, .. }
        | Op::VarCall { jump: l, .. }
        | Op::WithRef { jump: l, .. }
        | Op::VarRef { jump: l, .. }
        | Op::PutRef { jump: l, .. }
        | Op::GetRef { jump: l, .. }
        | Op::WithDelete { jump: l, .. }
        | Op::VarDelete { jump: l, .. }
        | Op::BranchIf(_, l)
        | Op::KeepIf(_, l)
        | Op::KeepIfNot(_, l)
        | Op::KeepIfNotNullish(_, l)
        | Op::BranchIfNot(_, l) => Some(l),
        _ => None,
    }
}

/// An active handler during analysis.
struct Node {
    parent: u32,
    target: u32,
    depth: u32,
    catches: bool,
}

struct Analysis {
    /// Stack depth and handler (index into `nodes`, 0 for none) before each instruction. None
    /// when it is unreachable.
    at: Vec<Option<(u32, u32)>>,
    nodes: Vec<Node>,
    /// Instructions that control can reach other than from the one before.
    leaders: Vec<bool>,
    max_depth: u32,
}

fn analyze(code: &[Op], literals: &[ObjectLit]) -> Analysis {
    let mut a = Analysis {
        at: vec![None; code.len()],
        nodes: vec![Node { parent: 0, target: 0, depth: 0, catches: false }],
        leaders: vec![false; code.len() + 1],
        max_depth: 0,
    };
    let mut work = vec![(0, 0, 0)];
    while let Some((mut pc, mut depth, mut handler)) = work.pop() {
        while pc < code.len() {
            if let Some(known) = a.at[pc] {
                debug_assert_eq!(known, (depth, handler), "stack mismatch at {pc} {:?}", code[pc]);
                break;
            }
            a.at[pc] = Some((depth, handler));
            let mut op = code[pc];
            let f = flow(op, literals);
            let after = |(pop, push): (u32, u32)| (depth - pop) + push;
            if let (Some(change), Some(&mut l)) = (f.jump, target_mut(&mut op)) {
                a.leaders[l as usize] = true;
                a.max_depth = a.max_depth.max(after(change));
                work.push((l as usize, after(change), handler));
            }
            let Some(change) = f.next else { break };
            depth = after(change);
            match op {
                Op::PushHandler { target, under, catches } => {
                    let node = Node { parent: handler, target, depth: depth - under as u32, catches };
                    a.leaders[target as usize] = true;
                    work.push((target as usize, node.depth + 1, handler));
                    a.max_depth = a.max_depth.max(node.depth + 1);
                    a.nodes.push(node);
                    handler = a.nodes.len() as u32 - 1;
                }
                Op::PopHandler => handler = a.nodes[handler as usize].parent,
                Op::Unwind => {
                    let n = &a.nodes[handler as usize];
                    (depth, handler) = (n.depth, n.parent);
                }
                // `Ret` comes back here.
                Op::Gosub(_) => a.leaders[pc + 1] = true,
                _ => {}
            }
            a.max_depth = a.max_depth.max(depth);
            pc += 1;
        }
    }
    a
}

/// Where the value of a stack position is.
#[derive(Clone, Copy, PartialEq)]
enum Slot {
    /// In its own register.
    Temp,
    // Pending:
    Var(u16),
    Int(i32),
    Const(u32),
    Prim(Prim),
}

struct Lowering<'a> {
    /// Which constants are strings.
    strings: &'a [bool],
    ops: Vec<Op>,
    info: Vec<OpInfo>,
    cur: OpInfo,
    stack: Vec<Slot>,
    nvars: u16,
    /// Scratch register for permutations.
    scratch: u16,
    /// Instructions before this one may be jumped over.
    barrier: usize,
    /// Instruction with a short jump, and its old target.
    short: Vec<(usize, u32)>,
}

/// Translates finished stack code whose variables have register numbers below `nvars`. None
/// when the function has too many variables or too deep a stack.
pub(crate) fn lower(code: &[Op], nvars: u32, literals: &[ObjectLit], strings: &[bool]) -> Option<Lowered> {
    let a = analyze(code, literals);
    let frame_size = nvars + a.max_depth + 1;
    if frame_size >= u16::MAX as u32 || a.nodes.len() >= u16::MAX as usize {
        return None;
    }
    let l = translate(code, nvars as u16, &a, strings, false).or_else(|| translate(code, nvars as u16, &a, strings, true))?;
    let handlers = a
        .nodes
        .iter()
        .map(|n| Handler { target: l.1[n.target as usize], depth: n.depth, parent: n.parent as u16, catches: n.catches })
        .collect();
    Some(Lowered { ops: l.0.ops, info: l.0.info, handlers, map: l.1, frame_size })
}

/// Fails when a jump is too long for the short form, unless `long` avoids that form.
fn translate<'a>(
    code: &[Op],
    nvars: u16,
    a: &Analysis,
    strings: &'a [bool],
    long: bool,
) -> Option<(Lowering<'a>, Vec<u32>)> {
    let mut t = Lowering {
        strings,
        ops: Vec::with_capacity(code.len()),
        info: Vec::with_capacity(code.len()),
        cur: OpInfo { depth: 0, handler: 0 },
        stack: Vec::new(),
        nvars,
        scratch: nvars + a.max_depth as u16,
        barrier: 0,
        short: Vec::new(),
    };
    let mut map = Vec::with_capacity(code.len() + 1);
    // Whether the instruction before continues here.
    let mut live = true;
    let mut skip = false;
    for (pc, &op) in code.iter().enumerate() {
        if a.leaders[pc] && live {
            t.flush();
        }
        if a.leaders[pc] {
            t.barrier = t.ops.len();
        }
        map.push(t.ops.len() as u32);
        if std::mem::take(&mut skip) {
            continue;
        }
        let Some((depth, handler)) = a.at[pc] else {
            live = false;
            continue;
        };
        if a.leaders[pc] || !live {
            t.stack.clear();
            t.stack.resize(depth as usize, Slot::Temp);
        }
        debug_assert_eq!(t.stack.len(), depth as usize);
        t.cur = OpInfo { depth: depth as u16, handler: handler as u16 };
        let depth_after = a.at.get(pc + 1).copied().flatten().map_or(0, |d| d.0);
        // `x = y = value`: afterwards the value is in the variable.
        if op == Op::Dup
            && let Some(&Op::PutLoc(i)) = code.get(pc + 1)
            && !a.leaders[pc + 1]
            && t.stack.last() == Some(&Slot::Temp)
        {
            t.put_var(i as u16);
            t.stack.push(Slot::Var(i as u16));
            skip = true;
        } else {
            t.op(op, depth_after as usize, long);
        }
        live = !matches!(
            op,
            Op::Jump(_) | Op::Loop(_) | Op::Return | Op::ReturnUndef | Op::Throw | Op::ThrowRef(_) | Op::ThrowConst(_)
                | Op::Ret | Op::IterCloseThrow
        );
    }
    map.push(t.ops.len() as u32);
    for op in &mut t.ops {
        if let Some(l) = target_mut(op) {
            *l = map[*l as usize];
        }
    }
    for &(i, l) in &t.short {
        let rel = i16::try_from(map[l as usize] as i64 - (i as i64 + 1)).ok()?;
        if let Op::JumpNotLtR(.., r)
        | Op::JumpNotLeR(.., r)
        | Op::JumpNotGtR(.., r)
        | Op::JumpNotGeR(.., r)
        | Op::JumpNotStrictEqR(.., r)
        | Op::JumpNotStrictNeR(.., r)
        | Op::JumpNotLtK(.., r)
        | Op::JumpNotLeK(.., r)
        | Op::JumpNotGtK(.., r)
        | Op::JumpNotGeK(.., r)
        | Op::JumpNotStrictEqK(.., r)
        | Op::JumpNotStrictNeK(.., r)
        | Op::JumpType(.., r)
        | Op::JumpIs(.., r)
        | Op::JumpStrictEqStr(.., r)
        | Op::JumpStrictNeStr(.., r)
        | Op::JumpEqStr(.., r)
        | Op::JumpNeStr(.., r) = &mut t.ops[i]
        {
            *r = rel;
        }
    }
    Some((t, map))
}

type Regs3 = fn(u16, u16, u16) -> Op;
/// A comparison with a constant.
#[derive(Clone, Copy)]
enum Test {
    Is(Is),
    Str(u16),
}
type WithInt = fn(u16, u16, i16) -> Op;

impl Lowering<'_> {
    fn emit(&mut self, op: Op) {
        self.ops.push(op);
        self.info.push(self.cur);
    }
    /// Register of a stack position.
    fn temp(&self, at: usize) -> u16 {
        self.nvars + at as u16
    }
    fn load(&mut self, to: u16, s: Slot) {
        match s {
            Slot::Temp => {}
            Slot::Var(v) => self.emit(Op::Copy(to, v)),
            Slot::Int(i) => self.emit(Op::LoadInt(to, i)),
            Slot::Const(i) => self.emit(Op::LoadConst(to, i)),
            Slot::Prim(p) => self.emit(Op::LoadPrim(to, p)),
        }
    }
    /// Writes a pending position to its register.
    fn settle(&mut self, at: usize) {
        let s = std::mem::replace(&mut self.stack[at], Slot::Temp);
        self.load(self.temp(at), s);
    }
    fn flush(&mut self) {
        (0..self.stack.len()).for_each(|i| self.settle(i));
    }
    /// Writes out what still refers to variable `v`, which is about to change.
    fn flush_var(&mut self, v: u16) {
        for i in 0..self.stack.len() {
            if self.stack[i] == Slot::Var(v) {
                self.settle(i);
            }
        }
    }
    /// The register to read a position from.
    fn operand(&mut self, at: usize) -> u16 {
        if let Slot::Var(v) = self.stack[at] {
            return v;
        }
        self.settle(at);
        self.temp(at)
    }
    fn small_int(&self, at: usize) -> Option<i16> {
        match self.stack[at] {
            Slot::Int(i) => i16::try_from(i).ok(),
            _ => None,
        }
    }
    /// Replaces the `n` values on top by one in its register.
    fn result(&mut self, n: usize) {
        self.stack.truncate(self.stack.len() - n);
        self.stack.push(Slot::Temp);
    }

    /// [v ->] stores into variable `v`.
    fn put_var(&mut self, v: u16) {
        let Some(s) = self.stack.pop() else { return };
        self.flush_var(v);
        let top = self.temp(self.stack.len());
        if s != Slot::Temp {
            if s != Slot::Var(v) {
                self.load(v, s);
            }
            return;
        }
        // Let the instruction that made the value write the variable directly.
        let nvars = self.nvars;
        match self.ops[self.barrier..].last_mut() {
            Some(
                Op::Copy(d, _)
                | Op::Take(d, _)
                | Op::LoadUp(d, _)
                | Op::LoadUpCheck(d, _)
                | Op::LoadCell(d, _)
                | Op::LoadCellCheck(d, _)
                | Op::LoadGlobal(d, _)
                | Op::AddR(d, ..)
                | Op::SubR(d, ..)
                | Op::MulR(d, ..)
                | Op::DivR(d, ..)
                | Op::ModR(d, ..)
                | Op::BitAndR(d, ..)
                | Op::BitOrR(d, ..)
                | Op::BitXorR(d, ..)
                | Op::ShlR(d, ..)
                | Op::ShrR(d, ..)
                | Op::UShrR(d, ..)
                | Op::AddK(d, ..)
                | Op::SubK(d, ..)
                | Op::MulK(d, ..)
                | Op::DivK(d, ..)
                | Op::ModK(d, ..)
                | Op::BitAndK(d, ..)
                | Op::BitOrK(d, ..)
                | Op::BitXorK(d, ..)
                | Op::ShlK(d, ..)
                | Op::ShrK(d, ..)
                | Op::UShrK(d, ..)
                | Op::LtR(d, ..)
                | Op::LeR(d, ..)
                | Op::GtR(d, ..)
                | Op::GeR(d, ..)
                | Op::EqR(d, ..)
                | Op::NeR(d, ..)
                | Op::StrictEqR(d, ..)
                | Op::StrictNeR(d, ..)
                | Op::NotR(d, _)
                | Op::TypeIsR(d, ..)
                | Op::IsR(d, ..)
                | Op::StrictEqStr(d, ..)
                | Op::EqStr(d, ..)
                | Op::IncR(d, _)
                | Op::DecR(d, _)
                | Op::PostIncR(_, d, _)
                | Op::PostDecR(_, d, _),
            ) if *d == top => *d = v,
            // These leave the object alone, so it must not be on the stack. Neither may a key that
            // is still needed.
            Some(Op::Field(d, o, _) | Op::Length(d, o)) if *d == top && *o < nvars => *d = v,
            Some(Op::Index(d, o, k)) if *d == top && *o < nvars && (*k < nvars || *k > top) => *d = v,
            _ => self.emit(Op::Take(v, top)),
        }
    }

    fn binary(&mut self, op: Regs3) {
        let n = self.stack.len();
        let (a, b) = (self.operand(n - 2), self.operand(n - 1));
        self.emit(op(self.temp(n - 2), a, b));
        self.result(2);
    }
    fn binary_int(&mut self, op: Regs3, with_int: WithInt) {
        let n = self.stack.len();
        let Some(k) = self.small_int(n - 1) else { return self.binary(op) };
        let a = self.operand(n - 2);
        self.emit(with_int(self.temp(n - 2), a, k));
        self.result(2);
    }
    fn compare_jump(&mut self, op: fn(u16, u16, i16) -> Op, with_int: fn(u16, i16, i16) -> Op, plain: Regs3, target: u32, long: bool) {
        if long {
            self.binary(plain);
            return self.branch(false, target, long);
        }
        let n = self.stack.len();
        let k = self.small_int(n - 1);
        let a = self.operand(n - 2);
        let b = if k.is_none() { self.operand(n - 1) } else { 0 };
        self.stack.truncate(n - 2);
        self.flush();
        self.short.push((self.ops.len(), target));
        self.emit(match k {
            Some(k) => with_int(a, k, 0),
            None => op(a, b, 0),
        });
    }
    /// How to compare the two values on top when one is a constant, and where the other one is.
    fn constant_test(&self, strict: bool) -> Option<(usize, Test)> {
        let n = self.stack.len();
        let test = |s: Slot| match s {
            Slot::Const(i) if self.strings[i as usize] => Some(Test::Str(u16::try_from(i).ok()?)),
            Slot::Prim(Prim::Undefined | Prim::Null) if !strict => Some(Test::Is(Is::Nullish)),
            Slot::Prim(p) if strict => Some(Test::Is(Is::Prim(p))),
            _ => None,
        };
        match test(self.stack[n - 1]) {
            Some(t) => Some((n - 2, t)),
            None => Some((n - 1, test(self.stack[n - 2])?)),
        }
    }
    /// `==` or `===`.
    fn equal(&mut self, strict: bool) {
        let Some((at, test)) = self.constant_test(strict) else {
            return self.binary(if strict { Op::StrictEqR } else { Op::EqR });
        };
        let n = self.stack.len();
        let a = self.operand(at);
        let d = self.temp(n - 2);
        self.emit(match test {
            Test::Is(is) => Op::IsR(d, a, is),
            Test::Str(c) if strict => Op::StrictEqStr(d, a, c),
            Test::Str(c) => Op::EqStr(d, a, c),
        });
        self.result(2);
    }
    /// Negates the comparison just made.
    fn invert(&mut self) {
        match self.ops.last_mut() {
            Some(op) if let Op::EqR(d, a, b) = *op => *op = Op::NeR(d, a, b),
            Some(op) if let Op::StrictEqR(d, a, b) = *op => *op = Op::StrictNeR(d, a, b),
            _ => self.unary(Op::NotR),
        }
    }
    /// Jumps when the value on top is as `wanted`.
    fn branch(&mut self, mut wanted: bool, target: u32, long: bool) {
        let n = self.stack.len();
        while self.ops.len() > self.barrier
            && self.stack[n - 1] == Slot::Temp
            && let Some(&Op::NotR(d, a)) = self.ops.last()
            && d == self.temp(n - 1)
        {
            self.ops.pop();
            self.info.pop();
            wanted = !wanted;
            if a != d {
                self.stack[n - 1] = Slot::Var(a);
            }
        }
        // Together with the test before.
        if !long && self.ops.len() > self.barrier && self.stack[n - 1] == Slot::Temp {
            let top = self.temp(n - 1);
            let fused = match self.ops[self.ops.len() - 1] {
                Op::TypeIsR(d, a, t) if d == top => Some(Op::JumpType(a, t, wanted, 0)),
                Op::IsR(d, a, is) if d == top => Some(Op::JumpIs(a, is, wanted, 0)),
                Op::StrictEqStr(d, a, c) if d == top && wanted => Some(Op::JumpStrictEqStr(a, c, 0)),
                Op::StrictEqStr(d, a, c) if d == top => Some(Op::JumpStrictNeStr(a, c, 0)),
                Op::EqStr(d, a, c) if d == top && wanted => Some(Op::JumpEqStr(a, c, 0)),
                Op::EqStr(d, a, c) if d == top => Some(Op::JumpNeStr(a, c, 0)),
                _ => None,
            };
            if let Some(op) = fused {
                self.ops.pop();
                self.info.pop();
                self.stack.pop();
                self.flush();
                self.short.push((self.ops.len(), target));
                return self.emit(op);
            }
        }
        let op = if wanted { Op::BranchIf } else { Op::BranchIfNot };
        let v = self.operand(n - 1);
        self.stack.pop();
        self.flush();
        self.emit(op(v, target));
    }
    fn keep(&mut self, op: fn(u16, u32) -> Op, target: u32) {
        self.flush();
        self.stack.pop();
        self.emit(op(self.temp(self.stack.len()), target));
    }
    /// Clears the stack positions `from..to`.
    fn clear_from(&mut self, from: usize, to: usize) {
        for i in from..to {
            if self.stack[i] == Slot::Temp {
                self.emit(Op::Clear(self.temp(i)));
            }
        }
    }
    fn unary(&mut self, op: impl Fn(u16, u16) -> Op) {
        let n = self.stack.len();
        let a = self.operand(n - 1);
        self.emit(op(self.temp(n - 1), a));
        self.result(1);
    }
    fn push_from(&mut self, op: fn(u16, u32) -> Op, i: u32) {
        self.emit(op(self.temp(self.stack.len()), i));
        self.stack.push(Slot::Temp);
    }
    fn pop_to(&mut self, op: fn(u16, u32) -> Op, i: u32) {
        let v = self.operand(self.stack.len() - 1);
        self.emit(op(v, i));
        self.stack.pop();
    }

    /// Replaces the top `n` positions by copies of the old ones listed in `from`.
    fn permute(&mut self, n: usize, from: &[usize]) {
        let base = self.stack.len() - n;
        let old = self.stack.split_off(base);
        self.stack.extend(from.iter().map(|&i| old[i]));
        let mut moves: Vec<(u16, u16)> = Vec::new();
        for (to, &i) in from.iter().enumerate() {
            if old[i] == Slot::Temp && i != to {
                moves.push((self.temp(base + i), self.temp(base + to)));
            }
        }
        let stays = |r: u16| from.iter().enumerate().any(|(to, &i)| i == to && old[i] == Slot::Temp && r as usize == self.nvars as usize + base + i);
        let kept: Vec<u16> = moves.iter().map(|m| m.0).filter(|&r| stays(r)).collect();
        while !moves.is_empty() {
            // Something nobody else still has to read can be overwritten.
            let free = moves.iter().position(|m| !moves.iter().any(|o| o.0 == m.1));
            let Some(i) = free else {
                let (source, _) = moves[0];
                self.emit(Op::Take(self.scratch, source));
                moves.iter_mut().filter(|m| m.0 == source).for_each(|m| m.0 = self.scratch);
                continue;
            };
            let (source, to) = moves.swap_remove(i);
            let last = !kept.contains(&source) && !moves.iter().any(|m| m.0 == source);
            self.emit(if last { Op::Take(to, source) } else { Op::Copy(to, source) });
        }
        // What was dropped and not overwritten.
        for (i, s) in old.iter().enumerate() {
            if *s == Slot::Temp && !from.contains(&i) && !matches!(self.stack.get(base + i), Some(Slot::Temp)) {
                self.emit(Op::Clear(self.temp(base + i)));
            }
        }
    }

    fn call(&mut self, argc: u32) {
        let at = self.stack.len() - argc as usize - 2;
        let plain = self.stack[at] == Slot::Prim(Prim::Undefined);
        if plain {
            self.stack[at] = Slot::Temp;
        }
        (at..self.stack.len()).for_each(|i| self.settle(i));
        let r = self.temp(at);
        self.emit(if plain { Op::CallFunction(r, argc as u16) } else { Op::CallMethod(r, argc as u16) });
        self.result(argc as usize + 2);
    }

    /// Translates one instruction, after which the stack is `after` deep.
    fn op(&mut self, op: Op, after: usize, long: bool) {
        let n = self.stack.len();
        let short = |i: u32| u16::try_from(i).ok();
        match op {
            Op::Undef => self.stack.push(Slot::Prim(Prim::Undefined)),
            Op::Null => self.stack.push(Slot::Prim(Prim::Null)),
            Op::True => self.stack.push(Slot::Prim(Prim::True)),
            Op::False => self.stack.push(Slot::Prim(Prim::False)),
            Op::Uninit => self.stack.push(Slot::Prim(Prim::Uninit)),
            Op::Int(i) => self.stack.push(Slot::Int(i)),
            Op::Const(i) => self.stack.push(Slot::Const(i)),
            Op::This => self.stack.push(Slot::Var(THIS)),
            Op::PushNewTarget => self.stack.push(Slot::Var(NEW_TARGET)),
            // Whatever is left in the register is fine.
            Op::Reserve => self.stack.push(Slot::Temp),

            Op::GetLoc(i) => self.stack.push(Slot::Var(i as u16)),
            Op::GetLocCheck(i) => {
                self.emit(Op::CheckVar(i as u16));
                self.stack.push(Slot::Var(i as u16));
            }
            Op::PutLoc(i) => self.put_var(i as u16),
            Op::PutLocCheck(i) => {
                self.emit(Op::CheckVar(i as u16));
                self.put_var(i as u16);
            }
            Op::UninitLoc(i) => {
                self.flush_var(i as u16);
                self.emit(Op::LoadPrim(i as u16, Prim::Uninit));
            }
            Op::IncLoc(i) | Op::DecLoc(i) => {
                let i = i as u16;
                self.flush_var(i);
                self.emit(if matches!(op, Op::IncLoc(_)) { Op::IncR(i, i) } else { Op::DecR(i, i) });
            }
            Op::GetUp(i) => self.push_from(Op::LoadUp, i),
            Op::GetUpCheck(i) => self.push_from(Op::LoadUpCheck, i),
            Op::GetCell(i) => self.push_from(Op::LoadCell, i),
            Op::GetCellCheck(i) => self.push_from(Op::LoadCellCheck, i),
            Op::GetGlobal(i) => self.push_from(Op::LoadGlobal, i),
            Op::PutUp(i) | Op::InitUp(i) => self.pop_to(Op::StoreUp, i),
            Op::PutCell(i) => self.pop_to(Op::StoreCell, i),

            Op::Drop => self.permute(1, &[]),
            Op::Dup => self.permute(1, &[0, 0]),
            Op::Dup2 => self.permute(2, &[0, 1, 0, 1]),
            Op::Dup3 => self.permute(3, &[0, 1, 2, 0, 1, 2]),
            Op::Swap => self.permute(2, &[1, 0]),
            Op::Nip => self.permute(2, &[1]),
            Op::Insert2 => self.permute(2, &[1, 0, 1]),
            Op::Insert3 => self.permute(3, &[2, 0, 1, 2]),
            Op::Insert4 => self.permute(4, &[3, 0, 1, 2, 3]),
            Op::Perm3 => self.permute(3, &[1, 0, 2]),
            Op::Perm4 => self.permute(4, &[2, 0, 1, 3]),
            Op::Perm5 => self.permute(5, &[3, 0, 1, 2, 4]),
            Op::Pick(i) => {
                let at = n - 1 - i as usize;
                match self.stack[at] {
                    Slot::Temp => {
                        self.emit(Op::Copy(self.temp(n), self.temp(at)));
                        self.stack.push(Slot::Temp);
                    }
                    s => self.stack.push(s),
                }
            }

            Op::GetField(i) if let Some(i) = short(i) => {
                let o = self.operand(n - 1);
                self.emit(Op::Field(self.temp(n - 1), o, i));
                self.result(1);
            }
            Op::GetField2(i) if let Some(i) = short(i) => {
                let o = self.operand(n - 1);
                self.emit(Op::Field(self.temp(n), o, i));
                self.stack.push(Slot::Temp);
            }
            Op::PutField(i) if let Some(i) = short(i) => {
                let (o, v) = (self.operand(n - 2), self.operand(n - 1));
                self.emit(Op::SetField(o, v, i));
                self.stack.truncate(n - 2);
            }
            Op::GetLength => self.unary(Op::Length),
            Op::GetIndex => self.binary(Op::Index),
            Op::GetIndex2 | Op::GetIndex3 => {
                let (o, k) = (self.operand(n - 2), self.operand(n - 1));
                self.stack.truncate(after - 1);
                self.emit(Op::Index(self.temp(after - 1), o, k));
                self.stack.push(Slot::Temp);
            }
            Op::PutIndex => {
                let (o, k, v) = (self.operand(n - 3), self.operand(n - 2), self.operand(n - 1));
                self.emit(Op::SetIndex(o, k, v));
                self.stack.truncate(n - 3);
            }
            Op::ToKey2 => {
                // A key that needs no conversion; `null[0] += 1` still throws when read.
                if !matches!(self.stack[n - 1], Slot::Int(0..) | Slot::Const(_)) {
                    let o = self.operand(n - 2);
                    self.settle(n - 1);
                    self.emit(Op::CheckKey(o, self.temp(n - 1)));
                }
            }

            Op::Call(argc) => self.call(argc),
            Op::New(argc) => {
                (n - argc as usize - 2..n).for_each(|i| self.settle(i));
                self.emit(Op::NewR(self.temp(n - argc as usize - 2), argc as u16));
                self.result(argc as usize + 2);
            }

            Op::Add => self.binary_int(Op::AddR, Op::AddK),
            Op::Sub => self.binary_int(Op::SubR, Op::SubK),
            Op::Mul => self.binary_int(Op::MulR, Op::MulK),
            Op::Div => self.binary_int(Op::DivR, Op::DivK),
            Op::Mod => self.binary_int(Op::ModR, Op::ModK),
            Op::Shl => self.binary_int(Op::ShlR, Op::ShlK),
            Op::Shr => self.binary_int(Op::ShrR, Op::ShrK),
            Op::UShr => self.binary_int(Op::UShrR, Op::UShrK),
            Op::BitAnd => self.binary_int(Op::BitAndR, Op::BitAndK),
            Op::BitOr => self.binary_int(Op::BitOrR, Op::BitOrK),
            Op::BitXor => self.binary_int(Op::BitXorR, Op::BitXorK),
            Op::Lt => self.binary(Op::LtR),
            Op::Le => self.binary(Op::LeR),
            Op::Gt => self.binary(Op::GtR),
            Op::Ge => self.binary(Op::GeR),
            Op::Eq => self.equal(false),
            Op::StrictEq => self.equal(true),
            Op::Ne | Op::StrictNe => {
                self.equal(op == Op::StrictNe);
                self.invert();
            }
            Op::Not => self.unary(Op::NotR),
            Op::TypeIs(t) => self.unary(|d, a| Op::TypeIsR(d, a, t)),
            Op::Inc => self.unary(Op::IncR),
            Op::Dec => self.unary(Op::DecR),
            Op::PostInc | Op::PostDec => {
                let v = self.operand(n - 1);
                let (old, new) = (self.temp(n - 1), self.temp(n));
                self.emit(if op == Op::PostInc { Op::PostIncR(old, new, v) } else { Op::PostDecR(old, new, v) });
                self.result(1);
                self.stack.push(Slot::Temp);
            }

            Op::JumpIf(l) => self.branch(true, l, long),
            Op::JumpIfNot(l) => self.branch(false, l, long),
            Op::JumpNotLt(l) => self.compare_jump(Op::JumpNotLtR, Op::JumpNotLtK, Op::LtR, l, long),
            Op::JumpNotLe(l) => self.compare_jump(Op::JumpNotLeR, Op::JumpNotLeK, Op::LeR, l, long),
            Op::JumpNotGt(l) => self.compare_jump(Op::JumpNotGtR, Op::JumpNotGtK, Op::GtR, l, long),
            Op::JumpNotGe(l) => self.compare_jump(Op::JumpNotGeR, Op::JumpNotGeK, Op::GeR, l, long),
            Op::JumpNotStrictEq(l) if self.constant_test(true).is_some() => {
                self.equal(true);
                self.branch(false, l, long);
            }
            Op::JumpNotStrictNe(l) if self.constant_test(true).is_some() => {
                self.equal(true);
                self.branch(true, l, long);
            }
            Op::JumpNotStrictEq(l) => {
                self.compare_jump(Op::JumpNotStrictEqR, Op::JumpNotStrictEqK, Op::StrictEqR, l, long)
            }
            Op::JumpNotStrictNe(l) => {
                self.compare_jump(Op::JumpNotStrictNeR, Op::JumpNotStrictNeK, Op::StrictNeR, l, long)
            }

            Op::JumpIfKeep(l) => self.keep(Op::KeepIf, l),
            Op::JumpIfNotKeep(l) => self.keep(Op::KeepIfNot, l),
            Op::JumpIfNotNullishKeep(l) => self.keep(Op::KeepIfNotNullish, l),

            Op::Return => {
                let v = self.operand(n - 1);
                self.clear_from(0, n - 1);
                self.emit(Op::ReturnR(v));
            }
            Op::ReturnUndef => {
                self.clear_from(0, n);
                self.emit(op);
            }
            // The analysis took care of handlers.
            Op::PushHandler { .. } => self.flush(),
            Op::PopHandler => {}
            Op::Unwind => {
                self.clear_from(after, n);
                self.stack.truncate(after);
            }
            // Works on the stack registers.
            op => {
                self.flush();
                self.emit(op);
                self.stack.clear();
                self.stack.resize(after, Slot::Temp);
            }
        }
    }
}
