//! Bytecode. The compiler emits code for a stack machine like QuickJS's, with fixed-size decoded
//! instructions; `lower` then turns the common ones into register instructions.

use crate::atom::Atom;
use crate::compiler::Draft;
use crate::ic::Ic;
use crate::shape::Shape;
use crate::string::JsStr;
use crate::value::{JsType, Value};
use nw_syntax::ast::Span;
use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;

/// Stack effects are written `[before -> after]`, top of stack last. While compiling, `Bind`
/// operands are binding ids and jump operands are label ids; finalization rewrites both.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Op {
    // ---------------------------------------- register code
    // Made by `lower`. The first operand is the destination; registers from
    // `FunctionCode::first_temp` on are stack positions, which are cleared when read.
    Copy(u16, u16),
    /// Moves out of a stack position.
    Take(u16, u16),
    Clear(u16),
    LoadInt(u16, i32),
    LoadConst(u16, u32),
    LoadPrim(u16, Prim),
    LoadUp(u16, u32),
    LoadUpCheck(u16, u32),
    LoadCell(u16, u32),
    LoadCellCheck(u16, u32),
    LoadGlobal(u16, u32),
    /// Here the register is the source.
    StoreUp(u16, u32),
    StoreCell(u16, u32),
    /// Throws if in the temporal dead zone.
    CheckVar(u16),
    /// Destination, object, inline cache
    Field(u16, u16, u16),
    /// Object, value, inline cache
    SetField(u16, u16, u16),
    Length(u16, u16),
    /// Destination, object, key
    Index(u16, u16, u16),
    /// Object, key, value
    SetIndex(u16, u16, u16),
    /// Object, key: `ToKey2`
    CheckKey(u16, u16),
    /// Calls with `this`, the function and `.1` arguments in the registers from `.0`, where the
    /// result goes. `CallFunction` passes undefined as `this`.
    CallFunction(u16, u16),
    CallMethod(u16, u16),
    /// The same for `new`; the first register is free.
    NewR(u16, u16),
    AddR(u16, u16, u16),
    SubR(u16, u16, u16),
    MulR(u16, u16, u16),
    DivR(u16, u16, u16),
    ModR(u16, u16, u16),
    ShlR(u16, u16, u16),
    ShrR(u16, u16, u16),
    UShrR(u16, u16, u16),
    BitAndR(u16, u16, u16),
    BitOrR(u16, u16, u16),
    BitXorR(u16, u16, u16),
    // With a constant
    AddK(u16, u16, i16),
    SubK(u16, u16, i16),
    MulK(u16, u16, i16),
    DivK(u16, u16, i16),
    ModK(u16, u16, i16),
    ShlK(u16, u16, i16),
    ShrK(u16, u16, i16),
    UShrK(u16, u16, i16),
    BitAndK(u16, u16, i16),
    BitOrK(u16, u16, i16),
    BitXorK(u16, u16, i16),
    LtR(u16, u16, u16),
    LeR(u16, u16, u16),
    GtR(u16, u16, u16),
    GeR(u16, u16, u16),
    EqR(u16, u16, u16),
    NeR(u16, u16, u16),
    StrictEqR(u16, u16, u16),
    StrictNeR(u16, u16, u16),
    NotR(u16, u16),
    TypeIsR(u16, u16, JsType),
    /// Destination, operand and the constant it is compared with
    IsR(u16, u16, Is),
    /// Destination, operand, string constant: `===` and `==`
    StrictEqStr(u16, u16, u16),
    EqStr(u16, u16, u16),
    IncR(u16, u16),
    DecR(u16, u16),
    /// Old value as a number, new value, operand
    PostIncR(u16, u16, u16),
    PostDecR(u16, u16, u16),
    BranchIf(u16, u32),
    BranchIfNot(u16, u32),
    /// Jump and keep the value, or clear it and continue.
    KeepIf(u16, u32),
    KeepIfNot(u16, u32),
    KeepIfNotNullish(u16, u32),
    // Compare and branch when false; the last operand is relative to the next instruction.
    JumpNotLtR(u16, u16, i16),
    JumpNotLeR(u16, u16, i16),
    JumpNotGtR(u16, u16, i16),
    JumpNotGeR(u16, u16, i16),
    JumpNotStrictEqR(u16, u16, i16),
    JumpNotStrictNeR(u16, u16, i16),
    JumpNotLtK(u16, i16, i16),
    JumpNotLeK(u16, i16, i16),
    JumpNotGtK(u16, i16, i16),
    JumpNotGeK(u16, i16, i16),
    JumpNotStrictEqK(u16, i16, i16),
    JumpNotStrictNeK(u16, i16, i16),
    // Tests against a constant that branch when the outcome is the given one.
    JumpType(u16, JsType, bool, i16),
    JumpIs(u16, Is, bool, i16),
    // The same with a string; branches when equal or when not equal.
    JumpStrictEqStr(u16, u16, i16),
    JumpStrictNeStr(u16, u16, i16),
    JumpEqStr(u16, u16, i16),
    JumpNeStr(u16, u16, i16),
    ReturnR(u16),

    // ---------------------------------------- stack code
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
    /// Room for the `this` of a constructor call
    Reserve,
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
    /// [reserved f args.. -> r]
    New(u32),
    /// [reserved f arr -> r]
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
    /// `typeof x === "..."`
    TypeIs(JsType),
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
    PushHandler { target: u32, under: u8, catches: bool },
    /// Before one of `DebugInfo::statements`
    Statement(u32),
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

