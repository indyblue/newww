//! AST to bytecode.
//!
//! One pass, no separate resolver: variable accesses are emitted against binding ids, and once a
//! function is complete `finish` knows which bindings closures captured and gives them frame slots or
//! heap cells. The instructions are rewritten to use those when the function first runs.

use crate::atom::Atom;
use crate::bytecode::*;
use crate::ic::Ic;
use crate::lower::target_mut;
use crate::string::JsStr;
use crate::value::{JsType, Value};
use nw_syntax::ast::*;
use rustc_hash::{FxHashMap, FxHashSet};
use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;

type Label = u32;
type Res<T = ()> = Result<T, String>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum BindKind {
    Var,
    CatchParam,
    Param(u32),
    Let,
    Const,
    /// Own name of a function expression: assignment is ignored, or throws in strict mode.
    FnName,
    Special,
    Hidden,
}

struct Binding {
    kind: BindKind,
    captured: bool,
    /// Has a temporal dead zone.
    tdz: bool,
    /// The initializer has been emitted, so later code in the same function needs no check.
    init: bool,
    /// Switch cases can be entered past a declaration, so always check.
    in_switch: bool,
    /// Some access is checked, so the dead zone must really be set up.
    checked: bool,
    slot: u32,
}

/// Variable as seen from the function being compiled.
#[derive(Clone, Copy, PartialEq, Debug)]
enum VarRef {
    Bind(u32),
    Up(u32),
}

struct Up {
    capture: Capture,
    kind: EvalNameKind,
    /// Only known when compiling for a debugger
    name: Option<Name>,
}

#[derive(Clone, Copy)]
struct DynScope {
    binding: u32,
    is_with: bool,
}

#[derive(Default)]
struct ScopeInfo {
    names: FxHashMap<Name, u32>,
    dynamic: Option<DynScope>,
    /// `var` scope of the function.
    is_var_scope: bool,
    /// Its latest entry in `DebugInfo::scopes`
    debug: Option<u32>,
}

enum Target {
    Var(VarRef, EvalNameKind),
    Global,
}

/// What a name refers to, with the dynamic scopes to try first.
struct Resolved {
    dynamic: Vec<(VarRef, bool)>,
    target: Target,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Special {
    This,
    NewTarget,
    Home,
    Func,
}
const SPECIAL_NAMES: [&str; 4] = ["this", "new.target", "*home*", "*func*"];

enum Block {
    /// Target of break and continue.
    Loop { labels: Vec<Name>, brk: Label, cont: Label },
    /// Target of break only; `labels` empty for switch.
    Breakable { labels: Vec<Name>, brk: Label, is_switch: bool },
    /// Stack: [iter next], with a handler installed.
    ForOf { is_async: bool },
    /// Stack: [enumerator].
    ForIn,
    /// Handler installed, nothing else.
    Try,
    /// Handler installed, and `finally` code to run.
    Finally(Label),
    /// Inside a finally block. Stack: [return address].
    InFinally,
    /// Array destructuring. Stack: [iter next], with a handler.
    Destructure,
    /// Scope with `using` declarations: a binding with its resources, and a handler.
    Using { scope: u32, is_async: bool },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BindMode {
    Init,
    Assign,
}

/// Prepared assignment target; its parts are on the stack.
enum LValue {
    Ident { name: Name, has_ref: bool },
    Field(Atom),
    Index,
    Private,
    Super,
    /// Annex B `f() = 1`.
    Invalid,
}

impl LValue {
    fn depth(&self) -> u32 {
        match self {
            LValue::Ident { has_ref, .. } => *has_ref as u32,
            LValue::Field(_) => 1,
            LValue::Index | LValue::Private => 2,
            LValue::Super => 3,
            LValue::Invalid => 0,
        }
    }
}

#[derive(Default)]
struct Func {
    ops: Vec<Op>,
    consts: Vec<Value>,
    const_ids: FxHashMap<ConstKey, u32>,
    atoms: Vec<Atom>,
    atom_ids: FxHashMap<Atom, u32>,
    ics: Vec<Atom>,
    children: Vec<FunctionCode>,
    literals: Vec<ObjectLit>,
    regexes: Vec<RegexLit>,
    templates: Vec<TemplateLit>,
    eval_scopes: Vec<EvalScope>,
    ups: Vec<Up>,
    bindings: Vec<Binding>,
    scopes: Vec<ScopeInfo>,
    labels: Vec<u32>,
    /// Instruction index of the last bound label, to stop peephole merging across it.
    barrier: usize,
    blocks: Vec<Block>,
    lines: Vec<(u32, u32)>,
    specials: [Option<u32>; 4],
    arguments: Option<u32>,
    fn_name: Option<u32>,
    self_name: Option<Name>,
    strict: bool,
    is_arrow: bool,
    is_async: bool,
    is_generator: bool,
    is_derived: bool,
    /// Code outside any function: `arguments` is an ordinary name.
    is_program: bool,
    is_module: bool,
    is_field_init: bool,
    /// Compiling the parameter list.
    in_params: bool,
    simple_params: bool,
    nparams: u32,
    /// Bindings of simple parameters by position, None when shadowed by a duplicate.
    param_binds: Vec<Option<u32>>,
    /// Hidden binding with the completion value of a script or eval.
    completion: Option<u32>,
    has_super_prop: bool,
    globals: GlobalDecls,
    var_object: Option<u32>,
    debug: Option<Box<DebugInfo>>,
}

#[derive(PartialEq, Eq, Hash)]
enum ConstKey {
    Str(WStr),
    Num(u64),
    Big(Rc<str>),
}

pub(crate) struct EvalContext<'a> {
    pub scope: &'a EvalScope,
}

pub(crate) struct Compiler<'a> {
    source: Rc<Source>,
    funcs: Vec<Func>,
    /// Names of the code around a direct eval, which become its captured variables.
    outer: &'a [EvalName],
    outer_scope: Option<&'a EvalScope>,
    /// Short-circuit targets of the enclosing optional chains.
    chains: Vec<Label>,
    pending_labels: Vec<Name>,
    /// Own name for the function expression about to be compiled.
    self_name_next: Option<Name>,
}

fn wstr(s: &WStr) -> JsStr {
    JsStr::from_utf16(s)
}

