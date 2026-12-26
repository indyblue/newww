//! Bytecode: a stack machine like QuickJS's, with fixed-size decoded instructions.

use crate::atom::Atom;
use crate::shape::Shape;
use crate::string::JsStr;
use crate::value::Value;
use nw_syntax::ast::Span;
use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;

/// Stack effects are written `[before -> after]`, top of stack last. While compiling, `Bind`
/// operands are binding ids and jump operands are label ids; finalization rewrites both.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Op {
    // Pairs fused by `Compiler::finish`
    GetLoc2(u16, u32),
    GetLocField(u16, u32),
    GetThisField(u32),
    AddInt(i32),
    SubInt(i32),
    JumpNotLtInt(i16, u32),
    JumpNotStrictEqInt(i16, u32),
    // Constants
    Undef,
    Null,
    True,
    False,
    Uninit,
    Int(i32),
    Const(u32),
    /// The function's `this`, already coerced.
    This,
    // Stack shuffling
    Drop,
    /// [a -> a a]
    Dup,
    /// [a b -> a b a b]
    Dup2,
    /// [a b -> b a]
    Swap,
    /// [a b c -> a b c a b c]
    Dup3,
    /// Copies the value `n` places below the top
    Pick(u32),
    /// [a b -> b]
    Nip,
    /// [a b -> b a b]
    Insert2,
    /// [a b c -> c a b c]
    Insert3,
    /// [a b c d -> d a b c d]
    Insert4,
    /// [a b c -> b a c]
    Perm3,
    /// [a b c d -> c a b d]
    Perm4,
    /// [a b c d e -> d a b c e]
    Perm5,

    // Variables, compile-time form (removed by finalization)
    GetBind(u32),
    GetBindCheck(u32),
    PutBind(u32),
    PutBindCheck(u32),
    InitBind(u32),
    /// Scope entry: back to the temporal dead zone (a new cell when captured).
    UninitBind(u32),
    /// New loop iteration: copy into a fresh cell when captured.
    CopyBind(u32),
    // Variables, final form: frame slot, own cell, captured cell
    GetLoc(u32),
    GetLocCheck(u32),
    PutLoc(u32),
    PutLocCheck(u32),
    UninitLoc(u32),
    GetCell(u32),
    GetCellCheck(u32),
    PutCell(u32),
    PutCellCheck(u32),
    UninitCell(u32),
    CopyCell(u32),
    GetUp(u32),
    GetUpCheck(u32),
    PutUp(u32),
    PutUpCheck(u32),
    InitUp(u32),
    /// `++` / `--` on a variable whose value is not needed
    IncBind(u32),
    DecBind(u32),
    /// Moves parameter `.0` into cell `.1`.
    ParamToCell(u16, u32),
    /// Assignment to a constant: throws a TypeError naming atom `.0`.
    ThrowConst(u32),
    /// [this -> ] throws unless Uninit: `super()` called twice
    CheckThisUninit,
    /// [this -> this] throws if Uninit
    CheckThis,
    // Globals; operand is an inline cache index
    GetGlobal(u32),
    GetGlobalOrUndef(u32),
    /// [v ->]
    PutGlobal(u32),
    /// [v ->] first assignment of a script-level let/const/class
    InitGlobalLex(u32),
    /// [f ->] creates a global function; the operand is an atom index
    DefineGlobalFunc(u32),
    /// [-> bool]; the operand is an atom index
    DeleteName(u32),
    // Dynamic scopes: `with` objects and eval variable objects
    /// [obj -> v] and jump when obj has the property, else [obj ->]
    WithGet { atom: u16, jump: u32 },
    /// Same without the @@unscopables check, for eval variables
    VarGet { atom: u16, jump: u32 },
    /// [obj -> this f] and jump, else [obj ->]
    WithCall { atom: u16, jump: u32 },
    VarCall { atom: u16, jump: u32 },
    /// [obj -> obj] and jump when obj has the property, else [obj ->]
    WithRef { atom: u16, jump: u32 },
    VarRef { atom: u16, jump: u32 },
    /// [obj v -> ] and jump, or [undefined v -> v]
    PutRef { atom: u16, jump: u32 },
    /// [ref -> ref v] and jump when ref is an object, else [undefined -> undefined]
    GetRef { atom: u16, jump: u32 },
    /// [obj -> bool] and jump, else [obj ->]
    WithDelete { atom: u16, jump: u32 },
    VarDelete { atom: u16, jump: u32 },
    /// [-> obj] object without prototype
    NewVarObject,
    /// [obj v ->] defines a deletable eval variable or function; `v` Uninit keeps an existing one
    DefineVar(u32),

    // Properties; `ic` operands index `FunctionCode::ics`
    /// [obj -> v]
    GetField(u32),
    /// [obj -> obj v]
    GetField2(u32),
    /// [obj v ->]
    PutField(u32),
    /// [obj -> length]
    GetLength,
    /// [obj key -> v]
    GetIndex,
    /// [obj key -> obj v]
    GetIndex2,
    /// [obj key -> obj key v]
    GetIndex3,
    /// [obj key v ->]
    PutIndex,
    /// [obj -> bool]
    DeleteField(u32),
    /// [obj key -> bool]
    DeleteIndex,
    /// [v -> key]
    ToKey,
    /// [obj key -> obj key'] also checks that obj is not nullish
    ToKey2,
    /// [home key -> base key]
    SuperBase,
    /// [this base key -> v]
    SuperGet,
    /// [this base key v ->]
    SuperPut,
    /// [obj name -> v]
    GetPrivate,
    /// [obj name -> obj v]
    GetPrivate2,
    /// [obj name v ->]
    PutPrivate,
    /// [obj name v -> obj]
    DefinePrivate,
    /// [obj name f -> obj] flags: 0 method, 1 getter, 2 setter
    DefinePrivateMethod(u8),
    /// [obj name -> bool]
    HasPrivate,
    /// [-> name]
    NewPrivateName(u32),

    // Literals
    NewObject,
    /// [v1..vn -> obj] with a precomputed layout
    NewObjectLit(u32),
    /// [v1..vn -> array]
    NewArray(u32),
    /// [arr v -> arr]
    ArrayPush,
    /// [arr -> arr]
    ArrayHole,
    /// [arr iterable -> arr]
    ArraySpread,
    /// [target source -> target]
    CopyData,
    /// [source k1..kn -> source rest]
    CopyRest(u32),
    /// [obj v -> obj]
    DefineField(u32),
    /// [obj key v -> obj]
    DefineIndex,
    /// [obj key f -> obj]; kind 0 method, 1 getter, 2 setter
    /// (+4: name the function after the key). Sets the home object.
    DefineMethod { kind: u8, enumerable: bool },
    /// [obj v -> obj]
    SetProto,
    /// [home f -> home f]
    SetHome,
    /// [key f -> key f]
    SetNameComputed(u8),
    /// [-> f]
    Closure(u32),
    /// [heritage ctor -> ctor proto]; heritage is Uninit without `extends`
    DefineClass,
    /// [ctor proto f -> ctor proto]
    SetFields,
    /// [obj func -> obj] runs the field initializer of a class constructor
    RunFields,
    Regexp(u32),
    TemplateObject(u32),

    // Calls: [this f args.. -> r]
    Call(u32),
    /// [this f arr -> r]
    CallSpread,
    /// [f args.. -> r]
    New(u32),
    /// [f arr -> r]
    NewSpread,
    /// [func -> parent constructor]
    SuperCtor,
    /// [parent newTarget args.. -> r]
    SuperCall(u32),
    /// [parent newTarget arr -> r]
    SuperCallSpread,
    /// [this f args.. -> r], a direct eval when f is the intrinsic; scope index
    Eval { argc: u16, scope: u32 },
    /// [this f arr -> r]
    EvalSpread(u32),
    /// [specifier options -> promise]
    ImportCall,
    ImportMeta,

    // Operators
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Exp,
    Shl,
    Shr,
    UShr,
    BitAnd,
    BitOr,
    BitXor,
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
    StrictEq,
    StrictNe,
    In,
    InstanceOf,
    Neg,
    Plus,
    Not,
    BitNot,
    TypeOf,
    Inc,
    Dec,
    /// [v -> old new] with old converted to a numeric
    PostInc,
    PostDec,
    /// [v -> string]
    ToStr,
    /// In place on a frame slot, no stack effect
    IncLoc(u32),
    DecLoc(u32),

    // Control flow
    Jump(u32),
    /// Backward jump, polls interrupts
    Loop(u32),
    JumpIf(u32),
    JumpIfNot(u32),
    /// Compare and branch when false
    JumpNotLt(u32),
    JumpNotLe(u32),
    JumpNotGt(u32),
    JumpNotGe(u32),
    JumpNotStrictEq(u32),
    JumpNotStrictNe(u32),
    /// Keep the value and jump, or drop it and continue
    JumpIfKeep(u32),
    JumpIfNotKeep(u32),
    JumpIfNotNullishKeep(u32),
    /// [v -> v] continue; nullish: drop it and `drop` more, push undefined, jump
    OptJump { drop: u16, jump: u32 },
    /// Jump when not undefined, keeping the value; else drop it (default values)
    JumpIfDefinedKeep(u32),
    Return,
    ReturnUndef,
    /// [v this -> r] result of a derived constructor
    CtorResult,
    Throw,
    /// Throws a ReferenceError with a constant message
    ThrowRef(u32),
    /// [v -> object]
    ToObjectOp,
    /// Remembers the stack depth, `under` places below the top.
    PushHandler { target: u32, under: u8 },
    PopHandler,
    /// Also drops everything pushed since, for leaving in the middle of an expression.
    Unwind,
    Gosub(u32),
    Ret,
    /// [v -> v] throws if nullish (destructuring)
    CheckNotNullish,

    // Iteration
    /// [obj -> en]
    ForInStart,
    /// [en -> en key] or jump when done
    ForInNext(u32),
    /// [v -> iter next]
    IterStart,
    AsyncIterStart,
    /// [iter next -> iter next v], or jump when done
    ForOfNext(u32),
    /// [iter next -> iter next result] calls next, for `for await`
    IterCallNext,
    /// [iter next result -> iter next v] or jump when done, [iter next]
    IterUnwrap(u32),
    /// [iter next x*n -> iter next x*n v]; undefined once exhausted
    IterStep(u32),
    /// [iter next x*n -> iter next x*n arr]
    IterRest(u32),
    /// [iter next -> ] calls return
    IterClose,
    /// [iter next e -> ] closes silently and rethrows e
    IterCloseThrow,
    /// [iter next -> result] async close: calls return, result to await, or Uninit
    AsyncIterClose,
    /// [awaited -> ] checks that the result is an object unless Uninit was given
    AsyncIterCloseCheck,

    // Resource management
    /// [-> scope] for the `using` declarations of a block
    NewDisposeScope,
    /// [v scope -> v] flag: `await using`
    AddResource(bool),
    /// [scope -> v] disposes until `v` must be awaited; [scope ->] and jump when done. Throws
    /// the collected error at the end.
    DisposeNext(u32),
    /// [error scope ->] the error to throw once everything is disposed
    DisposeError,

    // Suspension
    /// Generators and modules stop here after binding parameters
    InitialYield,
    /// [v -> v]: resumes at the jump target for `next`; falls through for `return`
    Yield(u32),
    /// [v -> v] throws if rejected
    Await,
    /// [iter next received -> iter next result] calls next/throw/return as told by the resume
    /// mode; jumps with [iter next v] if `return` is missing
    DelegateCall { is_async: bool, jump: u32 },
    /// [iter next result -> iter next v] and jump when done
    DelegateCheck(u32),
    /// Suspends with the raw result: [iter next result -> iter next received]
    DelegateYield,
    /// Pushes true when the last resume was `return`
    ResumedByReturn,

    // Prologue
    Arguments,
    /// Arguments aliasing parameters through `FunctionCode::mapped`
    MappedArguments,
    /// [-> array] of arguments from index
    Rest(u32),
    /// Pseudo variables
    PushNewTarget,
    PushFunc,
    PushHome,
    /// Marks the end of module instantiation
    ModuleBody,
}