/// A test against such a constant
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Is {
    /// `===`
    Prim(Prim),
    /// `== null`
    Nullish,
}

/// Constants without payload
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Prim {
    Undefined,
    Null,
    True,
    False,
    Uninit,
}

/// First register of the parameters, after `this` and `new.target`.
pub(crate) const FIRST_PARAM: u32 = 2;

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
    CatchParam,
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

const CHUNK: usize = 1024;

fn utf16_units(text: &[u8]) -> u32 {
    text.iter().map(|&b| (b & 0xC0 != 0x80) as u32 + (b >= 0xF0) as u32).sum()
}

/// Source text of a compiled unit.
pub struct Source {
    pub name: String,
    /// WTF-8.
    pub text: Vec<u8>,
    pub(crate) lines: OnceCell<Vec<u32>>,
    /// UTF-16 units before every [`CHUNK`] bytes
    pub(crate) units: OnceCell<Vec<u32>>,
    /// Bytes added before and after the file's own text
    pub(crate) hidden: (u32, u32),
    /// Made by `eval` or `Function` in the file `name`
    pub is_eval: bool,
    /// Compiled for a debugger. The rest is for its use.
    pub(crate) debug: bool,
    /// Offsets of statements, in order
    pub(crate) stops: RefCell<Vec<u32>>,
    pub(crate) breaks: RefCell<Vec<u32>>,
}

