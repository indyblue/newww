//! Parser state, function contexts, patterns and conversion of cover grammars.

use std::rc::Rc;

use crate::ParseOptions;
use crate::ast::*;
use crate::lexer::{Lexer, OCTAL_STRICT, PResult, T, Token, err, sym};
use crate::scope::{IdMap, LEX, Scopes, VAR};

/// Levels of nesting allowed, whatever the stack budget.
const MAX_DEPTH: u32 = 6000;
const MAX_CHAIN: usize = 50_000;

pub(crate) struct Label {
    pub sym: u32,
    /// Labels a loop, so `continue` may target it.
    pub is_loop: bool,
}

/// State belonging to the function (or program, or field initializer) being parsed.
#[derive(Default)]
pub(crate) struct FnCtx {
    pub is_async: bool,
    pub is_generator: bool,
    /// `await` is reserved although not an operator (static blocks).
    pub await_reserved: bool,
    pub in_params: bool,
    pub allow_return: bool,
    pub super_prop: bool,
    pub super_call: bool,
    pub new_target: bool,
    pub no_arguments: bool,
    pub is_module_top: bool,
    pub has_direct_eval: bool,
    pub labels: Vec<Label>,
    /// Labels directly around the statement about to be parsed (`a: b: while...`).
    pub direct_labels: u32,
    /// Enclosing statements that `break` and `continue` can target.
    pub breakable: u32,
    pub loops: u32,
    /// Index of the function's own scope.
    pub scope_base: usize,
    pub var_names: Vec<Name>,
}

/// Outer state restored when a function ends.
pub(crate) struct Saved {
    f: FnCtx,
    strict: bool,
    pub no_in: bool,
    param_err: u32,
    await_ident: u32,
    not_hoisted: Vec<u32>,
}

#[derive(Default)]
pub(crate) struct ClassCtx {
    /// Declared private names and how (see `declare_private`).
    pub declared: IdMap<u8>,
    pub refs: Vec<(u32, u32)>,
}

/// Positions noted while parsing something that may turn out to be a pattern or arrow
/// parameters. Each is the latest such position plus one, or zero, so "is there one since
/// `start`" is `x > start`.
#[derive(Clone, Copy, Default)]
pub(crate) struct Cover {
    /// `{a = 1}` or a repeated `__proto__`: an error unless converted to a pattern.
    pub expr_err: u32,
    /// Valid expression that cannot be part of an assignment pattern.
    pub assign_err: u32,
    /// Same for a binding pattern.
    pub bind_err: u32,
}

pub(crate) struct ParsedParams {
    pub params: Vec<Param>,
    pub rest: Option<Pattern>,
}

pub(crate) struct Parser<'a> {
    pub lx: Lexer<'a>,
    pub opts: &'a ParseOptions<'a>,
    pub tok: Token,
    pub prev_end: u32,
    pub strict: bool,
    /// `in` is not an operator here (for-loop heads).
    pub no_in: bool,
    pub is_module: bool,
    pub f: FnCtx,
    pub scopes: Scopes,
    pub classes: Vec<ClassCtx>,
    pub cover: Cover,
    /// Range of the last parenthesized expression.
    pub last_paren: (u32, u32),
    /// Latest `yield` or `await` expression plus one; not allowed in arrow parameters.
    pub param_err: u32,
    /// Latest identifier named `await` plus one; not allowed in async arrow parameters.
    pub await_ident: u32,
    /// Start of the current assignment expression, the only place an arrow can start.
    pub assign_start: u32,
    /// The expression just parsed is an arrow function, which no operator can follow.
    pub just_arrow: bool,
    pub module: ModuleInfo,
    pub has_tla: bool,
    /// `export { local as name }` without `from`: symbol, position, exported name.
    pub pending_exports: Vec<(u32, u32, WStr)>,
    /// Exported names so far.
    pub exported: std::collections::HashSet<WStr>,
    /// Required position of the parameters' closing paren, for `parse_dynamic_function`.
    pub params_end: Option<u32>,
    depth: u32,
    stack_base: usize,
}

fn stack_pointer() -> usize {
    let x = 0u8;
    std::hint::black_box(&x) as *const u8 as usize
}