/// Compiles a script, module or eval.
pub(crate) fn compile_program(program: &Program, source: &Rc<Source>, eval: Option<EvalContext>) -> Res<FunctionCode> {
    let scope = eval.map(|e| e.scope);
    // Module imports are captured variables, like the surroundings of an eval.
    let imports: Vec<EvalName> = program.module.iter().flat_map(|m| &m.imports).enumerate().map(|(i, e)| EvalName {
        name: e.local.clone(),
        kind: EvalNameKind::Const { silent: false, check: true },
        cell: Capture::Up(i as u32),
    }).collect();
    let outer = scope.map(|s| s.names.clone());
    let mut c = Compiler {
        source: source.clone(),
        funcs: Vec::new(),
        outer: outer.as_ref().map_or(&imports, |v| v.as_slice()),
        outer_scope: scope,
        chains: Vec::new(),
        pending_labels: Vec::new(),
        self_name_next: None,
    };
    c.program(program)
}

impl Compiler<'_> {
    fn f(&mut self) -> &mut Func {
        let n = self.funcs.len() - 1;
        &mut self.funcs[n]
    }

    // ------------------------------------------------------------ emission

    fn emit(&mut self, op: Op) {
        self.f().ops.push(op);
    }
    fn mark(&mut self, pos: u32) {
        let f = self.f();
        let at = f.ops.len() as u32;
        match f.lines.last_mut() {
            Some(l) if l.0 == at => l.1 = pos,
            Some(l) if l.1 == pos => {}
            _ => f.lines.push((at, pos)),
        }
    }
    fn emit_at(&mut self, pos: u32, op: Op) {
        self.mark(pos);
        self.emit(op);
    }
    fn label(&mut self) -> Label {
        let f = self.f();
        f.labels.push(u32::MAX);
        f.labels.len() as u32 - 1
    }
    fn bind_label(&mut self, l: Label) {
        let f = self.f();
        f.labels[l as usize] = f.ops.len() as u32;
        f.barrier = f.ops.len();
    }
    fn atom(&mut self, a: &Atom) -> u32 {
        let f = self.f();
        if let Some(&i) = f.atom_ids.get(a) {
            return i;
        }
        f.atoms.push(a.clone());
        let i = f.atoms.len() as u32 - 1;
        f.atom_ids.insert(a.clone(), i);
        i
    }
    fn atom_str(&mut self, s: &str) -> u32 {
        self.atom(&Atom::from(s))
    }
    fn atom16(&mut self, s: &str) -> Res<u16> {
        u16::try_from(self.atom_str(s)).map_err(|_| "too many names in a function using dynamic scopes".to_string())
    }
    fn ic(&mut self, a: &Atom) -> u32 {
        let f = self.f();
        f.ics.push(a.clone());
        f.ics.len() as u32 - 1
    }
    fn push_const(&mut self, key: ConstKey, v: impl FnOnce() -> Value) {
        let f = self.f();
        let i = match f.const_ids.get(&key) {
            Some(&i) => i,
            None => {
                f.consts.push(v());
                let i = f.consts.len() as u32 - 1;
                f.const_ids.insert(key, i);
                i
            }
        };
        self.emit(Op::Const(i));
    }
    fn string(&mut self, s: &WStr) {
        self.push_const(ConstKey::Str(s.clone()), || {
            // Interned, because literals are often used as keys and compared.
            Value::String(Atom::from_js(&wstr(s)).as_str().clone())
        });
    }
    fn string_lit(&mut self, s: &str) {
        self.string(&s.encode_utf16().collect::<Vec<_>>().into());
    }
    fn number(&mut self, n: f64) {
        match Value::num(n) {
            Value::Int(i) => self.emit(Op::Int(i as i32)),
            v => self.push_const(ConstKey::Num(n.to_bits()), || v),
        }
    }
    fn message(&mut self, s: &str) -> u32 {
        let f = self.f();
        f.consts.push(Value::str(s));
        f.consts.len() as u32 - 1
    }

    // ------------------------------------------------------------ bindings

    fn new_binding(&mut self, kind: BindKind, tdz: bool) -> u32 {
        // A debugger reaches variables through their cells.
        let captured = self.source.debug && kind != BindKind::Hidden;
        let f = self.f();
        f.bindings.push(Binding {
            kind,
            captured,
            tdz,
            init: false,
            in_switch: false,
            checked: false,
            slot: 0,
        });
        f.bindings.len() as u32 - 1
    }
    fn hidden(&mut self) -> u32 {
        self.new_binding(BindKind::Hidden, false)
    }
    fn declare(&mut self, name: &Name, kind: BindKind, tdz: bool) -> u32 {
        let b = self.new_binding(kind, tdz);
        let f = self.f();
        let n = f.scopes.len() - 1;
        f.scopes[n].names.insert(name.clone(), b);
        b
    }

    fn name_kind(b: &Binding, strict: bool) -> EvalNameKind {
        match b.kind {
            BindKind::Const => EvalNameKind::Const { silent: false, check: b.tdz },
            BindKind::FnName => EvalNameKind::Const { silent: !strict, check: false },
            BindKind::Special => EvalNameKind::Special,
            BindKind::Let => EvalNameKind::Var { check: b.tdz, lexical: true },
            BindKind::CatchParam => EvalNameKind::CatchParam,
            _ => EvalNameKind::Var { check: b.tdz, lexical: false },
        }
    }

    /// Makes binding `b` of function `level` usable from the current function.
    fn import(&mut self, level: usize, b: u32) -> VarRef {
        let top = self.funcs.len() - 1;
        if level == top {
            return VarRef::Bind(b);
        }
        let strict = self.funcs[level].strict;
        let bind = &mut self.funcs[level].bindings[b as usize];
        bind.captured = true;
        // A closure made after initialization never sees the dead zone.
        let mut kind = Self::name_kind(bind, strict);
        if let EvalNameKind::Var { check, .. } | EvalNameKind::Const { check, .. } = &mut kind {
            *check = bind.tdz && (!bind.init || bind.in_switch);
        }
        self.import_capture(level, Capture::Local(b), kind)
    }
    fn import_capture(&mut self, level: usize, capture: Capture, kind: EvalNameKind) -> VarRef {
        let mut cap = capture;
        for l in level + 1..self.funcs.len() {
            let ups = &mut self.funcs[l].ups;
            let same = |c: &Capture| match (c, &cap) {
                (Capture::Local(a), Capture::Local(b)) | (Capture::Up(a), Capture::Up(b)) => a == b,
                _ => false,
            };
            let i = match ups.iter().position(|u| same(&u.capture)) {
                Some(i) => {
                    // Once unchecked is not always unchecked: hoisted functions come first.
                    if let (
                        EvalNameKind::Var { check, .. } | EvalNameKind::Const { check, .. },
                        EvalNameKind::Var { check: c2, .. } | EvalNameKind::Const { check: c2, .. },
                    ) = (&mut ups[i].kind, kind)
                    {
                        *check |= c2;
                    }
                    i
                }
                None => {
                    ups.push(Up { capture: cap, kind, name: None });
                    ups.len() - 1
                }
            };
            cap = Capture::Up(i as u32);
        }
        match cap {
            Capture::Up(i) => VarRef::Up(i),
            Capture::Local(b) => VarRef::Bind(b),
        }
    }

    fn special_binding(&mut self, level: usize, s: Special) -> u32 {
        if let Some(b) = self.funcs[level].specials[s as usize] {
            return b;
        }
        let f = &mut self.funcs[level];
        let derived_this = s == Special::This && f.is_derived;
        f.bindings.push(Binding {
            kind: BindKind::Special,
            captured: false,
            tdz: derived_this,
            init: false,
            in_switch: true,
            checked: derived_this,
            slot: 0,
        });
        let b = f.bindings.len() as u32 - 1;
        f.specials[s as usize] = Some(b);
        b
    }

    /// Pushes `this`, `new.target`, the home object or the active function. `raw` skips the
    /// check for an uninitialized `this`.
    fn special(&mut self, s: Special, raw: bool) {
        let v = self.special_ref(s);
        match v {
            None => self.emit(match s {
                Special::This => Op::This,
                Special::NewTarget => Op::PushNewTarget,
                Special::Home => Op::PushHome,
                Special::Func => Op::PushFunc,
            }),
            Some((v, derived)) => {
                self.emit(match v {
                    VarRef::Bind(b) => Op::GetBind(b),
                    VarRef::Up(u) => Op::GetUp(u),
                });
                if derived && !raw {
                    self.emit(Op::CheckThis);
                }
            }
        }
    }
    /// None: available directly in the current frame. The flag tells that the value may be
    /// uninitialized.
    fn special_ref(&mut self, s: Special) -> Option<(VarRef, bool)> {
        let top = self.funcs.len() - 1;
        let mut level = top;
        while self.funcs[level].is_arrow && level > 0 {
            level -= 1;
        }
        if level == 0 && (self.outer_scope.is_some()) && self.funcs[0].is_program {
            let name = SPECIAL_NAMES[s as usize];
            if let Some(i) = self.outer.iter().position(|n| n.kind == EvalNameKind::Special && *n.name == *name) {
                let v = self.import_capture(0, Capture::Up(i as u32), EvalNameKind::Special);
                let v = if top == 0 { VarRef::Up(i as u32) } else { v };
                return Some((v, s == Special::This));
            }
        }
        let derived = s == Special::This && self.funcs[level].is_derived;
        if level == top && !derived {
            return None;
        }
        let b = self.special_binding(level, s);
        Some((self.import(level, b), derived))
    }

    fn arguments_binding(&mut self, level: usize) -> u32 {
        if let Some(b) = self.funcs[level].arguments {
            return b;
        }
        let captured = self.source.debug;
        let f = &mut self.funcs[level];
        f.bindings.push(Binding {
            kind: BindKind::Var,
            captured,
            tdz: false,
            init: true,
            in_switch: false,
            checked: false,
            slot: 0,
        });
        let b = f.bindings.len() as u32 - 1;
        f.arguments = Some(b);
        if !f.strict && f.simple_params {
            for b in f.param_binds.iter().flatten() {
                f.bindings[*b as usize].captured = true;
            }
        }
        b
    }
    fn fn_name_binding(&mut self, level: usize) -> u32 {
        if let Some(b) = self.funcs[level].fn_name {
            return b;
        }
        let captured = self.source.debug;
        let f = &mut self.funcs[level];
        f.bindings.push(Binding {
            kind: BindKind::FnName,
            captured,
            tdz: false,
            init: true,
            in_switch: false,
            checked: false,
            slot: 0,
        });
        let b = f.bindings.len() as u32 - 1;
        f.fn_name = Some(b);
        b
    }

    fn resolve(&mut self, name: &str) -> Resolved {
        let r = self.resolve_inner(name);
        if let Target::Var(v, _) = r.target {
            self.name_capture(v, name);
        }
        r
    }
    fn resolve_inner(&mut self, name: &str) -> Resolved {
        let mut dynamic = Vec::new();
        for level in (0..self.funcs.len()).rev() {
            for s in (0..self.funcs[level].scopes.len()).rev() {
                let scope = &self.funcs[level].scopes[s];
                let found = scope.names.get(name).copied();
                if let Some(b) = found {
                    let kind = Self::name_kind(&self.funcs[level].bindings[b as usize], self.funcs[level].strict);
                    let v = self.import(level, b);
                    let kind = match v {
                        VarRef::Up(u) => self.f().ups[u as usize].kind,
                        VarRef::Bind(_) => kind,
                    };
                    return Resolved { dynamic, target: Target::Var(v, kind) };
                }
                if let Some(d) = scope.dynamic {
                    let v = self.import(level, d.binding);
                    dynamic.push((v, d.is_with));
                }
            }
            let f = &self.funcs[level];
            if name == "arguments" && !f.is_arrow && !f.is_program && !f.is_field_init {
                let b = self.arguments_binding(level);
                let v = self.import(level, b);
                return Resolved {
                    dynamic,
                    target: Target::Var(v, EvalNameKind::Var { check: false, lexical: false }),
                };
            }
            if f.self_name.as_deref() == Some(name) {
                let strict = f.strict;
                let b = self.fn_name_binding(level);
                let v = self.import(level, b);
                return Resolved { dynamic, target: Target::Var(v, EvalNameKind::Const { silent: !strict, check: false }) };
            }
        }
        for i in 0..self.outer.len() {
            let n = &self.outer[i];
            let kind = n.kind;
            match kind {
                EvalNameKind::With | EvalNameKind::VarObject => {
                    let v = self.import_outer(i as u32, kind);
                    dynamic.push((v, kind == EvalNameKind::With));
                }
                EvalNameKind::Var { .. } | EvalNameKind::CatchParam | EvalNameKind::Const { .. } if *n.name == *name => {
                    let v = self.import_outer(i as u32, kind);
                    return Resolved { dynamic, target: Target::Var(v, kind) };
                }
                _ => {}
            }
        }
        Resolved { dynamic, target: Target::Global }
    }
    fn import_outer(&mut self, i: u32, kind: EvalNameKind) -> VarRef {
        if self.funcs.len() == 1 { VarRef::Up(i) } else { self.import_capture(0, Capture::Up(i), kind) }
    }

    fn needs_check(&mut self, v: VarRef, kind: EvalNameKind) -> bool {
        match v {
            VarRef::Bind(b) => {
                let b = &mut self.f().bindings[b as usize];
                let c = b.tdz && (!b.init || b.in_switch);
                b.checked |= c;
                c
            }
            VarRef::Up(_) => match kind {
                EvalNameKind::Var { check, .. } | EvalNameKind::Const { check, .. } => check,
                _ => false,
            },
        }
    }
    fn get_ref(&mut self, v: VarRef, check: bool) {
        self.emit(match (v, check) {
            (VarRef::Bind(b), false) => Op::GetBind(b),
            (VarRef::Bind(b), true) => Op::GetBindCheck(b),
            (VarRef::Up(u), false) => Op::GetUp(u),
            (VarRef::Up(u), true) => Op::GetUpCheck(u),
        });
    }

    /// Emits `make(atom, label)` for each dynamic scope that may hold `name`.
    fn dynamic_ops(&mut self, name: &str, dynamic: &[(VarRef, bool)], end: Label, with: fn(u16, u32) -> Op, var: fn(u16, u32) -> Op) -> Res {
        let atom = if dynamic.is_empty() { 0 } else { self.atom16(name)? };
        for &(v, is_with) in dynamic {
            self.get_ref(v, false);
            self.emit(if is_with { with(atom, end) } else { var(atom, end) });
        }
        Ok(())
    }

    fn get_target(&mut self, name: &str, t: &Target, typeof_: bool) {
        match t {
            Target::Var(v, kind) => {
                let c = self.needs_check(*v, *kind);
                self.get_ref(*v, c);
            }
            Target::Global => {
                if name == "undefined" {
                    self.emit(Op::Undef);
                    return;
                }
                let i = self.ic(&Atom::from(name));
                self.emit(if typeof_ { Op::GetGlobalOrUndef(i) } else { Op::GetGlobal(i) });
            }
        }
    }
    fn get_name(&mut self, name: &str, typeof_: bool) -> Res {
        let r = self.resolve(name);
        let end = self.label();
        self.dynamic_ops(name, &r.dynamic, end, |atom, jump| Op::WithGet { atom, jump }, |atom, jump| {
            Op::VarGet { atom, jump }
        })?;
        self.get_target(name, &r.target, typeof_);
        if !r.dynamic.is_empty() {
            self.bind_label(end);
        }
        Ok(())
    }

    /// [v ->] plain assignment to a resolved non-dynamic target.
    fn put_target(&mut self, name: &str, t: &Target) {
        match t {
            Target::Var(v, kind) => {
                let check = self.needs_check(*v, *kind);
                if let EvalNameKind::Const { silent, .. } = kind {
                    if *silent {
                        self.emit(Op::Drop);
                    } else {
                        if check {
                            self.get_ref(*v, true);
                        }
                        let a = self.atom_str(name);
                        self.emit(Op::ThrowConst(a));
                    }
                    return;
                }
                self.emit(match (*v, check) {
                    (VarRef::Bind(b), false) => Op::PutBind(b),
                    (VarRef::Bind(b), true) => Op::PutBindCheck(b),
                    (VarRef::Up(u), false) => Op::PutUp(u),
                    (VarRef::Up(u), true) => Op::PutUpCheck(u),
                });
            }
            Target::Global => {
                let i = self.ic(&Atom::from(name));
                self.emit(Op::PutGlobal(i));
            }
        }
    }
    /// [v ->] assignment to a name.
    fn put_name(&mut self, name: &Name) -> Res {
        let r = self.resolve(name);
        if r.dynamic.is_empty() {
            self.put_target(name, &r.target);
            return Ok(());
        }
        let lv = self.prepare_name(name)?;
        self.emit(Op::Swap);
        self.put_lvalue(&lv, false)
    }
    /// [v ->] first assignment of a declared binding in the current scope.
    fn init_name(&mut self, name: &Name) {
        let r = self.resolve(name);
        match r.target {
            Target::Var(VarRef::Bind(b), _) => {
                self.emit(Op::InitBind(b));
                self.f().bindings[b as usize].init = true;
            }
            Target::Var(VarRef::Up(u), _) => self.emit(Op::InitUp(u)),
            Target::Global => {
                let i = self.ic(&Atom::from(&**name));
                self.emit(Op::InitGlobalLex(i));
            }
        }
    }

    // ------------------------------------------------------------ scopes

    fn push_scope(&mut self) {
        self.f().scopes.push(ScopeInfo::default());
    }
    fn pop_scope(&mut self) {
        self.f().scopes.pop();
    }
    fn declare_lexicals(&mut self, scope: &Scope, in_switch: bool) {
        for d in &scope.decls {
            let (kind, tdz) = match d.kind {
                DeclKind::Const => (BindKind::Const, true),
                DeclKind::Let | DeclKind::Class => (BindKind::Let, true),
                DeclKind::Function => (BindKind::Let, false),
                DeclKind::CatchParam => (BindKind::CatchParam, false),
            };
            let b = self.declare(&d.name, kind, tdz);
            self.f().bindings[b as usize].in_switch = in_switch;
            if self.f().is_module && self.funcs.len() == 1 && self.f().scopes.len() == 2 {
                // Module cells exist before the code runs and must not be replaced.
                if tdz {
                    self.emit(Op::Uninit);
                    self.emit(Op::PutBind(b));
                }
            } else {
                self.emit(Op::UninitBind(b));
            }
        }
    }
    /// Instantiates function declarations at the start of their block.
    fn hoist_functions(&mut self, body: &[Stmt], top_level: bool) -> Res {
        for s in body {
            let mut s = s;
            while let StmtKind::Labeled { body, .. } = &s.kind {
                s = body;
            }
            let StmtKind::Function { func, .. } = &s.kind else { continue };
            let name = func.name.clone().unwrap_or_else(|| "".into());
            let hint = if &*name == "*default*" { Some(JsStr::from("default")) } else { None };
            let i = self.function(func, hint)?;
            self.emit(Op::Closure(i));
            if top_level && self.f().is_program && !self.f().is_module && !self.vars_are_local() {
                self.define_eval_or_global_function(&name)?;
            } else {
                // Not through `with` or eval scopes: the declaration's own binding.
                match self.resolve(&name).target {
                    Target::Var(VarRef::Bind(b), _) => {
                        self.emit(Op::InitBind(b));
                        self.f().bindings[b as usize].init = true;
                    }
                    _ => self.put_name(&name)?,
                }
            }
        }
        Ok(())
    }
    fn vars_are_local(&self) -> bool {
        self.funcs.len() > 1 || self.funcs[0].strict && self.outer_scope.is_some() || self.funcs[0].is_module
    }
    /// Index in `outer` of the variable object that receives eval `var`s.
    fn eval_var_object(&self) -> Option<u32> {
        let s = self.outer_scope?;
        if s.global_vars {
            return None;
        }
        self.outer.iter().position(|n| n.kind == EvalNameKind::VarObject).map(|i| i as u32)
    }
    /// Existing parameter or `var` of the function around a direct eval.
    fn outer_var(&self, a: &Atom) -> Option<u32> {
        self.outer
            .iter()
            .take_while(|n| n.kind != EvalNameKind::FunctionScope)
            .position(|n| matches!(n.kind, EvalNameKind::Var { lexical: false, .. }) && a.as_str().eq_str(&n.name))
            .map(|i| i as u32)
    }
    fn define_eval_or_global_function(&mut self, name: &Name) -> Res {
        let a = self.atom_str(name);
        if self.eval_var_object().is_some() && let Some(i) = self.outer_var(&Atom::from(&**name)) {
            self.emit(Op::PutUp(i));
            return Ok(());
        }
        match self.eval_var_object() {
            Some(i) => {
                self.emit(Op::GetUp(i));
                self.emit(Op::Swap);
                self.emit(Op::DefineVar(a));
            }
            None => self.emit(Op::DefineGlobalFunc(a)),
        }
        Ok(())
    }

    // ------------------------------------------------------------ programs

    fn program(&mut self, p: &Program) -> Res<FunctionCode> {
        let is_module = p.kind == ProgramKind::Module;
        let is_eval = p.kind == ProgramKind::Eval;
        let mut f = Func {
            strict: p.strict,
            is_program: true,
            is_module,
            is_async: is_module,
            simple_params: true,
            ..Func::default()
        };
        f.scopes.push(ScopeInfo { is_var_scope: true, ..ScopeInfo::default() });
        self.funcs.push(f);
        self.start_debugging();
        if is_eval && let Some(s) = self.outer_scope {
            self.check_eval_conflicts(p, s)?;
        }
        if self.vars_are_local() {
            for v in &p.var_names {
                self.declare(v, BindKind::Var, false);
            }
        }
        if !is_module {
            let c = self.hidden();
            self.f().completion = Some(c);
        }
        if !self.vars_are_local() {
            self.declare_program_vars(p, is_eval)?;
        }
        if p.kind == ProgramKind::Script {
            let lex = p.scope.decls.iter().map(|d| (Atom::from(&*d.name), d.kind == DeclKind::Const)).collect();
            self.f().globals.lexicals = lex;
        } else {
            self.push_scope();
            self.declare_lexicals(&p.scope, false);
        }
        self.hoist_functions(&p.body, true)?;
        if is_module {
            self.emit(Op::ModuleBody);
        }
        self.debug_stop(StatementKind::Entry, 0);
        self.statements_with_resources(&p.body)?;
        match self.f().completion {
            Some(c) => {
                self.emit(Op::GetBind(c));
                self.emit(Op::Return);
            }
            None => self.emit(Op::ReturnUndef),
        }
        let mut cells = Vec::new();
        if is_module {
            let f = self.f();
            for s in &f.scopes {
                for (n, b) in &s.names {
                    f.bindings[*b as usize].captured = true;
                    cells.push((n.clone(), *b));
                }
            }
        }
        let (mut code, slots) = self.finish(JsStr::empty(), 0, Span { start: 0, end: self.source.text.len() as u32 })?;
        code.module_cells = cells.into_iter().map(|(n, b)| (n, slots[b as usize])).collect();
        Ok(code)
    }

    fn check_eval_conflicts(&mut self, p: &Program, s: &EvalScope) -> Res {
        if p.strict {
            return Ok(());
        }
        let declared = declared_vars(&p.body);
        for v in &p.var_names {
            if s.in_params
                && self.outer.iter().take_while(|n| n.kind != EvalNameKind::FunctionScope).any(|n| n.name == *v)
            {
                return Err(format!("Identifier '{v}' has already been declared"));
            }
            for n in self.outer {
                match n.kind {
                    EvalNameKind::VarObject if !s.global_vars => break,
                    EvalNameKind::Var { lexical: true, .. } | EvalNameKind::Const { silent: false, .. }
                        if n.name == *v =>
                    {
                        // Annex B functions are just not hoisted then.
                        if declared.contains(&**v) {
                            return Err(format!("Identifier '{v}' has already been declared"));
                        }
                    }
                    EvalNameKind::FunctionScope => break,
                    _ => {}
                }
            }
            if s.forbid_arguments && &**v == "arguments" {
                return Err("'arguments' is not allowed here".into());
            }
        }
        Ok(())
    }

    fn declare_program_vars(&mut self, p: &Program, is_eval: bool) -> Res {
        let mut fns: Vec<Atom> = Vec::new();
        let mut fn_names = FxHashSet::default();
        for s in &p.body {
            let mut s = s;
            while let StmtKind::Labeled { body, .. } = &s.kind {
                s = body;
            }
            if let StmtKind::Function { func, .. } = &s.kind
                && let Some(n) = &func.name
                && fn_names.insert(&**n)
            {
                fns.push(Atom::from(&**n));
            }
        }
        let declared = declared_vars(&p.body);
        let mut vars = Vec::new();
        let mut annex_b = Vec::new();
        for v in &p.var_names {
            if fn_names.contains(&**v) {
                continue;
            }
            let a = Atom::from(&**v);
            if declared.contains(&**v) { vars.push(a) } else { annex_b.push(a) }
        }
        if let Some(i) = self.eval_var_object() {
            for a in vars.iter().chain(&annex_b) {
                let hidden_by_lexical = self.outer.iter().take(i as usize).any(|n| {
                    matches!(n.kind, EvalNameKind::Var { lexical: true, .. } | EvalNameKind::Const { silent: false, .. })
                        && a.as_str().eq_str(&n.name)
                });
                if hidden_by_lexical {
                    continue;
                }
                if self.outer_var(a).is_some() {
                    continue;
                }
                self.emit(Op::GetUp(i));
                self.emit(Op::Uninit);
                let id = self.atom(a);
                self.emit(Op::DefineVar(id));
            }
            return Ok(());
        }
        let g = &mut self.f().globals;
        g.functions = fns;
        g.vars = vars;
        g.annex_b = annex_b;
        g.deletable = is_eval;
        Ok(())
    }

    // ------------------------------------------------------------ functions

    /// Compiles a nested function, returning its child index.
    fn function(&mut self, func: &Rc<Function>, name: Option<JsStr>) -> Res<u32> {
        let chains = std::mem::take(&mut self.chains);
        let labels = std::mem::take(&mut self.pending_labels);
        let r = self.function_inner(func, name);
        self.chains = chains;
        self.pending_labels = labels;
        r
    }
    fn function_inner(&mut self, func: &Rc<Function>, name: Option<JsStr>) -> Res<u32> {
        let mut f = Func {
            strict: func.strict,
            is_arrow: func.kind == FunctionKind::Arrow,
            is_async: func.is_async,
            is_generator: func.is_generator,
            is_derived: func.kind == FunctionKind::DerivedConstructor,
            simple_params: func.simple_params,
            nparams: func.params.len() as u32,
            has_super_prop: !matches!(func.kind, FunctionKind::Normal | FunctionKind::Arrow),
            ..Func::default()
        };
        f.scopes.push(ScopeInfo { is_var_scope: true, ..ScopeInfo::default() });
        self.funcs.push(f);
        self.start_debugging();
        self.function_body(func)?;
        let fname = match name {
            Some(n) => n,
            None => func.name.as_ref().map_or_else(JsStr::empty, |n| JsStr::from(&**n)),
        };
        let (mut code, _) = self.finish(fname, func.length, func.span)?;
        code.is_class = matches!(func.kind, FunctionKind::ClassConstructor | FunctionKind::DerivedConstructor);
        code.is_ctor = code.is_class || (func.kind == FunctionKind::Normal && !func.is_async && !func.is_generator);
        code.has_prototype = !code.is_class && (code.is_ctor || func.is_generator);
        let f = self.f();
        f.children.push(code);
        Ok(f.children.len() as u32 - 1)
    }
    /// Function expression whose own name is visible inside.
    fn function_expr(&mut self, func: &Rc<Function>, name: Option<JsStr>) -> Res<u32> {
        if func.kind == FunctionKind::Normal && func.name.is_some() {
            // Handled through a wrapper scope on demand: see `resolve`.
            self.self_name_next = func.name.clone();
        }
        self.function(func, name)
    }

    fn function_body(&mut self, func: &Function) -> Res {
        let sloppy_eval = func.has_direct_eval && !func.strict;
        if let Some(n) = self.self_name_next.take() {
            self.f().self_name = Some(n);
        }
        if func.simple_params {
            let mut binds = Vec::new();
            for (i, p) in func.params.iter().enumerate() {
                let PatternKind::Ident(name) = &p.target.kind else { continue };
                if let Some(old) = self.f().scopes[0].names.get(name).copied()
                    && let Some(slot) = binds.iter().position(|b| *b == Some(old))
                {
                    binds[slot] = None;
                }
                let b = self.declare(name, BindKind::Param(i as u32), false);
                binds.push(Some(b));
            }
            self.f().param_binds = binds;
        } else {
            for n in &func.param_names {
                if !self.f().scopes[0].names.contains_key(n) {
                    let b = self.declare(n, BindKind::Var, true);
                    self.f().bindings[b as usize].init = !func.has_param_exprs;
                    self.emit(Op::UninitBind(b));
                }
            }
        }
        self.debug_stop(StatementKind::Entry, 0);
        if sloppy_eval {
            self.new_var_object();
        }
        if func.has_direct_eval && !self.f().is_arrow {
            let level = self.funcs.len() - 1;
            if !self.f().scopes[0].names.contains_key("arguments") {
                self.arguments_binding(level);
            }
        }
        self.f().in_params = true;
        if !func.simple_params {
            for (i, p) in func.params.iter().enumerate() {
                self.mark(p.target.pos);
                self.emit(Op::GetLoc(FIRST_PARAM + i as u32));
                if let Some(d) = &p.default {
                    self.default_value(d, &p.target)?;
                }
                self.bind_pattern(&p.target, BindMode::Init)?;
            }
            if let Some(r) = &func.rest {
                self.emit(Op::Rest(func.params.len() as u32));
                self.bind_pattern(r, BindMode::Init)?;
            }
        }
        self.f().in_params = false;
        // `var` declarations. With parameter expressions they live in their own scope and start
        // with the parameter's value.
        if func.has_param_exprs {
            self.f().scopes[0].is_var_scope = false;
            let mut scope = ScopeInfo { is_var_scope: true, ..ScopeInfo::default() };
            let mut copies = Vec::new();
            for v in &func.var_names {
                let from = self.resolve_local(v);
                let b = self.new_binding(BindKind::Var, false);
                scope.names.insert(v.clone(), b);
                if let Some(p) = from {
                    copies.push((p, b));
                }
            }
            for (p, b) in copies {
                self.emit(Op::GetBind(p));
                self.emit(Op::PutBind(b));
            }
            self.f().scopes.push(scope);
            if sloppy_eval {
                self.new_var_object();
            }
        } else {
            for v in &func.var_names {
                if self.resolve_local(v).is_none() {
                    self.declare(v, BindKind::Var, false);
                }
            }
        }
        self.push_scope();
        self.declare_lexicals(&func.scope, false);
        if func.is_generator {
            self.emit(Op::InitialYield);
            self.debug_stop(StatementKind::Entry, 0);
        }
        self.hoist_functions(&func.body, true)?;
        self.statements_with_resources(&func.body)?;
        if !matches!(func.body.last(), Some(Stmt { kind: StmtKind::Return(_), .. })) {
            self.stop_at(func.span.end - 1);
        }
        if self.f().is_derived {
            self.emit(Op::Undef);
            self.special(Special::This, true);
            self.emit(Op::CtorResult);
            self.emit(Op::Return);
        } else {
            self.emit(Op::ReturnUndef);
        }
        Ok(())
    }
    /// Parameter binding (or `arguments`) of the current function called `name`.
    fn resolve_local(&mut self, name: &Name) -> Option<u32> {
        if let Some(b) = self.f().scopes.iter().rev().find_map(|s| s.names.get(name)) {
            return Some(*b);
        }
        // `var arguments` shares the arguments object, unless a function replaces it.
        if &**name == "arguments" && !self.f().is_arrow && !self.f().is_program && !self.f().is_field_init {
            let level = self.funcs.len() - 1;
            return Some(self.arguments_binding(level));
        }
        None
    }
    /// Object that receives variables declared by sloppy direct evals.
    fn new_var_object(&mut self) {
        let b = self.hidden();
        self.emit(Op::NewVarObject);
        self.emit(Op::PutBind(b));
        let f = self.f();
        f.var_object = Some(b);
        // Innermost to the names it shadows: evals see it before the function's variables only
        // for names the function does not declare, so it goes in its own outer position.
        f.scopes.push(ScopeInfo {
            dynamic: Some(DynScope { binding: b, is_with: false }),
            is_var_scope: true,
            ..ScopeInfo::default()
        });
    }

    /// Rewrites binding ids and labels, and builds the final code. Also returns captured
    /// bindings and the slot of every binding.
    /// Ends the current function. Also returns the slots of its bindings.
    fn finish(&mut self, name: JsStr, length: u32, span: Span) -> Res<(FunctionCode, Vec<u32>)> {
        self.capture_visible();
        let mut f = self.funcs.pop().unwrap_or_default();
        if let Some(mut d) = f.debug.take() {
            self.debug_captures(&mut d, &f);
            f.debug = Some(d);
        }
        let mut nvars = FIRST_PARAM + f.nparams;
        let mut ncells = 0;
        for b in &mut f.bindings {
            b.slot = if b.captured {
                ncells += 1;
                ncells - 1
            } else if let BindKind::Param(i) = b.kind {
                FIRST_PARAM + i
            } else {
                nvars += 1;
                nvars - 1
            };
        }
        let mut pro: Vec<Op> = Vec::new();
        for b in &f.bindings {
            if let (BindKind::Param(i), true) = (b.kind, b.captured) {
                pro.push(Op::ParamToCell((FIRST_PARAM + i) as u16, b.slot));
            }
        }
        let special = [Op::This, Op::PushNewTarget, Op::PushHome, Op::PushFunc];
        for (i, s) in f.specials.iter().enumerate() {
            if let Some(b) = s {
                if i == 0 && f.is_derived {
                    pro.push(Op::UninitBind(*b));
                } else {
                    pro.push(special[i]);
                    pro.push(Op::PutBind(*b));
                }
            }
        }
        if let Some(b) = f.fn_name {
            pro.push(Op::PushFunc);
            pro.push(Op::PutBind(b));
        }
        let mapped = f.arguments.is_some() && !f.strict && f.simple_params;
        if let Some(b) = f.arguments {
            pro.push(if mapped { Op::MappedArguments } else { Op::Arguments });
            pro.push(Op::PutBind(b));
        }

        let binds = &f.bindings;
        let fix = |c: &mut Capture| {
            if let Capture::Local(b) = c {
                *b = binds[*b as usize].slot;
            }
        };
        for c in &mut f.children {
            c.captures.iter_mut().for_each(fix);
        }
        for s in &mut f.eval_scopes {
            if let Some(names) = Rc::get_mut(&mut s.names) {
                names.iter_mut().for_each(|n| fix(&mut n.cell));
            }
        }
        if let Some(d) = &mut f.debug {
            d.scopes.iter_mut().flat_map(|s| &mut s.names).chain(&mut d.captured).for_each(|n| fix(&mut n.cell));
            d.this.iter_mut().for_each(fix);
        }
        let slots = binds.iter().map(|b| b.slot).collect();
        let mapped = if mapped {
            f.param_binds.iter().map(|b| b.map(|b| binds[b as usize].slot)).collect()
        } else {
            Box::new([]) as Box<[_]>
        };
        let (mut uses_args, mut uses_this, mut uses_new_target) = (false, false, false);
        for op in pro.iter().chain(&f.ops) {
            match op {
                Op::Arguments | Op::MappedArguments | Op::Rest(_) => uses_args = true,
                Op::This => uses_this = true,
                Op::PushNewTarget => uses_new_target = true,
                _ => {}
            }
        }
        let too_big = "too many variables in a function";
        let first_temp = u16::try_from(nvars).map_err(|_| too_big)?;
        // No instruction adds more than three values to the stack.
        let may_not_fit = nvars as usize + 3 * (pro.len() + f.ops.len()) >= u16::MAX as usize;
        let draft = Draft { prologue: pro, ops: f.ops, labels: f.labels, bindings: f.bindings, lines: f.lines };
        let code = FunctionCode {
            debug: f.debug,
            uses_args,
            coerces_this: !f.strict && uses_this,
            is_simple: !uses_args && ncells == 0 && !f.is_async && !f.is_generator,
            uses_new_target,
            is_program: f.is_program,
            body: OnceCell::new(),
            draft: Cell::new(Some(draft)),
            consts: f.consts.into(),
            atoms: f.atoms.into(),
            ics: f.ics.into_iter().map(Ic::new).collect(),
            children: f.children.into_iter().map(Rc::new).collect(),
            captures: f.ups.iter().map(|u| u.capture).collect(),
            literals: f.literals.into(),
            regexes: f.regexes.into(),
            templates: f.templates.into(),
            eval_scopes: f.eval_scopes.into(),
            globals: f.globals,
            module_cells: Vec::new(),
            nparams: f.nparams,
            mapped,
            first_temp,

            ncells,
            name,
            length,
            strict: f.strict,
            is_async: f.is_async,
            is_generator: f.is_generator,
            is_class: false,
            is_derived: f.is_derived,
            is_ctor: false,
            has_prototype: false,
            source: self.source.clone(),
            span,
        };
        if may_not_fit {
            let body = code.lower().ok_or(too_big)?;
            code.body.get_or_init(|| body);
        }
        Ok((code, slots))
    }
}