impl Source {
    pub(crate) fn new(name: &str, text: Vec<u8>) -> Source {
        Source {
            name: name.into(),
            text,
            lines: OnceCell::new(),
            units: OnceCell::new(),
            hidden: (0, 0),
            is_eval: false,
            debug: false,
            stops: RefCell::default(),
            breaks: RefCell::default(),
        }
    }
    /// Offsets of the file's own text, without what was added to compile it.
    pub fn visible(&self) -> std::ops::Range<u32> {
        self.hidden.0..self.text.len() as u32 - self.hidden.1
    }
    /// Offsets of the lines.
    fn lines(&self) -> &[u32] {
        self.lines.get_or_init(|| {
            let mut v = vec![self.hidden.0];
            v.extend(self.text.iter().enumerate().filter(|(_, c)| **c == b'\n').map(|(i, _)| i as u32 + 1));
            v
        })
    }
    /// Offset of a 1-based line and column, or where the next line starts if there is no such column.
    pub fn offset(&self, line: u32, col: u32) -> u32 {
        let last = self.visible().end;
        let lines = self.lines();
        let line = line.max(1) as usize;
        let Some(&start) = lines.get(line - 1) else { return last };
        let end = lines.get(line).copied().unwrap_or(last).max(start);
        start + nw_syntax::column_offset(&self.text[start as usize..end as usize], col.max(1) - 1) as u32
    }
    /// Offsets where execution can stop, in order.
    pub fn stops(&self) -> Vec<u32> {
        self.stops.borrow().clone()
    }
    /// Stops at these of the [`Source::stops`].
    pub fn set_breakpoints(&self, at: Vec<u32>) {
        *self.breaks.borrow_mut() = at;
    }
    /// 1-based line and column of a byte offset. Columns count UTF-16 units.
    pub fn line_col(&self, pos: u32) -> (u32, u32) {
        let lines = self.lines();
        let i = lines.partition_point(|&s| s <= pos).max(1) - 1;
        (i as u32 + 1, self.units_before(pos).saturating_sub(self.units_before(lines[i])) + 1)
    }
    /// UTF-16 units before a byte offset. Minified files have lines of megabytes.
    fn units_before(&self, pos: u32) -> u32 {
        let units = self.units.get_or_init(|| {
            let mut n = 0;
            let add = |c| {
                let before = n;
                n += utf16_units(c);
                before
            };
            self.text.chunks(CHUNK).map(add).collect()
        });
        let pos = (pos as usize).min(self.text.len());
        let i = pos / CHUNK;
        units.get(i).map_or_else(|| utf16_units(&self.text[..pos]), |n| n + utf16_units(&self.text[i * CHUNK..pos]))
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

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum StatementKind {
    Plain,
    /// `debugger`
    Debugger,
    /// Start of a function, or where it continues after `await` and `yield`; not a statement
    Entry,
    /// Before an `await`; not a statement
    Await,
}
#[derive(Clone, Copy, Debug)]
pub(crate) struct Statement {
    pub kind: StatementKind,
    pub pos: u32,
    /// Innermost of `DebugInfo::scopes` around it
    pub scope: u32,
}
pub(crate) const NO_SCOPE: u32 = u32::MAX;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ScopeKind {
    /// Parameters and `var` variables of a function
    Local,
    Block,
    Catch,
    With,
    Closure,
    Module,
    Eval,
}
/// Names declared by one scope, for a debugger.
pub(crate) struct DebugScope {
    pub kind: ScopeKind,
    /// Index of the scope around it, or `NO_SCOPE`
    pub parent: u32,
    pub names: Vec<EvalName>,
}
#[derive(Default)]
pub(crate) struct DebugInfo {
    pub statements: Vec<Statement>,
    pub scopes: Vec<DebugScope>,
    pub captured: Vec<EvalName>,
    pub this: Option<Capture>,
}

/// What is known about the state before an instruction.
#[derive(Clone, Copy)]
pub(crate) struct OpInfo {
    /// Stack depth
    pub depth: u16,
    /// Index of the active exception handler, or 0
    pub handler: u16,
}

/// Where to continue after an exception, with the stack cut to `depth` and the exception on top.
#[derive(Clone, Copy)]
pub(crate) struct Handler {
    pub target: u32,
    pub depth: u32,
    /// Handler around this one
    pub parent: u16,
    /// Of a `catch`, so that the exception ends there
    pub catches: bool,
}

pub struct FunctionCode {
    /// Set when compiled for a debugger
    pub(crate) debug: Option<Box<DebugInfo>>,
    pub(crate) body: OnceCell<Body>,
    /// What `body` is made of when the function first runs. Most functions of a library never do.
    pub(crate) draft: Cell<Option<Draft>>,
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
    /// Register of the bottom of the stack; variables come before.
    pub(crate) first_temp: u16,
    pub(crate) ncells: u32,
    pub(crate) name: JsStr,
    pub(crate) length: u32,
    /// Uses `arguments` or a rest parameter.
    pub(crate) uses_args: bool,
    /// Sloppy code using `this`, which must be an object then.
    pub(crate) coerces_this: bool,
    /// Runs to the end in registers alone: no generator, no captured variables, no `arguments`.
    pub(crate) is_simple: bool,
    /// A script, module or eval.
    pub(crate) is_program: bool,
    pub(crate) uses_new_target: bool,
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
}

/// Register code.
pub(crate) struct Body {
    pub ops: Box<[Op]>,
    /// For each instruction
    pub info: Box<[OpInfo]>,
    pub handlers: Box<[Handler]>,
    /// Number of registers.
    pub frame_size: u32,
    /// (first instruction, source position), ascending.
    pub lines: Box<[(u32, u32)]>,
}

impl FunctionCode {
    #[inline]
    pub(crate) fn body(&self) -> &Body {
        self.body.get_or_init(|| self.lower().expect("the compiler lowers what may not fit"))
    }
    pub(crate) fn is_constructor(&self) -> bool {
        self.is_ctor
    }
    /// The property that the instruction reads by a simple `object.name`.
    pub(crate) fn field_name(&self, pc: usize) -> Option<&Atom> {
        match self.body().ops[pc] {
            Op::Field(_, _, i) => Some(&self.ics[i as usize].atom),
            _ => None,
        }
    }
    /// Whether a `catch` here takes the exceptions of an instruction.
    pub(crate) fn catches(&self, pc: usize) -> bool {
        let Body { info, handlers, .. } = self.body();
        let mut h = info[pc].handler;
        while h != 0 && !handlers[h as usize].catches {
            h = handlers[h as usize].parent;
        }
        h != 0
    }
    /// Source offset of an instruction.
    pub(crate) fn offset(&self, pc: usize) -> u32 {
        let lines = &self.body().lines;
        let i = lines.partition_point(|l| l.0 as usize <= pc);
        if i == 0 { self.span.start } else { lines[i - 1].1 }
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