pub(crate) fn for_each_name<'p>(
    p: &'p Pattern,
    f: &mut dyn FnMut(&'p Name, u32) -> PResult<()>,
) -> PResult<()> {
    match &p.kind {
        PatternKind::Ident(name) => f(name, p.pos),
        PatternKind::Expr(_) => err(p.pos, "Invalid destructuring assignment target"),
        PatternKind::Array { elems, rest } => {
            for e in elems.iter().flatten() {
                for_each_name(&e.target, f)?;
            }
            rest.as_ref().map_or(Ok(()), |r| for_each_name(r, f))
        }
        PatternKind::Object { props, rest } => {
            for prop in props {
                for_each_name(&prop.value.target, f)?;
            }
            rest.as_ref().map_or(Ok(()), |r| for_each_name(r, f))
        }
    }
}

/// Whether the pattern contains a default value or computed key.
fn has_exprs(p: &Pattern) -> bool {
    let elem = |e: &PatternElem| e.default.is_some() || has_exprs(&e.target);
    match &p.kind {
        PatternKind::Ident(_) | PatternKind::Expr(_) => false,
        PatternKind::Array { elems, rest } => {
            elems.iter().flatten().any(elem) || rest.as_ref().is_some_and(|r| has_exprs(r))
        }
        PatternKind::Object { props, .. } => props
            .iter()
            .any(|p| matches!(p.key, PropKey::Computed(_)) || elem(&p.value)),
    }
}

impl<'a> Parser<'a> {
    pub fn new(src: &'a [u8], opts: &'a ParseOptions<'a>) -> PResult<Self> {
        if src.len() >= u32::MAX as usize {
            return err(0, "Source is too long");
        }
        let is_module = opts.kind == ProgramKind::Module;
        let mut lx = Lexer::new(src, !is_module);
        lx.skip_hashbang();
        let tok = lx.next_token()?;
        Ok(Parser {
            lx,
            opts,
            tok,
            prev_end: 0,
            strict: opts.strict || is_module,
            no_in: false,
            is_module,
            f: FnCtx {
                is_async: is_module,
                is_module_top: is_module,
                super_prop: opts.allow_super_prop,
                super_call: opts.allow_super_call,
                new_target: opts.allow_new_target,
                no_arguments: opts.forbid_arguments,
                ..FnCtx::default()
            },
            scopes: Scopes::default(),
            classes: Vec::new(),
            cover: Cover::default(),
            last_paren: (0, 0),
            param_err: 0,
            await_ident: 0,
            assign_start: 0,
            just_arrow: false,
            module: ModuleInfo::default(),
            has_tla: false,
            pending_exports: Vec::new(),
            exported: Default::default(),
            params_end: None,
            depth: 0,
            stack_base: stack_pointer(),
        })
    }

    pub fn program(mut self) -> PResult<Program> {
        self.scopes.push(false);
        let (mut body, _) = self.directives()?;
        while self.tok.kind != T::Eof {
            body.push(self.statement_list_item()?);
        }
        self.finish_program(body)
    }

    pub fn dynamic_function(
        mut self,
        params_end: u32,
        is_async: bool,
        is_generator: bool,
    ) -> PResult<Program> {
        self.scopes.push(false);
        self.params_end = Some(params_end);
        self.next()?;
        if is_async {
            self.next()?;
        }
        if is_generator {
            self.next()?;
        }
        let name = Some((sym::ANONYMOUS, self.tok.start));
        self.next()?;
        let func = self.function(0, FunctionKind::Normal, is_async, is_generator, name)?;
        if self.tok.kind != T::Eof {
            return self.unexpected();
        }
        let expr = Expr {
            pos: 0,
            kind: ExprKind::Function(func),
        };
        self.finish_program(vec![Stmt {
            pos: 0,
            kind: StmtKind::Expr(expr),
        }])
    }

    fn finish_program(mut self, mut body: Vec<Stmt>) -> PResult<Program> {
        if self.is_module {
            self.resolve_exports()?;
        }
        let (scope, hoisted) = self.scopes.pop_function();
        self.finish_hoisting(&mut body, hoisted);
        Ok(Program {
            kind: self.opts.kind,
            strict: self.strict,
            body,
            scope,
            var_names: self.f.var_names,
            has_direct_eval: self.f.has_direct_eval,
            has_top_level_await: self.has_tla,
            module: self.is_module.then_some(self.module),
        })
    }

    fn finish_hoisting(&mut self, body: &mut [Stmt], hoisted: Vec<u32>) {
        for sym in hoisted {
            let name = self.name(sym);
            self.f.var_names.push(name);
        }
        if !self.scopes.not_hoisted.is_empty() {
            let mut dropped = std::mem::take(&mut self.scopes.not_hoisted);
            dropped.sort_unstable();
            clear_annex_b(body, &dropped);
        }
    }