/// Code for a stack machine, as the compiler leaves it. It refers to bindings and labels by number.
pub(crate) struct Draft {
    /// Comes before `ops`
    prologue: Vec<Op>,
    ops: Vec<Op>,
    /// Where labels are in `ops`
    labels: Vec<u32>,
    bindings: Vec<Binding>,
    /// (index in `ops`, source position), ascending
    lines: Vec<(u32, u32)>,
}
impl Draft {
    /// Adds an instruction with the places of bindings filled in.
    fn resolve(&self, op: Op, out: &mut Vec<Op>) {
        let pick = |b: u32, loc: fn(u32) -> Op, cell: fn(u32) -> Op| {
            let b = &self.bindings[b as usize];
            if b.captured { cell(b.slot) } else { loc(b.slot) }
        };
        let op = match op {
            Op::GetBind(b) => pick(b, Op::GetLoc, Op::GetCell),
            Op::GetBindCheck(b) => pick(b, Op::GetLocCheck, Op::GetCellCheck),
            Op::PutBind(b) | Op::InitBind(b) => pick(b, Op::PutLoc, Op::PutCell),
            Op::PutBindCheck(b) => pick(b, Op::PutLocCheck, Op::PutCellCheck),
            Op::UninitBind(b) => {
                let bi = &self.bindings[b as usize];
                if bi.captured && !bi.tdz {
                    // A function declaration or catch parameter: fresh cell, set right away.
                    Op::UninitCell(bi.slot)
                } else if bi.captured || bi.checked {
                    pick(b, Op::UninitLoc, Op::UninitCell)
                } else {
                    return;
                }
            }
            Op::CopyBind(b) => {
                if !self.bindings[b as usize].captured {
                    return;
                }
                Op::CopyCell(self.bindings[b as usize].slot)
            }
            Op::IncBind(b) | Op::DecBind(b) => {
                let bi = &self.bindings[b as usize];
                let inc = matches!(op, Op::IncBind(_));
                if bi.captured {
                    out.push(Op::GetCell(bi.slot));
                    out.push(if inc { Op::Inc } else { Op::Dec });
                    Op::PutCell(bi.slot)
                } else if inc {
                    Op::IncLoc(bi.slot)
                } else {
                    Op::DecLoc(bi.slot)
                }
            }
            op => op,
        };
        out.push(op);
    }
}