/// Inline cache for one property access site.
pub(crate) struct Ic {
    pub atom: Atom,
    /// Layout of the receiver the cache is valid for; 0 is empty.
    pub shape: Cell<u64>,
    /// Layout of the prototype holding the property; 0 when the receiver holds it.
    pub holder: Cell<u64>,
    pub slot: Cell<u32>,
}

/// Where a closure finds a captured variable when it is created.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Capture {
    /// Cell of the enclosing function. A binding id until finalization.
    Local(u32),
    /// Captured variable of the enclosing function.
    Up(u32),
}

/// One name visible to a direct eval, innermost first.
#[derive(Clone)]
pub(crate) struct EvalName {
    pub name: Rc<str>,
    pub kind: EvalNameKind,
    pub cell: Capture,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum EvalNameKind {
    /// Assignable; the flag says the temporal dead zone must be checked.
    Var { check: bool, lexical: bool },
    Const { silent: bool, check: bool },
    With,
    /// Eval variable object; closest one receives `var` declarations.
    VarObject,
    /// `this`, `new.target`, home object, active function
    Special,
    /// Boundary of the nearest non-arrow function's variable scope
    FunctionScope,
}

pub(crate) struct EvalScope {
    pub names: Rc<Vec<EvalName>>,
    pub strict: bool,
    pub in_function: bool,
    /// Inside a parameter list, whose names a sloppy eval may not redeclare.
    pub in_params: bool,
    pub allow_super_prop: bool,
    pub allow_super_call: bool,
    pub forbid_arguments: bool,
    /// `var` goes to the global object.
    pub global_vars: bool,
}

pub(crate) struct ObjectLit {
    pub names: Vec<Atom>,
    pub shape: OnceCell<Rc<Shape>>,
}

pub(crate) struct RegexLit {
    pub source: JsStr,
    pub flags: JsStr,
    pub program: RefCell<Option<Rc<nw_regexp::Regex>>>,
}

pub(crate) struct TemplateLit {
    /// (cooked, raw)
    pub parts: Vec<(Option<JsStr>, JsStr)>,
    pub object: RefCell<Option<crate::Object>>,
}

/// Source text of a compiled unit.
pub struct Source {
    pub name: String,
    /// WTF-8.
    pub text: Vec<u8>,
    lines: OnceCell<Vec<u32>>,
}

impl Source {
    pub fn new(name: &str, text: Vec<u8>) -> Rc<Source> {
        Rc::new(Source { name: name.into(), text, lines: OnceCell::new() })
    }
    /// 1-based line and column of a byte offset.
    pub fn line_col(&self, pos: u32) -> (u32, u32) {
        let lines = self.lines.get_or_init(|| {
            let mut v = vec![0];
            v.extend(
                self.text.iter().enumerate().filter(|(_, c)| **c == b'\n').map(|(i, _)| i as u32 + 1),
            );
            v
        });
        let i = lines.partition_point(|&s| s <= pos).max(1) - 1;
        (i as u32 + 1, pos - lines[i] + 1)
    }
}

/// Names a script declares globally, checked and created before it runs.
#[derive(Default)]
pub(crate) struct GlobalDecls {
    /// Created by an eval, so configurable.
    pub deletable: bool,
    /// (name, is const)
    pub lexicals: Vec<(Atom, bool)>,
    pub functions: Vec<Atom>,
    pub vars: Vec<Atom>,
    /// Annex B function names, skipped silently when not declarable.
    pub annex_b: Vec<Atom>,
}

pub struct FunctionCode {
    pub(crate) ops: Box<[Op]>,
    pub(crate) consts: Box<[Value]>,
    pub(crate) atoms: Box<[Atom]>,
    pub(crate) ics: Box<[Ic]>,
    pub(crate) children: Box<[Rc<FunctionCode>]>,
    pub(crate) captures: Box<[Capture]>,
    pub(crate) literals: Box<[ObjectLit]>,
    pub(crate) regexes: Box<[RegexLit]>,
    pub(crate) templates: Box<[TemplateLit]>,
    pub(crate) eval_scopes: Box<[EvalScope]>,
    pub(crate) globals: GlobalDecls,
    /// Module top-level bindings: name -> own cell.
    pub(crate) module_cells: Vec<(Rc<str>, u32)>,
    /// Parameters with a frame slot of their own.
    pub(crate) nparams: u32,
    /// Cell of each parameter aliased by `arguments`.
    pub(crate) mapped: Box<[Option<u32>]>,
    /// Frame slots including parameters.
    pub(crate) nlocals: u32,
    pub(crate) ncells: u32,
    pub(crate) name: JsStr,
    pub(crate) length: u32,
    /// Uses `arguments` or a rest parameter.
    pub(crate) uses_args: bool,
    /// Uses `this`, which sloppy code coerces to an object.
    pub(crate) uses_this: bool,
    pub(crate) strict: bool,
    pub(crate) is_async: bool,
    pub(crate) is_generator: bool,
    pub(crate) is_class: bool,
    pub(crate) is_derived: bool,
    /// Plain function or class: usable with `new`.
    pub(crate) is_ctor: bool,
    /// Has a lazily created `prototype`.
    pub(crate) has_prototype: bool,
    pub(crate) source: Rc<Source>,
    pub(crate) span: Span,
    /// (first instruction, source position), ascending.
    pub(crate) lines: Box<[(u32, u32)]>,
}

impl FunctionCode {
    pub(crate) fn is_constructor(&self) -> bool {
        self.is_ctor
    }
    /// Source offset of an instruction.
    pub(crate) fn offset(&self, pc: usize) -> u32 {
        let i = self.lines.partition_point(|l| l.0 as usize <= pc);
        if i == 0 { self.span.start } else { self.lines[i - 1].1 }
    }
    /// 1-based line and column for an instruction.
    pub(crate) fn position(&self, pc: usize) -> (u32, u32) {
        let pos = self.offset(pc);
        self.source.line_col(pos)
    }
    /// Source text for `Function.prototype.toString`.
    pub(crate) fn text(&self) -> JsStr {
        JsStr::from_wtf8(&self.source.text[self.span.start as usize..self.span.end as usize])
    }
}