    // ------------------------------------------------------------ tokens

    #[inline]
    pub fn next(&mut self) -> PResult<()> {
        self.prev_end = self.tok.end;
        self.tok = self.lx.next_token()?;
        Ok(())
    }

    /// The token after the current one.
    pub fn peek(&mut self) -> PResult<Token> {
        let pos = self.lx.pos;
        let tok = self.lx.next_token();
        self.lx.pos = pos;
        tok
    }

    #[inline]
    pub fn eat(&mut self, kind: T) -> PResult<bool> {
        if self.tok.kind == kind {
            self.next()?;
            return Ok(true);
        }
        Ok(false)
    }

    #[inline]
    pub fn expect(&mut self, kind: T) -> PResult<()> {
        if self.tok.kind != kind {
            return self.unexpected();
        }
        self.next()
    }

    #[cold]
    pub fn unexpected<R>(&self) -> PResult<R> {
        self.unexpected_token(&self.tok)
    }

    #[cold]
    pub fn unexpected_token<R>(&self, tok: &Token) -> PResult<R> {
        let message = match tok.kind {
            T::Eof => "Unexpected end of input".into(),
            T::String => "Unexpected string".into(),
            T::Number | T::BigInt => "Unexpected number".into(),
            T::Template => "Unexpected template string".into(),
            T::EscapedKeyword => "Keyword must not contain escaped characters".into(),
            T::Ident | T::PrivateName => {
                let hash = if tok.kind == T::PrivateName { "#" } else { "" };
                format!("Unexpected identifier '{hash}{}'", self.name(tok.sym))
            }
            kind => format!("Unexpected token '{}'", kind.text()),
        };
        err(tok.start, message)
    }

    /// The current token is this contextual keyword, written without escapes.
    #[inline]
    pub fn is_word(&self, sym: u32) -> bool {
        self.tok.kind == T::Ident && self.tok.sym == sym && !self.tok.escaped
    }

    pub fn semicolon(&mut self) -> PResult<()> {
        match self.tok.kind {
            T::Semi => self.next(),
            T::RBrace | T::Eof => Ok(()),
            _ if self.tok.nl => Ok(()),
            _ => self.unexpected(),
        }
    }

    #[inline]
    pub fn name(&self, sym: u32) -> Name {
        self.lx.names.names[sym as usize].clone()
    }

    /// Consumes a string token.
    pub fn take_string(&mut self) -> PResult<WStr> {
        let tok = self.tok;
        let (value, octal) = self.lx.string_value(&tok)?;
        if let Some(pos) = octal
            && self.strict
        {
            return err(pos, OCTAL_STRICT);
        }
        self.next()?;
        Ok(value)
    }

    // ------------------------------------------------------------ recursion

    #[inline]
    pub fn enter(&mut self) -> PResult<()> {
        self.depth += 1;
        if self.depth > MAX_DEPTH
            || self.stack_base.abs_diff(stack_pointer()) > self.opts.stack_budget
        {
            return err(self.tok.start, "too much recursion");
        }
        Ok(())
    }

    /// Limits operator, member and else-if chains, which parse in a loop but still nest in the
    /// tree, so that walking or dropping it cannot overflow the stack.
    #[inline]
    pub fn check_chain(&self, links: usize) -> PResult<()> {
        if links > MAX_CHAIN {
            return err(self.tok.start, "too much recursion");
        }
        Ok(())
    }

    #[inline]
    pub fn leave(&mut self) {
        self.depth -= 1;
    }

    // ------------------------------------------------------------ names

    /// Checks a name used as a reference, label or binding.
    pub fn check_ident(&mut self, sym: u32, pos: u32) -> PResult<()> {
        if !(sym::YIELD..=sym::ARGUMENTS).contains(&sym) {
            return Ok(());
        }
        match sym {
            sym::YIELD if self.f.is_generator || self.strict => {
                err(pos, "Unexpected strict mode reserved word")
            }
            sym::AWAIT => {
                if self.f.is_async || self.f.await_reserved || self.is_module {
                    return err(pos, "Unexpected reserved word");
                }
                self.await_ident = pos + 1;
                Ok(())
            }
            sym::LET..=sym::PUBLIC if self.strict => {
                err(pos, "Unexpected strict mode reserved word")
            }
            _ => Ok(()),
        }
    }