impl FunctionCode {
    /// Makes the body out of the draft. None if it needs too many registers.
    #[cold]
    pub(crate) fn lower(&self) -> Option<Body> {
        let draft = self.draft.take()?;
        let mut out: Vec<Op> = Vec::with_capacity(draft.prologue.len() + draft.ops.len());
        for op in &draft.prologue {
            draft.resolve(*op, &mut out);
        }
        let mut map: Vec<u32> = Vec::with_capacity(draft.ops.len() + 1);
        for op in &draft.ops {
            map.push(out.len() as u32);
            draft.resolve(*op, &mut out);
        }
        map.push(out.len() as u32);
        for op in &mut out {
            if let Some(l) = target_mut(op) {
                *l = map[draft.labels[*l as usize] as usize];
            }
        }
        let strings: Vec<bool> = self.consts.iter().map(Value::is_string).collect();
        let lowered = crate::lower::lower(&out, self.first_temp as u32, &self.literals, &strings)?;
        Some(Body {
            ops: lowered.ops.into(),
            info: lowered.info.into(),
            handlers: lowered.handlers.into(),
            frame_size: lowered.frame_size,
            lines: draft.lines.iter().map(|&(pc, pos)| (lowered.map[map[pc as usize] as usize], pos)).collect(),
        })
    }
}

