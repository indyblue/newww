//! AST shared by the parser and the bytecode compiler.
//!
//! Source text is WTF-8 bytes (UTF-8 that may also hold lone surrogates), and
//! every position is a byte offset into it.

use std::rc::Rc;

/// Identifier name, escapes already decoded.
pub type Name = Rc<str>;
/// String value, UTF-16, may hold lone surrogates.
pub type WStr = Rc<[u16]>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeclKind {
    Let,
    Const,
    Class,
    /// Function declared in a block, switch case or module top level.
    Function,
    /// Catch parameter.
    CatchParam,
}

#[derive(Clone, Debug)]
pub struct Decl {
    pub name: Name,
    pub kind: DeclKind,
}

/// Names declared lexically and directly in one scope, in source order.
#[derive(Clone, Debug, Default)]
pub struct Scope {
    pub decls: Vec<Decl>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgramKind {
    Script,
    Module,
    Eval,
}

#[derive(Debug)]
pub struct Program {
    pub kind: ProgramKind,
    pub strict: bool,
    pub body: Vec<Stmt>,
    /// Top-level let/const/class. In modules, also top-level functions.
    pub scope: Scope,
    /// VarDeclaredNames without duplicates: `var` names, top-level function names (scripts
    /// and evals), and names of block functions with `annex_b` set.
    pub var_names: Vec<Name>,
    /// A direct `eval(...)` call occurs in this code, outside nested functions.
    pub has_direct_eval: bool,
    /// The module contains a top-level await (including `for await`).
    pub has_top_level_await: bool,
    /// Present when `kind` is `Module`.
    pub module: Option<ModuleInfo>,
}

#[derive(Debug, Default)]
pub struct ModuleInfo {
    /// In source order, without duplicates.
    pub requests: Vec<ModuleRequest>,
    pub imports: Vec<ImportEntry>,
    /// `export { local as name }`, `export let x`, `export default ...` (local is `*default*`
    /// for anonymous defaults).
    pub local_exports: Vec<LocalExport>,
    /// `export { x as y } from "m"`, `export * as ns from "m"`, and re-exports of an import.
    pub indirect_exports: Vec<IndirectExport>,
    /// `export * from "m"`, as indexes into `requests`.
    pub star_exports: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModuleRequest {
    pub specifier: WStr,
    /// Import attributes: `with { key: "value" }`.
    pub attributes: Vec<(WStr, WStr)>,
    pub pos: u32,
}

#[derive(Debug, Clone)]
pub enum ImportName {
    Namespace,
    /// `default` for default imports.
    Named(WStr),
}

#[derive(Debug, Clone)]
pub struct ImportEntry {
    pub request: u32,
    pub import: ImportName,
    pub local: Name,
    pub pos: u32,
}

#[derive(Debug, Clone)]
pub struct LocalExport {
    pub export: WStr,
    pub local: Name,
}

#[derive(Debug, Clone)]
pub struct IndirectExport {
    pub export: WStr,
    pub request: u32,
    pub import: ImportName,
    pub pos: u32,
}

// ---------------------------------------------------------------- functions

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FunctionKind {
    /// Declaration or `function` expression.
    Normal,
    Arrow,
    /// Object or class method. Has a home object, no `prototype`, not a constructor.
    Method,
    Getter,
    Setter,
    ClassConstructor,
    DerivedConstructor,
    /// `static { }`. Behaves like a method called with `this` = the class.
    StaticBlock,
}

#[derive(Debug)]
pub struct Function {
    /// Source text for `toString`.
    pub span: Span,
    pub kind: FunctionKind,
    pub is_async: bool,
    pub is_generator: bool,
    pub strict: bool,
    /// Own binding name. For a named function expression it is also visible inside.
    pub name: Option<Name>,
    pub params: Vec<Param>,
    pub rest: Option<Pattern>,
    /// Only plain identifiers: no defaults, patterns or rest.
    pub simple_params: bool,
    /// Some parameter contains an expression (default value or computed key).
    pub has_param_exprs: bool,
    /// `length`: parameters before the first default or rest.
    pub length: u32,
    /// An arrow with an expression body holds one `Return` statement.
    pub body: Vec<Stmt>,
    /// Names declared by parameters, in order, duplicates kept (sloppy mode).
    pub param_names: Vec<Name>,
    /// See `Program::var_names`. Top-level functions are included.
    pub var_names: Vec<Name>,
    /// Top-level let/const/class of the body.
    pub scope: Scope,
    /// A direct `eval(...)` call occurs in params or body, outside nested functions.
    pub has_direct_eval: bool,
}

#[derive(Debug)]
pub struct Param {
    pub target: Pattern,
    pub default: Option<Expr>,
}

#[derive(Debug)]
pub struct Class {
    /// Source text for `toString`.
    pub span: Span,
    pub name: Option<Name>,
    pub superclass: Option<Expr>,
    pub constructor: Option<Rc<Function>>,
    pub members: Vec<ClassMember>,
}

#[derive(Debug)]
pub struct ClassMember {
    pub is_static: bool,
    /// Unused (`PropKey::Ident("")`) for static blocks.
    pub key: PropKey,
    pub kind: ClassMemberKind,
}

#[derive(Debug)]
pub enum ClassMemberKind {
    Method(Rc<Function>),
    Getter(Rc<Function>),
    Setter(Rc<Function>),
    Field {
        value: Option<Expr>,
        has_direct_eval: bool,
    },
    StaticBlock(Rc<Function>),
}

// ---------------------------------------------------------------- statements

#[derive(Debug)]
pub struct Stmt {
    pub pos: u32,
    pub kind: StmtKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VarKind {
    Var,
    Let,
    Const,
    /// `using x = ...`: only plain names, always initialized.
    Using,
    AwaitUsing,
}

#[derive(Debug)]
pub struct VarDecl {
    pub pos: u32,
    pub target: Pattern,
    pub init: Option<Expr>,
}

#[derive(Debug)]
pub enum StmtKind {
    Empty,
    Debugger,
    Expr(Expr),
    Var {
        kind: VarKind,
        decls: Vec<VarDecl>,
    },
    Function {
        func: Rc<Function>,
        /// Annex B.3.3: sloppy-mode block function that also assigns to a `var` of the same
        /// name when evaluated. Only set when that causes no early error.
        annex_b: bool,
    },
    Class(Box<Class>),
    Return(Option<Expr>),
    If {
        test: Expr,
        then: Box<Stmt>,
        otherwise: Option<Box<Stmt>>,
    },
    For {
        /// let/const names of `init`.
        scope: Scope,
        /// A `Var` or `Expr` statement.
        init: Option<Box<Stmt>>,
        test: Option<Expr>,
        update: Option<Expr>,
        body: Box<Stmt>,
    },
    ForIn {
        /// let/const names of `head`.
        scope: Scope,
        head: ForHead,
        right: Expr,
        body: Box<Stmt>,
    },
    ForOf {
        scope: Scope,
        head: ForHead,
        right: Expr,
        body: Box<Stmt>,
        is_await: bool,
    },
    While {
        test: Expr,
        body: Box<Stmt>,
    },
    DoWhile {
        body: Box<Stmt>,
        test: Expr,
    },
    Break(Option<Name>),
    Continue(Option<Name>),
    Throw(Expr),
    Try {
        block: Block,
        handler: Option<CatchClause>,
        finalizer: Option<Block>,
    },
    Switch {
        discriminant: Expr,
        scope: Scope,
        cases: Vec<SwitchCase>,
    },
    Labeled {
        label: Name,
        body: Box<Stmt>,
    },
    Block(Block),
    With {
        object: Expr,
        body: Box<Stmt>,
    },
    /// `export default <expr>`, bound to `*default*`. Anonymous functions and classes land
    /// here too and get the name "default". Hoistable anonymous functions are
    /// `Function` statements whose name is `*default*`.
    ExportDefault(Expr),
}

#[derive(Debug)]
pub struct Block {
    pub scope: Scope,
    pub body: Vec<Stmt>,
}

#[derive(Debug)]
pub enum ForHead {
    /// `for (var x of ...)`. `init` only for sloppy `for (var x = 1 in ...)`.
    Var {
        kind: VarKind,
        target: Pattern,
        init: Option<Expr>,
    },
    /// Assignment target or pattern.
    Pattern(Pattern),
}

#[derive(Debug)]
pub struct CatchClause {
    pub param: Option<Pattern>,
    /// Names bound by `param`.
    pub scope: Scope,
    pub body: Block,
}

#[derive(Debug)]
pub struct SwitchCase {
    /// None for `default`.
    pub test: Option<Expr>,
    pub body: Vec<Stmt>,
}

// ---------------------------------------------------------------- patterns

/// Binding pattern or assignment target.
#[derive(Debug)]
pub struct Pattern {
    pub pos: u32,
    pub kind: PatternKind,
}

#[derive(Debug)]
pub enum PatternKind {
    Ident(Name),
    /// Assignment only: `Member`, `Index`, `PrivateMember`, `SuperMember` or `SuperIndex`.
    /// In sloppy mode also `Call`, which throws a ReferenceError at runtime (Annex B).
    Expr(Box<Expr>),
    Array {
        /// None is a hole.
        elems: Vec<Option<PatternElem>>,
        rest: Option<Box<Pattern>>,
    },
    Object {
        props: Vec<PatternProp>,
        rest: Option<Box<Pattern>>,
    },
}

#[derive(Debug)]
pub struct PatternElem {
    pub target: Pattern,
    pub default: Option<Expr>,
}

#[derive(Debug)]
pub struct PatternProp {
    pub key: PropKey,
    pub value: PatternElem,
}

// ---------------------------------------------------------------- expressions

#[derive(Debug)]
pub struct Expr {
    /// For calls, the callee's property name or opening paren; for members, the property
    /// name; for binary operators, assignments and updates, the operator; otherwise the first
    /// token. Used for error positions.
    pub pos: u32,
    pub kind: ExprKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Neg,
    Plus,
    Not,
    BitNot,
    TypeOf,
    Void,
    Delete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogicalOp {
    And,
    Or,
    Nullish,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssignOp {
    Assign,
    Binary(BinaryOp),
    Logical(LogicalOp),
}

#[derive(Debug)]
pub struct TemplatePart {
    /// None when a tagged template holds an invalid escape.
    pub cooked: Option<WStr>,
    pub raw: WStr,
}

#[derive(Debug)]
pub struct Template {
    /// Always one more than `exprs`.
    pub parts: Vec<TemplatePart>,
    pub exprs: Vec<Expr>,
}

#[derive(Debug)]
pub enum Element {
    Hole,
    Expr(Expr),
    Spread(Expr),
}

#[derive(Debug)]
pub enum PropKey {
    Ident(Name),
    String(WStr),
    Number(f64),
    Computed(Box<Expr>),
    /// Without the leading `#`.
    Private(Name),
}

#[derive(Debug)]
pub enum ObjectMember {
    /// `key: value`. `is_proto` marks a non-computed, non-shorthand `__proto__: value`.
    Prop {
        key: PropKey,
        value: Expr,
        is_proto: bool,
    },
    Method { key: PropKey, func: Rc<Function> },
    Getter { key: PropKey, func: Rc<Function> },
    Setter { key: PropKey, func: Rc<Function> },
    Spread(Expr),
}

#[derive(Debug)]
pub enum ExprKind {
    Number(f64),
    String(WStr),
    /// Digits, with their prefix if they are not decimal.
    BigInt(Rc<str>),
    Bool(bool),
    Null,
    This,
    Ident(Name),
    /// Already validated by the parser via `ParseOptions::check_regex`.
    Regex { pattern: WStr, flags: Rc<str> },
    Template(Box<Template>),
    TaggedTemplate { tag: Box<Expr>, quasi: Box<Template> },
    Array(Vec<Element>),
    Object(Vec<ObjectMember>),
    Function(Rc<Function>),
    Class(Box<Class>),
    Unary(UnaryOp, Box<Expr>),
    /// `++` / `--`.
    Update { delta: i8, prefix: bool, target: Box<Pattern> },
    Binary(BinaryOp, Box<Expr>, Box<Expr>),
    Logical(LogicalOp, Box<Expr>, Box<Expr>),
    /// `target` is a destructuring pattern only for `AssignOp::Assign`.
    Assign {
        op: AssignOp,
        target: Box<Pattern>,
        value: Box<Expr>,
        /// False when the target was parenthesized, which disables function name inference.
        infer_name: bool,
    },
    Cond(Box<Expr>, Box<Expr>, Box<Expr>),
    /// `optional` marks `callee?.(...)`. A direct eval has the callee `Ident("eval")`, no
    /// `optional`, and is not parenthesized (see `Paren`).
    Call { callee: Box<Expr>, args: Vec<Element>, optional: bool },
    New { callee: Box<Expr>, args: Vec<Element> },
    Member { object: Box<Expr>, name: Name, optional: bool },
    Index { object: Box<Expr>, index: Box<Expr>, optional: bool },
    PrivateMember { object: Box<Expr>, name: Name, optional: bool },
    /// `#name in object`.
    PrivateIn { name: Name, object: Box<Expr> },
    SuperMember(Name),
    SuperIndex(Box<Expr>),
    SuperCall(Vec<Element>),
    /// Wraps a whole chain that contains `?.`; short-circuiting yields undefined for it.
    OptionalChain(Box<Expr>),
    Sequence(Vec<Expr>),
    /// Parentheses, kept only around `Ident`, `Member`, `Index` and `OptionalChain`.
    Paren(Box<Expr>),
    Yield { arg: Option<Box<Expr>>, delegate: bool },
    Await(Box<Expr>),
    ImportCall { specifier: Box<Expr>, options: Option<Box<Expr>> },
    ImportMeta,
    NewTarget,
}