    pub fn check_binding(&mut self, sym: u32, pos: u32) -> PResult<()> {
        self.check_ident(sym, pos)?;
        if self.strict && matches!(sym, sym::EVAL | sym::ARGUMENTS) {
            return err(pos, "Unexpected eval or arguments in strict mode");
        }
        Ok(())
    }

    /// Consumes an identifier that declares something.
    pub fn binding_ident(&mut self) -> PResult<(u32, u32)> {
        let tok = self.tok;
        if tok.kind != T::Ident {
            return self.unexpected();
        }
        self.check_binding(tok.sym, tok.start)?;
        self.next()?;
        Ok((tok.sym, tok.start))
    }

    #[cold]
    pub fn redeclared<R>(&self, name: &str, pos: u32) -> PResult<R> {
        err(
            pos,
            format!("Identifier '{name}' has already been declared"),
        )
    }

    pub fn declare_lexical(&mut self, sym: u32, pos: u32, kind: DeclKind) -> PResult<()> {
        let name = self.name(sym);
        match self.scopes.declare_lexical(sym, name, kind, false) {
            Ok(()) => Ok(()),
            Err(_) => self.redeclared(&self.name(sym), pos),
        }
    }

    pub fn declare_var(&mut self, sym: u32, pos: u32) -> PResult<()> {
        match self.scopes.declare_var(sym, self.f.scope_base) {
            Ok(true) => {
                let name = self.name(sym);
                self.f.var_names.push(name);
                Ok(())
            }
            Ok(false) => Ok(()),
            Err(_) => self.redeclared(&self.name(sym), pos),
        }
    }

    /// Declares the names of a var/let/const pattern.
    pub fn declare_pattern(&mut self, p: &Pattern, kind: VarKind) -> PResult<()> {
        for_each_name(p, &mut |name, pos| {
            let sym = self.lx.names.intern(name);
            let decl = match kind {
                VarKind::Var => return self.declare_var(sym, pos),
                VarKind::Let => DeclKind::Let,
                VarKind::Const | VarKind::Using | VarKind::AwaitUsing => DeclKind::Const,
            };
            if sym == sym::LET {
                return err(pos, "let is disallowed as a lexically bound name");
            }
            self.declare_lexical(sym, pos, decl)
        })
    }

    // ------------------------------------------------------------ binding patterns

    pub fn binding_target(&mut self) -> PResult<Pattern> {
        let pos = self.tok.start;
        let kind = match self.tok.kind {
            T::LBracket => {
                self.enter()?;
                self.next()?;
                let mut elems = Vec::new();
                let mut rest = None;
                loop {
                    match self.tok.kind {
                        T::RBracket => break,
                        T::Comma => {
                            self.next()?;
                            elems.push(None);
                            continue;
                        }
                        T::Ellipsis => {
                            self.next()?;
                            rest = Some(Box::new(self.binding_target()?));
                            break;
                        }
                        _ => elems.push(Some(self.binding_elem()?)),
                    }
                    if !self.eat(T::Comma)? {
                        break;
                    }
                }
                self.expect(T::RBracket)?;
                self.leave();
                PatternKind::Array { elems, rest }
            }
            T::LBrace => {
                self.enter()?;
                self.next()?;
                let mut props = Vec::new();
                let mut rest = None;
                while self.tok.kind != T::RBrace {
                    if self.eat(T::Ellipsis)? {
                        let (sym, pos) = self.binding_ident()?;
                        let kind = PatternKind::Ident(self.name(sym));
                        rest = Some(Box::new(Pattern { pos, kind }));
                        break;
                    }
                    props.push(self.binding_prop()?);
                    if !self.eat(T::Comma)? {
                        break;
                    }
                }
                self.expect(T::RBrace)?;
                self.leave();
                PatternKind::Object { props, rest }
            }
            _ => {
                let (sym, _) = self.binding_ident()?;
                PatternKind::Ident(self.name(sym))
            }
        };
        Ok(Pattern { pos, kind })
    }

    fn binding_prop(&mut self) -> PResult<PatternProp> {
        let tok = self.tok;
        let key = self.prop_key(false)?.key;
        if self.eat(T::Colon)? {
            return Ok(PatternProp {
                key,
                value: self.binding_elem()?,
            });
        }
        if tok.kind != T::Ident {
            let keyword = matches!(key, PropKey::Ident(_));
            return self.unexpected_token(if keyword { &tok } else { &self.tok });
        }
        self.check_binding(tok.sym, tok.start)?;
        let target = Pattern {
            pos: tok.start,
            kind: PatternKind::Ident(self.name(tok.sym)),
        };
        let default = self.initializer()?;
        Ok(PatternProp {
            key,
            value: PatternElem { target, default },
        })
    }