include!("compiler_code.rs");
include!("compiler_debug.rs");

/// The names that `var` or a function at the top declare. The other variables of a program come from
/// functions in blocks (Annex B).
fn declared_vars(body: &[Stmt]) -> FxHashSet<&str> {
    fn pattern<'a>(p: &'a Pattern, out: &mut FxHashSet<&'a str>) {
        match &p.kind {
            PatternKind::Ident(i) => {
                out.insert(i);
            }
            PatternKind::Expr(_) => {}
            PatternKind::Array { elems, rest } => {
                elems.iter().flatten().for_each(|e| pattern(&e.target, out));
                rest.iter().for_each(|r| pattern(r, out));
            }
            PatternKind::Object { props, rest } => {
                props.iter().for_each(|e| pattern(&e.value.target, out));
                rest.iter().for_each(|r| pattern(r, out));
            }
        }
    }
    fn list<'a>(body: &'a [Stmt], top: bool, out: &mut FxHashSet<&'a str>) {
        body.iter().for_each(|s| stmt(s, top, out));
    }
    fn stmt<'a>(s: &'a Stmt, top: bool, out: &mut FxHashSet<&'a str>) {
        match &s.kind {
            StmtKind::Var { kind: VarKind::Var, decls } => decls.iter().for_each(|d| pattern(&d.target, out)),
            StmtKind::Function { func, .. } if top => out.extend(func.name.as_deref()),
            StmtKind::If { then, otherwise, .. } => {
                stmt(then, false, out);
                otherwise.iter().for_each(|o| stmt(o, false, out));
            }
            StmtKind::For { init, body, .. } => {
                init.iter().for_each(|i| stmt(i, false, out));
                stmt(body, false, out);
            }
            StmtKind::ForIn { head, body, .. } | StmtKind::ForOf { head, body, .. } => {
                if let ForHead::Var { kind: VarKind::Var, target, .. } = head {
                    pattern(target, out);
                }
                stmt(body, false, out);
            }
            StmtKind::While { body, .. } | StmtKind::DoWhile { body, .. } | StmtKind::With { body, .. } => {
                stmt(body, false, out);
            }
            StmtKind::Labeled { body, .. } => stmt(body, top, out),
            StmtKind::Try { block, handler, finalizer } => {
                list(&block.body, false, out);
                handler.iter().for_each(|h| list(&h.body.body, false, out));
                finalizer.iter().for_each(|b| list(&b.body, false, out));
            }
            StmtKind::Switch { cases, .. } => cases.iter().for_each(|c| list(&c.body, false, out)),
            StmtKind::Block(b) => list(&b.body, false, out),
            _ => {}
        }
    }
    let mut out = FxHashSet::default();
    list(body, true, &mut out);
    out
}
