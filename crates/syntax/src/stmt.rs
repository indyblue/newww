//! Statements and declarations.

use crate::ast::*;
use crate::expr::is_identifier_name;
use crate::lexer::{PResult, T, Token, err, sym};
use crate::parser::{Label, Parser};

/// Where a statement appears, which decides the declarations allowed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    /// Block, function body or program.
    List,
    /// Body of a labelled statement that is itself in a list.
    Label,
    /// Body of a loop, `if` or `with`.
    Single,
}

enum ForInit {
    None,
    Stmt(Stmt),
    /// `in` or `of` follows.
    Head(ForHead),
}

impl Parser<'_> {
    pub fn statement_list_item(&mut self) -> PResult<Stmt> {
        self.statement(Place::List)
    }

    fn statement(&mut self, place: Place) -> PResult<Stmt> {
        self.enter()?;
        let pos = self.tok.start;
        let kind = self.statement_kind(place)?;
        self.leave();
        Ok(Stmt { pos, kind })
    }

    fn statement_kind(&mut self, place: Place) -> PResult<StmtKind> {
        let pos = self.tok.start;
        let kind = self.tok.kind;
        match kind {
            T::LBrace => Ok(StmtKind::Block(self.block(false)?)),
            T::Semi => {
                self.next()?;
                Ok(StmtKind::Empty)
            }
            T::Var => {
                self.next()?;
                self.declarations(VarKind::Var)
            }
            T::Const => {
                if place != Place::List {
                    return self.not_single();
                }
                self.next()?;
                self.declarations(VarKind::Const)
            }
            T::Function => self.function_decl(false, place, false),
            T::Class => {
                if place != Place::List {
                    return self.unexpected();
                }
                self.class_decl()
            }
            T::If => self.if_stmt(),
            T::Return => {
                if !self.f.allow_return {
                    return err(pos, "Illegal return statement");
                }
                self.next()?;
                let ends = self.tok.nl || matches!(self.tok.kind, T::Semi | T::RBrace | T::Eof);
                let value = if ends { None } else { Some(self.expression()?) };
                self.semicolon()?;
                Ok(StmtKind::Return(value))
            }
            T::For => self.for_stmt(),
            T::While => {
                self.next()?;
                let test = self.condition()?;
                Ok(StmtKind::While {
                    test,
                    body: self.loop_body()?,
                })
            }
            T::Do => {
                self.next()?;
                let body = self.loop_body()?;
                self.expect(T::While)?;
                let test = self.condition()?;
                self.eat(T::Semi)?;
                Ok(StmtKind::DoWhile { body, test })
            }
            T::Break | T::Continue => self.jump(),
            T::Throw => {
                self.next()?;
                if self.tok.nl {
                    return err(self.prev_end, "Illegal newline after throw");
                }
                let e = self.expression()?;
                self.semicolon()?;
                Ok(StmtKind::Throw(e))
            }
            T::Try => self.try_stmt(),
            T::Switch => self.switch_stmt(),
            T::With => {
                if self.strict {
                    return err(pos, "Strict mode code may not include a with statement");
                }
                self.next()?;
                let object = self.condition()?;
                Ok(StmtKind::With {
                    object,
                    body: self.sub_statement()?,
                })
            }
            T::Debugger => {
                self.next()?;
                self.semicolon()?;
                Ok(StmtKind::Debugger)
            }
            T::Import if !matches!(self.peek()?.kind, T::LParen | T::Dot) => {
                self.module_item(place)?;
                self.import_decl()?;
                Ok(StmtKind::Empty)
            }
            T::Export => {
                self.module_item(place)?;
                self.export_decl()
            }
            T::Ident => {
                if self.label_follows()? {
                    return self.labeled(place);
                }
                if self.is_word(sym::LET) && self.let_declaration(place)? {
                    self.next()?;
                    return self.declarations(VarKind::Let);
                }
                if place == Place::List && let Some(kind) = self.using_kind(false)? {
                    if self.scopes.len() == 1 && !self.is_module {
                        return err(pos, "using declaration cannot appear at the top level of a script");
                    }
                    self.skip_using(kind)?;
                    return self.declarations(kind);
                }
                if self.is_async_function()? {
                    return self.function_decl(true, place, false);
                }
                self.expression_stmt()
            }
            _ => self.expression_stmt(),
        }
    }

    fn expression_stmt(&mut self) -> PResult<StmtKind> {
        let e = self.expression()?;
        self.semicolon()?;
        Ok(StmtKind::Expr(e))
    }

    fn module_item(&self, place: Place) -> PResult<()> {
        if !self.is_module {
            let what = match self.tok.kind {
                T::Import => "Cannot use import statement outside a module",
                _ => "Unexpected token 'export'",
            };
            return err(self.tok.start, what);
        }
        if place != Place::List || !self.f.is_module_top || self.scopes.len() != 1 {
            return self.unexpected();
        }
        Ok(())
    }

    fn not_single<R>(&self) -> PResult<R> {
        err(
            self.tok.start,
            "Lexical declaration cannot appear in a single-statement context",
        )
    }

    pub fn is_async_function(&mut self) -> PResult<bool> {
        if !self.is_word(sym::ASYNC) {
            return Ok(false);
        }
        let next = self.peek()?;
        Ok(next.kind == T::Function && !next.nl)
    }

    /// The kind of `using` declaration starting at the current token, if any. In a `for` head,
    /// `using of` starts one only when `=` follows.
    fn using_kind(&mut self, in_for: bool) -> PResult<Option<VarKind>> {
        let is_await = self.f.is_async && self.is_word(sym::AWAIT);
        if !is_await && !self.is_word(sym::USING) {
            return Ok(None);
        }
        let pos = self.lx.pos;
        let is_using = |t: &Token| t.kind == T::Ident && t.sym == sym::USING && !t.escaped && !t.nl;
        let mut tok = self.lx.next_token()?;
        let mut found = !is_await || is_using(&tok);
        if found {
            if is_await {
                tok = self.lx.next_token()?;
            }
            found = tok.kind == T::Ident && !tok.nl;
            if found && in_for && !is_await && tok.sym == sym::OF && !tok.escaped {
                found = self.lx.next_token()?.kind == T::Assign;
            }
        }
        self.lx.pos = pos;
        let kind = if is_await { VarKind::AwaitUsing } else { VarKind::Using };
        Ok(found.then_some(kind))
    }

    /// Moves to the first name of a `using` declaration.
    fn skip_using(&mut self, kind: VarKind) -> PResult<()> {
        if kind == VarKind::AwaitUsing {
            if self.f.is_module_top {
                self.has_tla = true;
            }
            self.next()?;
        }
        self.next()
    }

    /// What a declaration of this kind binds next.
    fn declaration_target(&mut self, kind: VarKind) -> PResult<Pattern> {
        if matches!(kind, VarKind::Using | VarKind::AwaitUsing) && self.tok.kind != T::Ident {
            return self.unexpected();
        }
        self.binding_target()
    }

    /// Whether the word `let` at the current token starts a declaration.
    fn let_declaration(&mut self, place: Place) -> PResult<bool> {
        let next = self.peek()?;
        let binding = matches!(
            next.kind,
            T::Ident | T::EscapedKeyword | T::LBracket | T::LBrace
        );
        if place == Place::List {
            return Ok(binding || self.strict);
        }
        if next.kind == T::LBracket || (binding && !next.nl) {
            return self.not_single();
        }
        Ok(false)
    }

    /// Whether a colon follows the current token. Looks at bytes first, as most statements
    /// start with an identifier.
    fn label_follows(&mut self) -> PResult<bool> {
        let rest = &self.lx.src[self.tok.end as usize..];
        match rest
            .iter()
            .find(|b| !matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
        {
            Some(b':') => Ok(true),
            Some(b'/' | b'<' | b'-' | 0x0B | 0x0C | 0x80..) => Ok(self.peek()?.kind == T::Colon),
            _ => Ok(false),
        }
    }

    fn labeled(&mut self, place: Place) -> PResult<StmtKind> {
        let tok = self.tok;
        self.check_ident(tok.sym, tok.start)?;
        let label = self.name(tok.sym);
        if self.f.labels.iter().any(|l| l.sym == tok.sym) {
            return err(
                tok.start,
                format!("Label '{label}' has already been declared"),
            );
        }
        self.next()?;
        self.next()?;
        // A loop's labels are all those directly around it.
        let direct = self.f.direct_labels;
        self.f.labels.push(Label {
            sym: tok.sym,
            is_loop: false,
        });
        if matches!(self.tok.kind, T::For | T::While | T::Do) {
            for l in self.f.labels.iter_mut().rev().take(direct as usize + 1) {
                l.is_loop = true;
            }
        }
        let place = if place == Place::Single {
            place
        } else {
            Place::Label
        };
        let another = self.tok.kind == T::Ident && self.label_follows()?;
        self.f.direct_labels = if another { direct + 1 } else { 0 };
        let body = Box::new(self.statement(place)?);
        self.f.direct_labels = direct;
        self.f.labels.pop();
        Ok(StmtKind::Labeled { label, body })
    }

    /// Body of a loop, `if` or `with`.
    fn sub_statement(&mut self) -> PResult<Box<Stmt>> {
        Ok(Box::new(self.statement(Place::Single)?))
    }

    fn loop_body(&mut self) -> PResult<Box<Stmt>> {
        self.f.loops += 1;
        self.f.breakable += 1;
        let body = self.sub_statement()?;
        self.f.loops -= 1;
        self.f.breakable -= 1;
        Ok(body)
    }

    fn condition(&mut self) -> PResult<Expr> {
        self.expect(T::LParen)?;
        let e = self.expression()?;
        self.expect(T::RParen)?;
        Ok(e)
    }

    /// `{ ... }` with its own scope.
    fn block(&mut self, catch_body: bool) -> PResult<Block> {
        self.expect(T::LBrace)?;
        self.scopes.push(catch_body);
        let mut body = Vec::new();
        self.block_body(&mut body)?;
        self.next()?;
        Ok(Block {
            scope: self.scopes.pop_block(),
            body,
        })
    }

    // ------------------------------------------------------------ declarations

    /// Declarators and the semicolon, after `var`, `let`, `const` or `using`.
    pub fn declarations(&mut self, kind: VarKind) -> PResult<StmtKind> {
        let mut decls = Vec::new();
        loop {
            let target = self.declaration_target(kind)?;
            decls.push(self.declarator(kind, target)?);
            if !self.eat(T::Comma)? {
                break;
            }
        }
        self.semicolon()?;
        Ok(StmtKind::Var { kind, decls })
    }

    /// Declares a pattern and parses its initializer.
    fn declarator(&mut self, kind: VarKind, target: Pattern) -> PResult<VarDecl> {
        self.declare_pattern(&target, kind)?;
        let init = if self.eat(T::Assign)? {
            Some(self.assign()?)
        } else {
            None
        };
        if init.is_none() {
            if !matches!(target.kind, PatternKind::Ident(_)) {
                return err(
                    self.tok.start,
                    "Missing initializer in destructuring declaration",
                );
            }
            if !matches!(kind, VarKind::Var | VarKind::Let) {
                let what = if kind == VarKind::Const { "const" } else { "using" };
                return err(self.tok.start, format!("Missing initializer in {what} declaration"));
            }
        }
        Ok(VarDecl {
            pos: target.pos,
            target,
            init,
        })
    }

    /// Function declaration, from `async` or `function` on. With `default`, the name may be
    /// missing (`export default`).
    fn function_decl(&mut self, is_async: bool, place: Place, default: bool) -> PResult<StmtKind> {
        let start = self.tok.start;
        if place != Place::List && (is_async || place == Place::Single || self.strict) {
            return err(
                start,
                if is_async {
                    "Async functions can only be declared at the top level or inside a block."
                } else if self.strict {
                    "In strict mode code, functions can only be declared at top level or inside a \
                     block."
                } else {
                    "In non-strict mode code, functions can only be declared at top level, inside \
                     a block, or as the body of an if statement."
                },
            );
        }
        self.next()?;
        if is_async {
            self.next()?;
        }
        let is_generator = self.eat(T::Mul)?;
        if is_generator && place != Place::List {
            return err(
                start,
                "Generators can only be declared in a block or at top level",
            );
        }
        let (sym, pos) = if default && self.tok.kind == T::LParen {
            (sym::DEFAULT_EXPORT, start)
        } else {
            self.binding_ident()?
        };
        let top = self.scopes.len() == self.f.scope_base + 1;
        let mut annex_b = false;
        if top && !self.f.is_module_top {
            self.declare_var(sym, pos)?;
        } else {
            annex_b = !self.strict && !is_async && !is_generator;
            let name = self.name(sym);
            if self
                .scopes
                .declare_lexical(sym, name, DeclKind::Function, annex_b)
                .is_err()
            {
                return self.redeclared(&self.name(sym), pos);
            }
            if annex_b {
                self.scopes.add_hoistable(sym, start);
            }
        }
        let kind = FunctionKind::Normal;
        let func = self.function(start, kind, is_async, is_generator, Some((sym, pos)))?;
        Ok(StmtKind::Function { func, annex_b })
    }

    pub fn class_decl(&mut self) -> PResult<StmtKind> {
        let start = self.tok.start;
        self.next()?;
        let tok = self.tok;
        let class = self.class(start, true)?;
        self.declare_lexical(tok.sym, tok.start, DeclKind::Class)?;
        Ok(StmtKind::Class(Box::new(class)))
    }

    /// The declaration after `export default`.
    pub fn export_default(&mut self) -> PResult<StmtKind> {
        let is_async = self.is_async_function()?;
        if is_async || self.tok.kind == T::Function {
            return self.function_decl(is_async, Place::List, true);
        }
        if self.tok.kind == T::Class {
            if self.peek()?.kind == T::Ident {
                return self.class_decl();
            }
            let pos = self.tok.start;
            self.next()?;
            let class = self.class(pos, false)?;
            self.declare_lexical(sym::DEFAULT_EXPORT, pos, DeclKind::Let)?;
            return Ok(StmtKind::ExportDefault(Expr {
                pos,
                kind: ExprKind::Class(Box::new(class)),
            }));
        }
        let pos = self.tok.start;
        let e = self.assign()?;
        self.semicolon()?;
        self.declare_lexical(sym::DEFAULT_EXPORT, pos, DeclKind::Let)?;
        Ok(StmtKind::ExportDefault(e))
    }

    /// `export` followed by a declaration.
    pub fn exported_declaration(&mut self) -> PResult<StmtKind> {
        let kind = self.tok.kind;
        match kind {
            T::Var | T::Const | T::Class | T::Function => self.statement_kind(Place::List),
            T::Ident if self.is_word(sym::LET) || self.is_async_function()? => {
                self.statement_kind(Place::List)
            }
            _ => self.unexpected(),
        }
    }

    // ------------------------------------------------------------ control flow

    fn if_stmt(&mut self) -> PResult<StmtKind> {
        // Long else-if chains are parsed in a loop and nested afterwards.
        let mut arms = Vec::new();
        let mut last = None;
        loop {
            let pos = self.tok.start;
            self.next()?;
            let test = self.condition()?;
            let then = self.if_body()?;
            arms.push((pos, test, then));
            self.check_chain(arms.len())?;
            if !self.eat(T::Else)? {
                break;
            }
            if self.tok.kind != T::If {
                last = Some(self.if_body()?);
                break;
            }
        }
        while arms.len() > 1 {
            if let Some((pos, test, then)) = arms.pop() {
                let kind = StmtKind::If {
                    test,
                    then,
                    otherwise: last,
                };
                last = Some(Box::new(Stmt { pos, kind }));
            }
        }
        match arms.pop() {
            Some((_, test, then)) => Ok(StmtKind::If {
                test,
                then,
                otherwise: last,
            }),
            None => self.unexpected(),
        }
    }

    /// Annex B: `if (x) function f() {}` acts as if the function were in a block.
    fn if_body(&mut self) -> PResult<Box<Stmt>> {
        if self.tok.kind != T::Function || self.strict {
            return self.sub_statement();
        }
        let pos = self.tok.start;
        self.scopes.push(false);
        let kind = self.function_decl(false, Place::Label, false)?;
        let scope = self.scopes.pop_block();
        let block = Block {
            scope,
            body: vec![Stmt { pos, kind }],
        };
        Ok(Box::new(Stmt {
            pos,
            kind: StmtKind::Block(block),
        }))
    }

    fn jump(&mut self) -> PResult<StmtKind> {
        let tok = self.tok;
        let is_break = tok.kind == T::Break;
        self.next()?;
        let mut label = None;
        if self.tok.kind == T::Ident && !self.tok.nl {
            let target = self.tok;
            let name = self.name(target.sym);
            match self.f.labels.iter().find(|l| l.sym == target.sym) {
                None => return err(target.start, format!("Undefined label '{name}'")),
                Some(l) if !is_break && !l.is_loop => {
                    return err(
                        target.start,
                        format!(
                            "Illegal continue statement: '{name}' does not denote an iteration \
                             statement"
                        ),
                    );
                }
                Some(_) => {}
            }
            label = Some(name);
            self.next()?;
        } else if is_break && self.f.breakable == 0 {
            return err(tok.start, "Illegal break statement");
        } else if !is_break && self.f.loops == 0 {
            return err(
                tok.start,
                "Illegal continue statement: no surrounding iteration statement",
            );
        }
        self.semicolon()?;
        Ok(if is_break {
            StmtKind::Break(label)
        } else {
            StmtKind::Continue(label)
        })
    }

    fn try_stmt(&mut self) -> PResult<StmtKind> {
        self.next()?;
        let block = self.block(false)?;
        let mut handler = None;
        if self.eat(T::Catch)? {
            self.scopes.push(false);
            let mut param = None;
            if self.eat(T::LParen)? {
                let target = self.binding_target()?;
                let simple = matches!(target.kind, PatternKind::Ident(_));
                crate::parser::for_each_name(&target, &mut |name, pos| {
                    let sym = self.lx.names.intern(name);
                    match self.scopes.declare_catch(sym, name.clone(), simple) {
                        Ok(()) => Ok(()),
                        Err(_) => self.redeclared(name, pos),
                    }
                })?;
                self.expect(T::RParen)?;
                param = Some(target);
            }
            let body = self.block(true)?;
            handler = Some(CatchClause {
                param,
                scope: self.scopes.pop_block(),
                body,
            });
        }
        let finalizer = if self.eat(T::Finally)? {
            Some(self.block(false)?)
        } else {
            None
        };
        if handler.is_none() && finalizer.is_none() {
            return err(self.tok.start, "Missing catch or finally after try");
        }
        Ok(StmtKind::Try {
            block,
            handler,
            finalizer,
        })
    }

    fn switch_stmt(&mut self) -> PResult<StmtKind> {
        self.next()?;
        let discriminant = self.condition()?;
        self.expect(T::LBrace)?;
        self.scopes.push(false);
        self.f.breakable += 1;
        let mut cases = Vec::new();
        let mut has_default = false;
        while self.tok.kind != T::RBrace {
            let pos = self.tok.start;
            let test = if self.eat(T::Default)? {
                if has_default {
                    return err(pos, "More than one default clause in switch statement");
                }
                has_default = true;
                None
            } else {
                self.expect(T::Case)?;
                Some(self.expression()?)
            };
            self.expect(T::Colon)?;
            let mut body = Vec::new();
            while !matches!(self.tok.kind, T::Case | T::Default | T::RBrace) {
                let s = self.statement_list_item()?;
                if matches!(s.kind, StmtKind::Var { kind: VarKind::Using | VarKind::AwaitUsing, .. }) {
                    return err(s.pos, "using declaration cannot appear directly in a switch case");
                }
                body.push(s);
            }
            cases.push(SwitchCase { test, body });
        }
        self.next()?;
        self.f.breakable -= 1;
        Ok(StmtKind::Switch {
            discriminant,
            scope: self.scopes.pop_block(),
            cases,
        })
    }

    // ------------------------------------------------------------ for loops

    fn for_stmt(&mut self) -> PResult<StmtKind> {
        self.next()?;
        let mut is_await = false;
        if self.f.is_async && self.is_word(sym::AWAIT) {
            if self.f.is_module_top {
                self.has_tla = true;
            }
            is_await = true;
            self.next()?;
        }
        self.expect(T::LParen)?;
        self.scopes.push(false);
        let kind = self.tok.kind;
        let init = match kind {
            T::Semi => ForInit::None,
            T::Var => self.for_declaration(VarKind::Var)?,
            T::Const => self.for_declaration(VarKind::Const)?,
            T::Ident
                if self.is_word(sym::LET)
                    && (self.strict
                        || matches!(
                            self.peek()?.kind,
                            T::Ident | T::EscapedKeyword | T::LBracket | T::LBrace
                        )) =>
            {
                self.for_declaration(VarKind::Let)?
            }
            _ => match self.using_kind(true)? {
                Some(kind) => self.for_declaration(kind)?,
                None => self.for_expression(is_await)?,
            },
        };
        let init = match init {
            ForInit::Head(head) => {
                let is_of = self.tok.kind != T::In;
                if is_await && !is_of {
                    return self.unexpected();
                }
                self.next()?;
                let right = if is_of {
                    self.assign()?
                } else {
                    self.expression()?
                };
                self.expect(T::RParen)?;
                let body = self.loop_body()?;
                let scope = self.scopes.pop_block();
                return Ok(if is_of {
                    StmtKind::ForOf {
                        scope,
                        head,
                        right,
                        body,
                        is_await,
                    }
                } else {
                    StmtKind::ForIn {
                        scope,
                        head,
                        right,
                        body,
                    }
                });
            }
            ForInit::Stmt(s) => Some(Box::new(s)),
            ForInit::None => None,
        };
        if is_await {
            return self.unexpected();
        }
        self.expect(T::Semi)?;
        let test = if self.tok.kind == T::Semi {
            None
        } else {
            Some(self.expression()?)
        };
        self.expect(T::Semi)?;
        let update = if self.tok.kind == T::RParen {
            None
        } else {
            Some(self.expression()?)
        };
        self.expect(T::RParen)?;
        let body = self.loop_body()?;
        Ok(StmtKind::For {
            scope: self.scopes.pop_block(),
            init,
            test,
            update,
            body,
        })
    }

    fn at_in_or_of(&self) -> bool {
        self.tok.kind == T::In || self.is_word(sym::OF)
    }

    fn for_declaration(&mut self, kind: VarKind) -> PResult<ForInit> {
        let pos = self.tok.start;
        let is_using = matches!(kind, VarKind::Using | VarKind::AwaitUsing);
        if is_using { self.skip_using(kind)? } else { self.next()? }
        let mut target = self.declaration_target(kind)?;
        if self.at_in_or_of() {
            if is_using && self.tok.kind == T::In {
                return self.unexpected();
            }
            self.declare_pattern(&target, kind)?;
            return Ok(ForInit::Head(ForHead::Var {
                kind,
                target,
                init: None,
            }));
        }
        let no_in = std::mem::replace(&mut self.no_in, true);
        let mut decls = Vec::new();
        loop {
            let decl = self.declarator(kind, target)?;
            let legacy = decls.is_empty()
                && kind == VarKind::Var
                && !self.strict
                && matches!(decl.target.kind, PatternKind::Ident(_));
            if legacy && self.tok.kind == T::In {
                self.no_in = no_in;
                let VarDecl { target, init, .. } = decl;
                return Ok(ForInit::Head(ForHead::Var { kind, target, init }));
            }
            decls.push(decl);
            if !self.eat(T::Comma)? {
                break;
            }
            target = self.declaration_target(kind)?;
        }
        self.no_in = no_in;
        Ok(ForInit::Stmt(Stmt {
            pos,
            kind: StmtKind::Var { kind, decls },
        }))
    }

    fn for_expression(&mut self, is_await: bool) -> PResult<ForInit> {
        const BAD: &str = "Invalid left-hand side in for-loop";
        let first = self.tok;
        let starts_let = self.is_word(sym::LET);
        if self.is_word(sym::ASYNC) {
            let next = self.peek()?;
            if next.kind == T::Ident && next.sym == sym::OF && !next.escaped && !next.nl {
                // `async of =>` is an arrow function; otherwise `async` is the target.
                let (lexer_pos, prev_end) = (self.lx.pos, self.prev_end);
                self.next()?;
                self.next()?;
                let arrow = self.tok.kind == T::Arrow;
                self.lx.pos = lexer_pos;
                self.tok = first;
                self.prev_end = prev_end;
                if !arrow {
                    if !is_await {
                        return err(
                            first.start,
                            "The left-hand side of a for-of loop may not be 'async'.",
                        );
                    }
                    self.next()?;
                    let kind = PatternKind::Ident(self.name(sym::ASYNC));
                    return Ok(ForInit::Head(ForHead::Pattern(Pattern {
                        pos: first.start,
                        kind,
                    })));
                }
            }
        }
        let start = first.start;
        let no_in = std::mem::replace(&mut self.no_in, true);
        let cover = self.cover;
        let mut e = self.assign_cover()?;
        if self.at_in_or_of() {
            let is_of = self.tok.kind != T::In;
            if is_of && starts_let {
                return err(
                    start,
                    "The left-hand side of a for-of loop may not be 'let'.",
                );
            }
            let target = match e.kind {
                ExprKind::Array(_) | ExprKind::Object(_) => {
                    if self.last_paren == (start, self.prev_end) || self.cover.assign_err > start {
                        return err(start, BAD);
                    }
                    self.convert_pattern(e)?
                }
                _ => self.simple_target(e, BAD)?,
            };
            self.no_in = no_in;
            self.cover = cover;
            return Ok(ForInit::Head(ForHead::Pattern(target)));
        }
        self.check_cover(start)?;
        self.cover = cover;
        if self.tok.kind == T::Comma {
            let pos = e.pos;
            let mut items = vec![e];
            while self.eat(T::Comma)? {
                items.push(self.assign()?);
            }
            e = Expr {
                pos,
                kind: ExprKind::Sequence(items),
            };
        }
        self.no_in = no_in;
        Ok(ForInit::Stmt(Stmt {
            pos: start,
            kind: StmtKind::Expr(e),
        }))
    }

    /// Whether the current token can be an exported or property name.
    pub fn at_identifier_name(&self) -> bool {
        is_identifier_name(self.tok.kind)
    }
}