    pub fn binding_elem(&mut self) -> PResult<PatternElem> {
        let target = self.binding_target()?;
        let default = self.initializer()?;
        Ok(PatternElem { target, default })
    }

    /// `= value`, if present, with `in` allowed.
    fn initializer(&mut self) -> PResult<Option<Expr>> {
        if !self.eat(T::Assign)? {
            return Ok(None);
        }
        let no_in = std::mem::replace(&mut self.no_in, false);
        let e = self.assign()?;
        self.no_in = no_in;
        Ok(Some(e))
    }

    // ------------------------------------------------------------ expression to pattern

    /// Converts an expression to a destructuring element, splitting off a default value.
    pub fn convert_elem(&mut self, e: Expr) -> PResult<PatternElem> {
        match e.kind {
            ExprKind::Assign {
                op: AssignOp::Assign,
                target,
                value,
                infer_name,
            } => {
                self.pattern_target(&target)?;
                let mut value = *value;
                if !infer_name && is_anonymous_function(&value) {
                    // `[(a) = function(){}]` gives the function no name; a one-item sequence
                    // hides it from name inference.
                    value = Expr {
                        pos: value.pos,
                        kind: ExprKind::Sequence(vec![value]),
                    };
                }
                Ok(PatternElem {
                    target: *target,
                    default: Some(value),
                })
            }
            _ => Ok(PatternElem {
                target: self.convert_pattern(e)?,
                default: None,
            }),
        }
    }

    /// Converts an expression to an assignment pattern or a simple target inside one.
    pub fn convert_pattern(&mut self, e: Expr) -> PResult<Pattern> {
        const BAD: &str = "Invalid destructuring assignment target";
        let pos = e.pos;
        let kind = match e.kind {
            ExprKind::Array(items) => {
                let mut elems = Vec::with_capacity(items.len());
                let mut rest = None;
                let count = items.len();
                for (i, item) in items.into_iter().enumerate() {
                    match item {
                        Element::Hole => elems.push(None),
                        Element::Expr(e) => elems.push(Some(self.convert_elem(e)?)),
                        Element::Spread(e) if i + 1 == count => {
                            rest = Some(Box::new(self.convert_pattern(e)?));
                        }
                        Element::Spread(e) => {
                            return err(e.pos, "Rest element must be last element");
                        }
                    }
                }
                PatternKind::Array { elems, rest }
            }
            ExprKind::Object(members) => {
                let mut props = Vec::with_capacity(members.len());
                let mut rest = None;
                let count = members.len();
                for (i, member) in members.into_iter().enumerate() {
                    match member {
                        ObjectMember::Prop { key, value, .. } => {
                            props.push(PatternProp {
                                key,
                                value: self.convert_elem(value)?,
                            });
                        }
                        ObjectMember::Spread(e) if i + 1 == count => {
                            let target = self.convert_pattern(e)?;
                            if !matches!(target.kind, PatternKind::Ident(_) | PatternKind::Expr(_))
                            {
                                return err(
                                    target.pos,
                                    "`...` must be followed by an assignable reference in \
                                     assignment contexts",
                                );
                            }
                            rest = Some(Box::new(target));
                        }
                        ObjectMember::Spread(e) => {
                            return err(e.pos, "Rest element must be last element");
                        }
                        ObjectMember::Method { func, .. }
                        | ObjectMember::Getter { func, .. }
                        | ObjectMember::Setter { func, .. } => return err(func.span.start, BAD),
                    }
                }
                PatternKind::Object { props, rest }
            }
            ExprKind::Call { .. } => return err(pos, BAD),
            _ => {
                let target = self.simple_target(e, BAD)?;
                self.pattern_target(&target)?;
                return Ok(target);
            }
        };
        Ok(Pattern { pos, kind })
    }

    /// `f() = 1` is only an error once it runs, but not so in a pattern.
    fn pattern_target(&self, target: &Pattern) -> PResult<()> {
        match &target.kind {
            PatternKind::Expr(e) if matches!(e.kind, ExprKind::Call { .. }) => {
                err(target.pos, "Invalid destructuring assignment target")
            }
            _ => Ok(()),
        }
    }

    /// Converts an expression to a non-pattern assignment target.
    pub fn simple_target(&mut self, e: Expr, message: &str) -> PResult<Pattern> {
        let pos = e.pos;
        let inner = match e.kind {
            ExprKind::Paren(inner) => *inner,
            _ => e,
        };
        let kind = match &inner.kind {
            ExprKind::Ident(name) => {
                if self.strict && matches!(&**name, "eval" | "arguments") {
                    return err(pos, "Unexpected eval or arguments in strict mode");
                }
                PatternKind::Ident(name.clone())
            }
            ExprKind::Member { .. }
            | ExprKind::Index { .. }
            | ExprKind::PrivateMember { .. }
            | ExprKind::SuperMember(_)
            | ExprKind::SuperIndex(_) => PatternKind::Expr(Box::new(inner)),
            ExprKind::Call {
                optional: false, ..
            } if !self.strict => PatternKind::Expr(Box::new(inner)),
            _ => return err(pos, message),
        };
        Ok(Pattern { pos, kind })
    }

    /// Notes that a possible pattern element was parenthesized.
    pub fn note_element(&mut self, start: u32, e: &Expr) {
        if self.last_paren == (start, self.prev_end) {
            self.cover.bind_err = start + 1;
            if matches!(
                e.kind,
                ExprKind::Array(_) | ExprKind::Object(_) | ExprKind::Assign { .. }
            ) {
                self.cover.assign_err = start + 1;
            }
        }
    }

    // ------------------------------------------------------------ functions

    pub fn enter_function(&mut self, mut f: FnCtx) -> Saved {
        f.scope_base = self.scopes.len();
        self.scopes.push(false);
        Saved {
            f: std::mem::replace(&mut self.f, f),
            strict: self.strict,
            no_in: std::mem::replace(&mut self.no_in, false),
            param_err: self.param_err,
            await_ident: self.await_ident,
            not_hoisted: std::mem::take(&mut self.scopes.not_hoisted),
        }
    }

    pub fn leave_function(&mut self, saved: Saved, body: &mut [Stmt]) -> (Scope, FnCtx) {
        let (scope, hoisted) = self.scopes.pop_function();
        self.finish_hoisting(body, hoisted);
        self.strict = saved.strict;
        self.no_in = saved.no_in;
        self.param_err = saved.param_err;
        self.await_ident = saved.await_ident;
        self.scopes.not_hoisted = saved.not_hoisted;
        (scope, std::mem::replace(&mut self.f, saved.f))
    }

    /// Parses from the parameter list on. `name` is the binding name and its position.
    pub fn function(
        &mut self,
        start: u32,
        kind: FunctionKind,
        is_async: bool,
        is_generator: bool,
        name: Option<(u32, u32)>,
    ) -> PResult<Rc<Function>> {
        self.enter()?;
        let method = kind != FunctionKind::Normal;
        let saved = self.enter_function(FnCtx {
            is_async,
            is_generator,
            in_params: true,
            allow_return: true,
            new_target: true,
            super_prop: method,
            super_call: kind == FunctionKind::DerivedConstructor,
            ..FnCtx::default()
        });
        let params = self.params(kind)?;
        if self.tok.kind != T::LBrace {
            return self.unexpected();
        }
        let f = self.function_body(start, kind, name, params, saved)?;
        self.leave();
        Ok(f)
    }

    fn params(&mut self, kind: FunctionKind) -> PResult<ParsedParams> {
        let start = self.tok.start;
        self.expect(T::LParen)?;
        let mut params = Vec::new();
        let mut rest = None;
        while self.tok.kind != T::RParen {
            if self.eat(T::Ellipsis)? {
                rest = Some(self.binding_target()?);
                break;
            }
            let e = self.binding_elem()?;
            params.push(Param {
                target: e.target,
                default: e.default,
            });
            if !self.eat(T::Comma)? {
                break;
            }
        }
        if self
            .params_end
            .take()
            .is_some_and(|end| end != self.tok.start)
        {
            return err(self.tok.start, "Unexpected end of arg string");
        }
        self.expect(T::RParen)?;
        match kind {
            FunctionKind::Getter if !params.is_empty() || rest.is_some() => {
                err(start, "Getter must not have any formal parameters.")
            }
            FunctionKind::Setter if params.len() != 1 || rest.is_some() => {
                err(start, "Setter must have exactly one formal parameter.")
            }
            _ => Ok(ParsedParams { params, rest }),
        }
    }

    /// Parses the body, after `enter_function`, and checks parameters against it. The current
    /// token is `{`, or the first token of an arrow's expression body.
    pub fn function_body(
        &mut self,
        start: u32,
        kind: FunctionKind,
        name: Option<(u32, u32)>,
        ParsedParams { params, rest }: ParsedParams,
        saved: Saved,
    ) -> PResult<Rc<Function>> {
        self.f.in_params = false;
        let mut simple_params = rest.is_none();
        let mut has_param_exprs = rest.as_ref().is_some_and(has_exprs);
        let mut param_names = Vec::with_capacity(params.len());
        // Names that may turn out to be reserved.
        let mut positions = Vec::new();
        let mut duplicate = None;
        for target in params.iter().map(|p| &p.target).chain(&rest) {
            for_each_name(target, &mut |name, pos| {
                let sym = self.lx.names.intern(name);
                if self.scopes.declare_param(sym) {
                    duplicate = Some(pos);
                }
                param_names.push(name.clone());
                if (sym::YIELD..=sym::ARGUMENTS).contains(&sym) {
                    positions.push((sym, pos));
                }
                Ok(())
            })?;
        }
        for p in &params {
            simple_params &= p.default.is_none() && matches!(p.target.kind, PatternKind::Ident(_));
            has_param_exprs |= p.default.is_some() || has_exprs(&p.target);
        }
        let outer_strict = self.strict;

        let mut body;
        let block = self.tok.kind == T::LBrace;
        if block {
            self.next()?;
            let use_strict;
            (body, use_strict) = self.directives()?;
            if use_strict && !simple_params {
                return err(
                    start,
                    "Illegal 'use strict' directive in function with non-simple parameter list",
                );
            }
        } else {
            self.no_in = saved.no_in;
            let value = self.assign()?;
            body = vec![Stmt {
                pos: value.pos,
                kind: StmtKind::Return(Some(value)),
            }];
        }
        // Checked with the body's strictness; an arrow's names have not been checked at all.
        if self.strict || kind == FunctionKind::Arrow {
            for (sym, pos) in positions {
                self.check_binding(sym, pos)?;
            }
        }
        if let Some(pos) = duplicate
            && (self.strict || !simple_params || kind != FunctionKind::Normal)
        {
            return err(pos, "Duplicate parameter name not allowed in this context");
        }
        if let Some((sym, pos)) = name
            && self.strict
            && !outer_strict
            && (sym::YIELD..=sym::ARGUMENTS).contains(&sym)
            && sym != sym::AWAIT
        {
            return err(
                pos,
                if sym >= sym::EVAL {
                    "Unexpected eval or arguments in strict mode"
                } else {
                    "Unexpected strict mode reserved word"
                },
            );
        }
        if block {
            self.block_body(&mut body)?;
        }
        let end = if block { self.tok.end } else { self.prev_end };
        let strict = self.strict;
        let (scope, f) = self.leave_function(saved, &mut body);
        if block {
            self.next()?;
        }
        let length = params.iter().take_while(|p| p.default.is_none()).count() as u32;
        Ok(Rc::new(Function {
            span: Span { start, end },
            kind,
            is_async: f.is_async,
            is_generator: f.is_generator,
            strict,
            name: name.map(|(sym, _)| self.name(sym)),
            params,
            rest,
            simple_params,
            has_param_exprs,
            length,
            body,
            param_names,
            var_names: f.var_names,
            scope,
            has_direct_eval: f.has_direct_eval,
        }))
    }

    /// Statements up to the closing brace, which stays the current token.
    pub fn block_body(&mut self, body: &mut Vec<Stmt>) -> PResult<()> {
        while self.tok.kind != T::RBrace {
            if self.tok.kind == T::Eof {
                return self.unexpected();
            }
            body.push(self.statement_list_item()?);
        }
        Ok(())
    }

    /// Parses the directive prologue, turning on strict mode for `"use strict"`. The second
    /// result tells whether that directive is present.
    pub fn directives(&mut self) -> PResult<(Vec<Stmt>, bool)> {
        let mut body = Vec::new();
        let mut use_strict = false;
        let mut octal = None;
        while self.tok.kind == T::String {
            let tok = self.tok;
            if octal.is_none() && tok.escaped {
                octal = self.lx.string_value(&tok)?.1;
            }
            let text = &self.lx.src[tok.start as usize + 1..tok.end as usize - 1];
            // Only a directive if the string is the whole statement.
            let after = self.peek()?;
            let alone = match after.kind {
                T::Semi | T::RBrace | T::Eof => true,
                _ => after.nl && !continues_expression(&after),
            };
            if alone && text == b"use strict" {
                self.strict = true;
                use_strict = true;
                if let Some(pos) = octal {
                    return err(pos, OCTAL_STRICT);
                }
            }
            body.push(self.statement_list_item()?);
            if !alone {
                break;
            }
        }
        Ok((body, use_strict))
    }

    // ------------------------------------------------------------ private names

    pub fn private_ref(&mut self, sym: u32, pos: u32) -> PResult<()> {
        match self.classes.last_mut() {
            Some(c) => {
                c.refs.push((sym, pos));
                Ok(())
            }
            None => self.outer_private_ref(sym, pos),
        }
    }

    /// Resolves a private name no class in this source declares.
    pub fn outer_private_ref(&self, sym: u32, pos: u32) -> PResult<()> {
        let name = &self.lx.names.names[sym as usize];
        if self.opts.private_names.contains(name) {
            return Ok(());
        }
        err(
            pos,
            format!("Private field '#{name}' must be declared in an enclosing class"),
        )
    }

    /// Resolves local exports once every top-level name is known.
    fn resolve_exports(&mut self) -> PResult<()> {
        let imports: IdMap<usize> = self
            .module
            .imports
            .iter()
            .enumerate()
            .map(|(i, e)| (self.lx.names.intern(&e.local), i))
            .collect();
        for (sym, pos, export) in std::mem::take(&mut self.pending_exports) {
            if let Some(i) = imports.get(&sym) {
                let entry = &self.module.imports[*i];
                self.module.indirect_exports.push(IndirectExport {
                    export,
                    request: entry.request,
                    import: entry.import.clone(),
                    pos,
                });
            } else if self.scopes.flags(sym) & (LEX | VAR) != 0 {
                let local = self.name(sym);
                self.module
                    .local_exports
                    .push(LocalExport { export, local });
            } else {
                let name = self.name(sym);
                return err(pos, format!("Export '{name}' is not defined in module"));
            }
        }
        Ok(())
    }
}

/// Whether a token on the next line still continues a string expression.
fn continues_expression(tok: &Token) -> bool {
    use T::*;
    crate::expr::precedence(tok.kind) != 0
        || crate::expr::assign_op(tok.kind).is_some()
        || matches!(
            tok.kind,
            Dot | QDot | LParen | LBracket | Template | Question | Comma
        )
}

pub(crate) fn is_anonymous_function(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Function(f) => f.name.is_none(),
        ExprKind::Class(c) => c.name.is_none(),
        _ => false,
    }
}

/// Unsets `annex_b` on the functions at these sorted positions.
fn clear_annex_b(body: &mut [Stmt], dropped: &[u32]) {
    for s in body {
        clear_annex_b_stmt(s, dropped);
    }
}

fn clear_annex_b_stmt(mut s: &mut Stmt, dropped: &[u32]) {
    // Loops rather than recursing for long else-if chains.
    loop {
        match &mut s.kind {
            StmtKind::Function { annex_b, .. } => {
                if dropped.binary_search(&s.pos).is_ok() {
                    *annex_b = false;
                }
                return;
            }
            StmtKind::If {
                then, otherwise, ..
            } => {
                clear_annex_b_stmt(then, dropped);
                match otherwise {
                    Some(o) => s = o,
                    None => return,
                }
            }
            StmtKind::For { body, .. }
            | StmtKind::ForIn { body, .. }
            | StmtKind::ForOf { body, .. }
            | StmtKind::While { body, .. }
            | StmtKind::DoWhile { body, .. }
            | StmtKind::Labeled { body, .. }
            | StmtKind::With { body, .. } => s = body,
            StmtKind::Block(b) => return clear_annex_b(&mut b.body, dropped),
            StmtKind::Try {
                block,
                handler,
                finalizer,
            } => {
                clear_annex_b(&mut block.body, dropped);
                if let Some(h) = handler {
                    clear_annex_b(&mut h.body.body, dropped);
                }
                if let Some(f) = finalizer {
                    clear_annex_b(&mut f.body, dropped);
                }
                return;
            }
            StmtKind::Switch { cases, .. } => {
                for c in cases {
                    clear_annex_b(&mut c.body, dropped);
                }
                return;
            }
            _ => return,
        }
    }
}
