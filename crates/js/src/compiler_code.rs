// Statements, expressions, patterns and classes. Included by compiler.rs.

fn is_anonymous_fn(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Function(f) => f.name.is_none(),
        ExprKind::Class(c) => c.name.is_none(),
        _ => false,
    }
}

/// Property key text when it is static and not an array index.
fn static_name(k: &PropKey) -> Option<Atom> {
    let s = match k {
        PropKey::Ident(n) => return Some(Atom::from(&**n)),
        PropKey::String(s) => wstr(s),
        _ => return None,
    };
    s.as_index().is_none().then(|| Atom::from_js(&s))
}
/// Function name for a non-computed key.
fn key_name(k: &PropKey, prefix: &str) -> Option<JsStr> {
    let base = match k {
        PropKey::Ident(n) => JsStr::from(&**n),
        PropKey::String(s) => wstr(s),
        PropKey::Number(n) => crate::convert::number_to_js(*n),
        PropKey::Private(n) => JsStr::from(format!("#{n}")),
        PropKey::Computed(_) => return None,
    };
    Some(JsStr::from(prefix).concat(&base))
}

/// Whether a declaration is `await using`; None when it is not a `using` at all.
fn is_async_using(kind: VarKind) -> Option<bool> {
    match kind {
        VarKind::Using => Some(false),
        VarKind::AwaitUsing => Some(true),
        _ => None,
    }
}

impl Compiler<'_> {
    // ------------------------------------------------------------ statements

    fn statements(&mut self, body: &[Stmt]) -> Res {
        body.iter().try_for_each(|s| self.statement(s))
    }

    /// Statements of a block, function or module.
    fn statements_with_resources(&mut self, body: &[Stmt]) -> Res {
        let kinds = body.iter().filter_map(|s| match s.kind {
            StmtKind::Var { kind, .. } => is_async_using(kind),
            _ => None,
        });
        self.with_resources(kinds.reduce(|a, b| a | b), 0, |c| c.statements(body))
    }
    /// Compiles the code of a scope. When it holds `using` declarations, `is_async` says
    /// whether any is `await using`, and every way out disposes the resources. An exception
    /// drops `under` more values.
    fn with_resources(&mut self, is_async: Option<bool>, under: u8, f: impl FnOnce(&mut Self) -> Res) -> Res {
        let Some(is_async) = is_async else { return f(self) };
        let scope = self.hidden();
        let (handler, end) = (self.label(), self.label());
        self.emit(Op::NewDisposeScope);
        self.emit(Op::PutBind(scope));
        self.emit(Op::PushHandler { target: handler, under, catches: false });
        self.f().blocks.push(Block::Using { scope, is_async });
        f(self)?;
        self.f().blocks.pop();
        self.emit(Op::PopHandler);
        self.emit(Op::Jump(end));
        self.bind_label(handler);
        self.emit(Op::GetBind(scope));
        self.emit(Op::DisposeError);
        self.bind_label(end);
        self.dispose(scope, is_async);
        Ok(())
    }
    fn dispose(&mut self, scope: u32, is_async: bool) {
        let (next, done) = (self.label(), self.label());
        self.bind_label(next);
        self.emit(Op::GetBind(scope));
        self.emit(Op::DisposeNext(done));
        if is_async {
            let handler = self.label();
            self.emit(Op::PushHandler { target: handler, under: 1, catches: false });
            self.await_op();
            self.emit(Op::Drop);
            self.emit(Op::PopHandler);
            self.emit(Op::Loop(next));
            self.bind_label(handler);
            self.emit(Op::GetBind(scope));
            self.emit(Op::DisposeError);
            self.emit(Op::Loop(next));
        } else {
            // Never reached: nothing to await
            self.emit(Op::Drop);
        }
        self.bind_label(done);
    }
    /// [v -> v] registers the value of a `using` declaration with the innermost scope.
    fn add_resource(&mut self, kind: VarKind) {
        let Some(is_async) = is_async_using(kind) else { return };
        let scope = self.f().blocks.iter().rev().find_map(|b| match b {
            Block::Using { scope, .. } => Some(*scope),
            _ => None,
        });
        if let Some(scope) = scope {
            self.emit(Op::GetBind(scope));
            self.emit(Op::AddResource(is_async));
        }
    }

    /// Resets the completion value, for statements that produce their own.
    fn reset_completion(&mut self) {
        if let Some(c) = self.f().completion {
            self.emit(Op::Undef);
            self.emit(Op::PutBind(c));
        }
    }

    fn block(&mut self, b: &nw_syntax::ast::Block) -> Res {
        self.push_scope();
        self.declare_lexicals(&b.scope, false);
        self.hoist_functions(&b.body, false)?;
        self.statements_with_resources(&b.body)?;
        self.pop_scope();
        Ok(())
    }

    fn statement(&mut self, s: &Stmt) -> Res {
        self.mark(s.pos);
        if stops_before(&s.kind) {
            self.stop_at(s.pos);
        }
        let labels = std::mem::take(&mut self.pending_labels);
        match &s.kind {
            StmtKind::Empty => {}
            StmtKind::Debugger => self.debug_stop(StatementKind::Debugger, s.pos),
            StmtKind::Expr(e) => match self.f().completion {
                Some(c) => {
                    self.expr(e)?;
                    self.emit(Op::PutBind(c));
                }
                None => self.discard(e)?,
            },
            StmtKind::Var { kind, decls } => {
                for d in decls {
                    if d.init.is_some() {
                        self.stop_at(d.pos);
                    }
                    self.var_decl(*kind, d)?;
                }
            }
            StmtKind::Function { func, annex_b } => {
                if *annex_b && let Some(name) = &func.name {
                    self.annex_b_assign(name)?;
                }
            }
            StmtKind::Class(c) => {
                self.class(c, None)?;
                if let Some(n) = &c.name {
                    self.init_name(n);
                }
            }
            StmtKind::ExportDefault(e) => {
                self.named_expr(e, "default")?;
                self.init_name(&"*default*".into());
            }
            StmtKind::Return(e) => self.return_stmt(e.as_ref())?,
            StmtKind::If { .. } => self.if_stmt(s)?,
            StmtKind::Block(b) => {
                if labels.is_empty() {
                    self.block(b)?;
                } else {
                    self.labeled(labels, |c| c.block(b))?;
                }
            }
            StmtKind::Labeled { label, body } => {
                let mut labels = labels;
                labels.push(label.clone());
                self.pending_labels = labels;
                match &body.kind {
                    StmtKind::Labeled { .. }
                    | StmtKind::Block(_)
                    | StmtKind::For { .. }
                    | StmtKind::ForIn { .. }
                    | StmtKind::ForOf { .. }
                    | StmtKind::While { .. }
                    | StmtKind::DoWhile { .. } => self.statement(body)?,
                    _ => {
                        let labels = std::mem::take(&mut self.pending_labels);
                        self.labeled(labels, |c| c.statement(body))?;
                    }
                }
            }
            StmtKind::While { test, body } => {
                self.reset_completion();
                let (brk, cont) = (self.label(), self.label());
                self.bind_label(cont);
                self.stop_at(test.pos);
                self.jump_if_false(test, brk)?;
                self.loop_body(labels, brk, cont, body)?;
                self.emit(Op::Loop(cont));
                self.bind_label(brk);
            }
            StmtKind::DoWhile { body, test } => {
                self.reset_completion();
                let (brk, cont, start) = (self.label(), self.label(), self.label());
                self.bind_label(start);
                self.loop_body(labels, brk, cont, body)?;
                self.bind_label(cont);
                self.stop_at(test.pos);
                self.jump_if_false(test, brk)?;
                self.emit(Op::Loop(start));
                self.bind_label(brk);
            }
            StmtKind::For { scope, init, test, update, body } => {
                self.reset_completion();
                self.push_scope();
                self.declare_lexicals(scope, false);
                let is_async = match init.as_ref().map(|i| &i.kind) {
                    Some(StmtKind::Var { kind, .. }) => is_async_using(*kind),
                    _ => None,
                };
                self.with_resources(is_async, 0, |c| {
                    c.for_loop(labels, scope, init.as_deref(), test.as_ref(), update.as_ref(), body)
                })?;
                self.pop_scope();
            }
            StmtKind::ForIn { scope, head, right, body } => {
                self.reset_completion();
                if let ForHead::Var { target, init: Some(e), .. } = head {
                    self.named_for_pattern(e, target)?;
                    self.bind_pattern(target, BindMode::Assign)?;
                }
                self.for_right(scope, right)?;
                self.emit(Op::ForInStart);
                let (brk, cont, done) = (self.label(), self.label(), self.label());
                self.f().blocks.push(Block::Loop { labels, brk, cont });
                self.f().blocks.push(Block::ForIn);
                self.bind_label(cont);
                self.emit(Op::ForInNext(done));
                // `continue` targets the outer entry, so unwinding must not drop the enumerator.
                self.for_iteration(scope, head, body)?;
                self.emit(Op::Loop(cont));
                self.f().blocks.pop();
                self.f().blocks.pop();
                self.bind_label(done);
                self.emit(Op::Drop);
                self.bind_label(brk);
            }
            StmtKind::ForOf { scope, head, right, body, is_await } => {
                self.for_of(labels, scope, head, right, body, *is_await)?;
            }
            StmtKind::Break(label) => {
                self.unwind_to(label.as_ref(), false)?;
            }
            StmtKind::Continue(label) => {
                self.unwind_to(label.as_ref(), true)?;
            }
            StmtKind::Throw(e) => {
                self.expr(e)?;
                self.emit_at(s.pos, Op::Throw);
            }
            StmtKind::Try { block, handler, finalizer } => {
                self.reset_completion();
                self.try_stmt(block, handler.as_ref(), finalizer.as_ref())?;
            }
            StmtKind::Switch { discriminant, scope, cases } => {
                self.reset_completion();
                self.expr(discriminant)?;
                let v = self.hidden();
                self.emit(Op::PutBind(v));
                self.push_scope();
                self.declare_lexicals(scope, true);
                for c in cases {
                    self.hoist_functions(&c.body, false)?;
                }
                let brk = self.label();
                let targets: Vec<Label> = cases.iter().map(|_| self.label()).collect();
                for (c, l) in cases.iter().zip(&targets) {
                    if let Some(t) = &c.test {
                        self.emit(Op::GetBind(v));
                        self.expr(t)?;
                        self.emit(Op::StrictEq);
                        self.jump_if(*l);
                    }
                }
                let default = cases.iter().position(|c| c.test.is_none());
                self.emit(Op::Jump(default.map_or(brk, |i| targets[i])));
                self.f().blocks.push(Block::Breakable { labels, brk, is_switch: true });
                for (c, l) in cases.iter().zip(&targets) {
                    self.bind_label(*l);
                    self.statements(&c.body)?;
                }
                self.f().blocks.pop();
                self.bind_label(brk);
                self.pop_scope();
            }
            StmtKind::With { object, body } => {
                self.reset_completion();
                self.expr(object)?;
                self.emit(Op::ToObjectOp);
                let b = self.hidden();
                self.emit(Op::PutBind(b));
                // A closure in a loop must capture this iteration's object.
                self.f().scopes.push(ScopeInfo {
                    dynamic: Some(DynScope { binding: b, is_with: true }),
                    ..ScopeInfo::default()
                });
                self.labeled(labels, |c| c.statement(body))?;
                self.pop_scope();
            }
        }
        Ok(())
    }

    fn annex_b_assign(&mut self, name: &Name) -> Res {
        // Copy from the block binding to the function-level variable.
        let r = self.resolve(name);
        self.get_target(name, &r.target, false);
        let at = {
            let f = self.f();
            f.scopes.iter().rposition(|s| s.is_var_scope).unwrap_or(0)
        };
        let inner = self.f().scopes.split_off(at + 1);
        let r = self.put_annex_b(name);
        self.f().scopes.extend(inner);
        r
    }
    fn put_annex_b(&mut self, name: &Name) -> Res {
        if self.funcs.len() == 1 && self.outer_scope.is_some() && !self.funcs[0].strict {
            // An enclosing lexical binding of the same name disables the hoisting.
            let blocked = self
                .outer
                .iter()
                .take_while(|n| !matches!(n.kind, EvalNameKind::VarObject | EvalNameKind::FunctionScope))
                .any(|n| {
                    n.name == *name
                        && matches!(n.kind, EvalNameKind::Var { lexical: true, .. } | EvalNameKind::Const { silent: false, .. })
                });
            if blocked {
                self.emit(Op::Drop);
            } else if self.eval_var_object().is_some() {
                self.define_eval_or_global_function(name)?;
            } else {
                self.put_target(name, &Target::Global);
            }
            return Ok(());
        }
        self.put_name(name)
    }

    fn labeled(&mut self, labels: Vec<Name>, f: impl FnOnce(&mut Self) -> Res) -> Res {
        if labels.is_empty() {
            return f(self);
        }
        let brk = self.label();
        self.f().blocks.push(Block::Breakable { labels, brk, is_switch: false });
        f(self)?;
        self.f().blocks.pop();
        self.bind_label(brk);
        Ok(())
    }
    fn loop_body(&mut self, labels: Vec<Name>, brk: Label, cont: Label, body: &Stmt) -> Res {
        self.f().blocks.push(Block::Loop { labels, brk, cont });
        self.statement(body)?;
        self.f().blocks.pop();
        Ok(())
    }

    fn for_loop(&mut self, labels: Vec<Name>, scope: &Scope, init: Option<&Stmt>, test: Option<&Expr>, update: Option<&Expr>, body: &Stmt) -> Res {
        let (brk, cont, start) = (self.label(), self.label(), self.label());
        if let Some(i) = init {
            match &i.kind {
                StmtKind::Expr(e) => {
                    self.stop_at(i.pos);
                    self.discard(e)?;
                }
                _ => self.statement(i)?,
            }
        }
        let copies: Vec<u32> = scope
            .decls
            .iter()
            .filter(|d| d.kind == DeclKind::Let)
            .filter_map(|d| self.f().scopes.last().and_then(|s| s.names.get(&d.name)).copied())
            .collect();
        copies.iter().for_each(|b| self.emit(Op::CopyBind(*b)));
        self.bind_label(start);
        if let Some(t) = test {
            self.stop_at(t.pos);
            self.jump_if_false(t, brk)?;
        }
        self.loop_body(labels, brk, cont, body)?;
        self.bind_label(cont);
        copies.iter().for_each(|b| self.emit(Op::CopyBind(*b)));
        if let Some(u) = update {
            self.stop_at(u.pos);
            self.discard(u)?;
        }
        self.emit(Op::Loop(start));
        self.bind_label(brk);
        Ok(())
    }

    fn var_decl(&mut self, kind: VarKind, d: &VarDecl) -> Res {
        self.mark(d.pos);
        let mode = if kind == VarKind::Var { BindMode::Assign } else { BindMode::Init };
        match (&d.init, &d.target.kind) {
            (Some(e), PatternKind::Ident(name)) => {
                if mode == BindMode::Init {
                    self.named_expr(e, name)?;
                    self.add_resource(kind);
                    self.init_name(name);
                } else {
                    // The reference is resolved before the initializer runs.
                    let lv = self.prepare_name(name)?;
                    self.named_expr(e, name)?;
                    self.put_lvalue(&lv, false)?;
                }
            }
            (Some(e), _) => {
                self.expr(e)?;
                self.bind_pattern(&d.target, mode)?;
            }
            (None, PatternKind::Ident(name)) if mode == BindMode::Init => {
                self.emit(Op::Undef);
                self.init_name(name);
            }
            _ => {}
        }
        Ok(())
    }

    fn if_stmt(&mut self, s: &Stmt) -> Res {
        self.reset_completion();
        let end = self.label();
        let mut cur = s;
        // Iterative over else-if chains, which can be very long.
        while let StmtKind::If { test, then, otherwise } = &cur.kind {
            self.mark(cur.pos);
            self.stop_at(cur.pos);
            let next = self.label();
            self.jump_if_false(test, next)?;
            self.statement(then)?;
            let Some(e) = otherwise else {
                self.bind_label(next);
                self.bind_label(end);
                return Ok(());
            };
            self.emit(Op::Jump(end));
            self.bind_label(next);
            cur = e;
        }
        self.statement(cur)?;
        self.bind_label(end);
        Ok(())
    }

    /// The iterated expression sees the loop's names in their dead zone.
    fn for_right(&mut self, scope: &Scope, right: &Expr) -> Res {
        if scope.decls.is_empty() {
            return self.expr(right);
        }
        self.push_scope();
        self.declare_lexicals(scope, false);
        self.expr(right)?;
        self.pop_scope();
        Ok(())
    }
    /// [v ->] one iteration: binds the loop variable and runs the body.
    fn for_iteration(&mut self, scope: &Scope, head: &ForHead, body: &Stmt) -> Res {
        self.push_scope();
        self.declare_lexicals(scope, false);
        match head {
            ForHead::Var { kind, target, .. } => {
                let mode = if *kind == VarKind::Var { BindMode::Assign } else { BindMode::Init };
                self.with_resources(is_async_using(*kind), 1, |c| {
                    c.add_resource(*kind);
                    c.bind_pattern(target, mode)?;
                    c.statement(body)
                })?;
            }
            ForHead::Pattern(p) => {
                self.bind_pattern(p, BindMode::Assign)?;
                self.statement(body)?;
            }
        }
        self.pop_scope();
        Ok(())
    }

    fn for_of(&mut self, labels: Vec<Name>, scope: &Scope, head: &ForHead, right: &Expr, body: &Stmt, is_await: bool) -> Res {
        self.reset_completion();
        self.for_right(scope, right)?;
        self.mark(right.pos);
        let (brk, cont, done, handler) = (self.label(), self.label(), self.label(), self.label());
        self.emit(if is_await { Op::AsyncIterStart } else { Op::IterStart });
        self.f().blocks.push(Block::Loop { labels, brk, cont });
        if is_await {
            // The handler covers only the body, so that errors from next() do not close.
            let next = self.label();
            self.bind_label(next);
            self.emit(Op::IterCallNext);
            self.await_op();
            self.emit(Op::IterUnwrap(done));
            self.emit(Op::PushHandler { target: handler, under: 1, catches: false });
            self.f().blocks.push(Block::ForOf { is_async: true });
            self.for_iteration(scope, head, body)?;
            self.f().blocks.pop();
            self.bind_label(cont);
            self.emit(Op::PopHandler);
            self.emit(Op::Loop(next));
            self.f().blocks.pop();
            self.bind_label(done);
        } else {
            self.emit(Op::PushHandler { target: handler, under: 0, catches: false });
            self.f().blocks.push(Block::ForOf { is_async: false });
            self.bind_label(cont);
            self.emit(Op::ForOfNext(done));
            self.for_iteration(scope, head, body)?;
            self.emit(Op::Loop(cont));
            self.f().blocks.pop();
            self.f().blocks.pop();
            self.bind_label(done);
            self.emit(Op::PopHandler);
        }
        self.emit(Op::Drop);
        self.emit(Op::Drop);
        self.emit(Op::Jump(brk));
        self.bind_label(handler);
        if is_await {
            // [iter next error]: await the result of return(), then rethrow.
            let e = self.hidden();
            let h2 = self.label();
            self.emit(Op::PutBind(e));
            self.emit(Op::PushHandler { target: h2, under: 0, catches: false });
            self.emit(Op::AsyncIterClose);
            self.await_op();
            self.emit(Op::PopHandler);
            self.emit(Op::GetBind(e));
            self.emit(Op::Throw);
            self.bind_label(h2);
            self.emit(Op::GetBind(e));
            self.emit(Op::Throw);
        } else {
            self.emit(Op::IterCloseThrow);
        }
        self.bind_label(brk);
        Ok(())
    }

    /// Emits the cleanup for leaving `blocks[i]`.
    fn unwind_block(&mut self, i: usize) -> Res {
        match &self.f().blocks[i] {
            Block::Loop { .. } | Block::Breakable { .. } => {}
            Block::ForOf { is_async } => {
                let is_async = *is_async;
                self.emit(Op::Unwind);
                if is_async {
                    self.emit(Op::AsyncIterClose);
                    self.await_op();
                    self.emit(Op::AsyncIterCloseCheck);
                } else {
                    self.emit(Op::IterClose);
                }
            }
            Block::Destructure => {
                self.emit(Op::Unwind);
                self.emit(Op::IterClose);
            }
            Block::Using { scope, is_async } => {
                let (scope, is_async) = (*scope, *is_async);
                self.emit(Op::Unwind);
                self.dispose(scope, is_async);
            }
            Block::ForIn | Block::InFinally => self.emit(Op::Drop),
            Block::Try => self.emit(Op::Unwind),
            Block::Finally(l) => {
                let l = *l;
                self.emit(Op::Unwind);
                self.emit(Op::Gosub(l));
            }
        }
        Ok(())
    }

    fn unwind_to(&mut self, label: Option<&Name>, is_continue: bool) -> Res {
        let n = self.f().blocks.len();
        let mut found = None;
        for i in (0..n).rev() {
            match &self.f().blocks[i] {
                Block::Loop { labels, brk, cont } => {
                    if label.is_none_or(|l| labels.contains(l)) {
                        found = Some((i, if is_continue { *cont } else { *brk }));
                        break;
                    }
                }
                Block::Breakable { labels, brk, is_switch } => {
                    if !is_continue && label.map_or(*is_switch, |l| labels.contains(l)) {
                        found = Some((i, *brk));
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some((at, target)) = found else { return Err("Illegal break or continue".into()) };
        for i in (at + 1..n).rev() {
            // `continue` stays inside the iteration it belongs to.
            if is_continue && i == at + 1 && matches!(self.f().blocks[i], Block::ForOf { .. } | Block::ForIn) {
                break;
            }
            self.unwind_block(i)?;
        }
        self.emit(if is_continue { Op::Loop(target) } else { Op::Jump(target) });
        Ok(())
    }

    fn return_stmt(&mut self, e: Option<&Expr>) -> Res {
        match e {
            Some(e) => {
                self.expr(e)?;
                if self.f().is_async && self.f().is_generator {
                    self.await_op();
                }
            }
            None => {
                if self.f().blocks.is_empty() && !self.f().is_derived {
                    self.emit(Op::ReturnUndef);
                    return Ok(());
                }
                self.emit(Op::Undef);
            }
        }
        self.return_value()
    }
    /// [v ->] leaves the function through every enclosing block.
    fn return_value(&mut self) -> Res {
        let n = self.f().blocks.len();
        let cleanup = self.f().blocks.iter().any(|b| !matches!(b, Block::Loop { .. } | Block::Breakable { .. }));
        if cleanup {
            let v = self.hidden();
            self.emit(Op::PutBind(v));
            for i in (0..n).rev() {
                self.unwind_block(i)?;
            }
            self.emit(Op::GetBind(v));
        }
        if self.f().is_derived {
            self.special(Special::This, true);
            self.emit(Op::CtorResult);
        }
        self.emit(Op::Return);
        Ok(())
    }

    fn try_stmt(&mut self, block: &nw_syntax::ast::Block, handler: Option<&CatchClause>, finalizer: Option<&nw_syntax::ast::Block>) -> Res {
        let end = self.label();
        let fin = self.label();
        let fin_handler = self.label();
        if finalizer.is_some() {
            self.emit(Op::PushHandler { target: fin_handler, under: 0, catches: false });
            self.f().blocks.push(Block::Finally(fin));
        }
        if let Some(h) = handler {
            let catch = self.label();
            let after = self.label();
            self.emit(Op::PushHandler { target: catch, under: 0, catches: true });
            self.f().blocks.push(Block::Try);
            self.block(block)?;
            self.f().blocks.pop();
            self.emit(Op::PopHandler);
            self.emit(Op::Jump(after));
            self.bind_label(catch);
            self.reset_completion();
            self.push_scope();
            self.declare_lexicals(&h.scope, false);
            match &h.param {
                Some(p) => self.bind_pattern(p, BindMode::Init)?,
                None => self.emit(Op::Drop),
            }
            self.block(&h.body)?;
            self.pop_scope();
            self.bind_label(after);
        } else {
            self.block(block)?;
        }
        if let Some(b) = finalizer {
            self.f().blocks.pop();
            self.emit(Op::PopHandler);
            self.emit(Op::Gosub(fin));
            self.emit(Op::Jump(end));
            self.bind_label(fin_handler);
            // Off the stack, so that jumping out of the block leaves nothing behind.
            let error = self.hidden();
            self.emit(Op::PutBind(error));
            self.emit(Op::Gosub(fin));
            self.emit(Op::GetBind(error));
            self.emit(Op::Throw);
            self.bind_label(fin);
            self.f().blocks.push(Block::InFinally);
            let saved = self.f().completion.map(|c| (c, self.hidden()));
            if let Some((c, s)) = saved {
                self.emit(Op::GetBind(c));
                self.emit(Op::PutBind(s));
                self.reset_completion();
            }
            self.block(b)?;
            if let Some((c, s)) = saved {
                self.emit(Op::GetBind(s));
                self.emit(Op::PutBind(c));
            }
            self.f().blocks.pop();
            self.emit(Op::Ret);
        }
        self.bind_label(end);
        Ok(())
    }

    // ------------------------------------------------------------ patterns

    /// Evaluates `e`, naming it after `target` if both allow.
    fn named_for_pattern(&mut self, e: &Expr, target: &Pattern) -> Res {
        match &target.kind {
            PatternKind::Ident(n) => self.named_expr(e, n),
            _ => self.expr(e),
        }
    }
    fn named_expr(&mut self, e: &Expr, name: &str) -> Res {
        if is_anonymous_fn(e) { self.function_like(e, Some(JsStr::from(name))) } else { self.expr(e) }
    }
    fn function_like(&mut self, e: &Expr, name: Option<JsStr>) -> Res {
        match &e.kind {
            ExprKind::Function(f) => {
                let i = self.function_expr(f, name)?;
                self.emit(Op::Closure(i));
                Ok(())
            }
            ExprKind::Class(c) => self.class(c, name),
            _ => self.expr(e),
        }
    }
    /// [v -> v'] replaces undefined with the default.
    fn default_value(&mut self, d: &Expr, target: &Pattern) -> Res {
        let end = self.label();
        self.emit(Op::JumpIfDefinedKeep(end));
        self.named_for_pattern(d, target)?;
        self.bind_label(end);
        Ok(())
    }

    /// [v ->] binds or assigns a pattern.
    fn bind_pattern(&mut self, p: &Pattern, mode: BindMode) -> Res {
        match &p.kind {
            PatternKind::Ident(n) => {
                if mode == BindMode::Init {
                    self.init_name(n);
                    Ok(())
                } else {
                    self.put_name(n)
                }
            }
            PatternKind::Expr(_) => {
                let lv = self.prepare(p)?;
                self.emit(Op::Pick(lv.depth()));
                self.put_lvalue(&lv, false)?;
                self.emit(Op::Drop);
                Ok(())
            }
            PatternKind::Object { props, rest } => {
                self.mark(p.pos);
                self.emit(Op::CheckNotNullish);
                let mut keys: Vec<Result<&PropKey, u32>> = Vec::new();
                for pr in props {
                    self.object_pattern_prop(pr, mode, rest.is_some(), &mut keys)?;
                }
                if let Some(r) = rest {
                    let lv = match (&r.kind, mode) {
                        (PatternKind::Expr(_), _) => Some(self.prepare(r)?),
                        _ => None,
                    };
                    if let Some(lv) = &lv {
                        self.emit(Op::Pick(lv.depth()));
                    }
                    for k in &keys {
                        match k {
                            Ok(k) => self.static_key(k),
                            Err(b) => self.emit(Op::GetBind(*b)),
                        }
                    }
                    self.emit(Op::CopyRest(keys.len() as u32));
                    match lv {
                        Some(lv) => {
                            self.emit(Op::Nip);
                            self.put_lvalue(&lv, false)?;
                        }
                        None => self.bind_pattern(r, mode)?,
                    }
                }
                self.emit(Op::Drop);
                Ok(())
            }
            PatternKind::Array { elems, rest } => {
                self.mark(p.pos);
                let (handler, end) = (self.label(), self.label());
                self.emit(Op::IterStart);
                self.emit(Op::PushHandler { target: handler, under: 0, catches: false });
                self.f().blocks.push(Block::Destructure);
                for e in elems {
                    match e {
                        None => {
                            self.emit(Op::IterStep(0));
                            self.emit(Op::Drop);
                        }
                        Some(e) => self.array_pattern_elem(&e.target, e.default.as_ref(), mode, false)?,
                    }
                }
                if let Some(r) = rest {
                    self.array_pattern_elem(r, None, mode, true)?;
                }
                self.f().blocks.pop();
                self.emit(Op::PopHandler);
                self.emit(Op::IterClose);
                self.emit(Op::Jump(end));
                self.bind_label(handler);
                self.emit(Op::IterCloseThrow);
                self.bind_label(end);
                Ok(())
            }
        }
    }

    fn array_pattern_elem(&mut self, target: &Pattern, default: Option<&Expr>, mode: BindMode, rest: bool) -> Res {
        let step = |d| if rest { Op::IterRest(d) } else { Op::IterStep(d) };
        // Assignment targets are evaluated before the iterator advances.
        let lv = match &target.kind {
            PatternKind::Expr(_) => Some(self.prepare(target)?),
            PatternKind::Ident(n) if mode == BindMode::Assign => {
                let lv = self.prepare_name(n)?;
                (lv.depth() > 0).then_some(lv)
            }
            _ => None,
        };
        self.emit(step(lv.as_ref().map_or(0, |l| l.depth())));
        if let Some(d) = default {
            self.default_value(d, target)?;
        }
        match lv {
            Some(lv) => self.put_lvalue(&lv, false),
            None => self.bind_pattern(target, mode),
        }
    }

    fn static_key(&mut self, k: &PropKey) {
        match k {
            PropKey::Ident(n) | PropKey::Private(n) => self.string_lit(n),
            PropKey::String(s) => self.string(s),
            PropKey::Number(n) => self.number(*n),
            PropKey::Computed(_) => {}
        }
    }

    /// [src -> src]
    fn object_pattern_prop<'p>(&mut self, pr: &'p PatternProp, mode: BindMode, keep_key: bool, keys: &mut Vec<Result<&'p PropKey, u32>>) -> Res {
        let target = &pr.value.target;
        self.mark(target.pos);
        let mut key_bind = None;
        if let PropKey::Computed(e) = &pr.key {
            self.expr(e)?;
            self.emit(Op::ToKey);
            let b = self.hidden();
            self.emit(Op::PutBind(b));
            key_bind = Some(b);
            keys.push(Err(b));
        } else if keep_key {
            keys.push(Ok(&pr.key));
        }
        let lv = match &target.kind {
            PatternKind::Expr(_) => Some(self.prepare(target)?),
            PatternKind::Ident(n) if mode == BindMode::Assign => {
                let lv = self.prepare_name(n)?;
                (lv.depth() > 0).then_some(lv)
            }
            _ => None,
        };
        self.emit(Op::Pick(lv.as_ref().map_or(0, |l| l.depth())));
        match (key_bind, static_name(&pr.key)) {
            (Some(b), _) => {
                self.emit(Op::GetBind(b));
                self.emit(Op::GetIndex);
            }
            (None, Some(a)) => self.get_field(&a),
            _ => {
                self.static_key(&pr.key);
                self.emit(Op::GetIndex);
            }
        }
        if let Some(d) = &pr.value.default {
            self.default_value(d, target)?;
        }
        match lv {
            Some(lv) => self.put_lvalue(&lv, false),
            None => self.bind_pattern(target, mode),
        }
    }

    fn get_field(&mut self, a: &Atom) {
        if a.as_str().eq_str("length") {
            self.emit(Op::GetLength);
        } else {
            let i = self.ic(a);
            self.emit(Op::GetField(i));
        }
    }

    // ------------------------------------------------------------ assignment targets

    fn prepare_name(&mut self, name: &Name) -> Res<LValue> {
        let r = self.resolve(name);
        if r.dynamic.is_empty() {
            return Ok(LValue::Ident { name: name.clone(), has_ref: false });
        }
        let end = self.label();
        self.dynamic_ops(name, &r.dynamic, end, |atom, jump| Op::WithRef { atom, jump }, |atom, jump| {
            Op::VarRef { atom, jump }
        })?;
        self.emit(Op::Undef);
        self.bind_label(end);
        Ok(LValue::Ident { name: name.clone(), has_ref: true })
    }
    /// Evaluates the object and key of a target, leaving them on the stack.
    fn prepare(&mut self, p: &Pattern) -> Res<LValue> {
        let e = match &p.kind {
            PatternKind::Ident(n) => return self.prepare_name(n),
            PatternKind::Expr(e) => e,
            _ => return Err("Invalid assignment target".into()),
        };
        match &e.kind {
            ExprKind::Paren(inner) => self.prepare_expr(inner),
            _ => self.prepare_expr(e),
        }
    }
    fn prepare_expr(&mut self, e: &Expr) -> Res<LValue> {
        Ok(match &e.kind {
            ExprKind::Member { object, name, .. } => {
                self.expr(object)?;
                self.mark(e.pos);
                LValue::Field(Atom::from(&**name))
            }
            ExprKind::Index { object, index, .. } => {
                self.expr(object)?;
                self.expr(index)?;
                self.mark(e.pos);
                LValue::Index
            }
            ExprKind::PrivateMember { object, name, .. } => {
                self.expr(object)?;
                self.private_name(name)?;
                self.mark(e.pos);
                LValue::Private
            }
            ExprKind::SuperMember(name) => {
                self.special(Special::This, false);
                self.special(Special::Home, false);
                self.string_lit(name);
                self.emit(Op::SuperBase);
                self.mark(e.pos);
                LValue::Super
            }
            ExprKind::SuperIndex(index) => {
                self.special(Special::This, false);
                self.special(Special::Home, false);
                self.expr(index)?;
                self.emit(Op::SuperBase);
                self.mark(e.pos);
                LValue::Super
            }
            ExprKind::Ident(n) => return self.prepare_name(n),
            _ => {
                self.expr(e)?;
                self.emit(Op::Drop);
                self.mark(e.pos);
                let m = self.message("Invalid left-hand side in assignment");
                self.emit(Op::ThrowRef(m));
                LValue::Invalid
            }
        })
    }
    /// [base.. -> base.. v]
    fn get_lvalue(&mut self, lv: &LValue) -> Res {
        match lv {
            LValue::Ident { name, has_ref } => {
                let r = self.resolve(name);
                if *has_ref {
                    let end = self.label();
                    let atom = self.atom16(name)?;
                    self.emit(Op::GetRef { atom, jump: end });
                    self.get_target(name, &r.target, false);
                    self.bind_label(end);
                } else {
                    self.get_target(name, &r.target, false);
                }
            }
            LValue::Field(a) => {
                let i = self.ic(a);
                self.emit(Op::GetField2(i));
            }
            LValue::Index => {
                self.emit(Op::ToKey2);
                self.emit(Op::GetIndex3);
            }
            LValue::Private => {
                self.emit(Op::Dup2);
                self.emit(Op::GetPrivate);
            }
            LValue::Super => {
                self.emit(Op::ToKey);
                self.emit(Op::Dup3);
                self.emit(Op::SuperGet);
            }
            LValue::Invalid => self.emit(Op::Undef),
        }
        Ok(())
    }
    /// [base.. v -> v?] stores, keeping the value as the result when `keep`.
    fn put_lvalue(&mut self, lv: &LValue, keep: bool) -> Res {
        if keep {
            self.emit(match lv.depth() {
                0 => Op::Dup,
                1 => Op::Insert2,
                2 => Op::Insert3,
                _ => Op::Insert4,
            });
        }
        match lv {
            LValue::Ident { name, has_ref } => {
                let r = self.resolve(name);
                if *has_ref {
                    let end = self.label();
                    let atom = self.atom16(name)?;
                    self.emit(Op::PutRef { atom, jump: end });
                    self.put_target(name, &r.target);
                    self.bind_label(end);
                } else {
                    self.put_target(name, &r.target);
                }
            }
            LValue::Field(a) => {
                let i = self.ic(a);
                self.emit(Op::PutField(i));
            }
            LValue::Index => self.emit(Op::PutIndex),
            LValue::Private => self.emit(Op::PutPrivate),
            LValue::Super => self.emit(Op::SuperPut),
            LValue::Invalid => self.emit(Op::Drop),
        }
        Ok(())
    }
    fn private_name(&mut self, name: &str) -> Res {
        self.get_name(&format!("#{name}"), false)
    }

    // ------------------------------------------------------------ expressions

    /// Evaluates for side effects only.
    fn discard(&mut self, e: &Expr) -> Res {
        match &e.kind {
            ExprKind::Update { delta, target, .. } => self.update(*delta, true, target, false, e.pos),
            ExprKind::Assign { op, target, value, infer_name } => {
                self.assign(*op, target, value, *infer_name, false, e.pos)
            }
            ExprKind::Sequence(v) => v.iter().try_for_each(|e| self.discard(e)),
            ExprKind::Unary(UnaryOp::Void, e) => self.discard(e),
            ExprKind::Logical(op @ (LogicalOp::And | LogicalOp::Or), a, b) => {
                let end = self.label();
                if *op == LogicalOp::And {
                    self.jump_if_false(a, end)?;
                } else {
                    self.jump_if_true(a, end)?;
                }
                self.discard(b)?;
                self.bind_label(end);
                Ok(())
            }
            ExprKind::Cond(t, a, b) => {
                let (no, end) = (self.label(), self.label());
                self.jump_if_false(t, no)?;
                self.discard(a)?;
                self.emit(Op::Jump(end));
                self.bind_label(no);
                self.discard(b)?;
                self.bind_label(end);
                Ok(())
            }
            _ => {
                self.expr(e)?;
                self.emit(Op::Drop);
                Ok(())
            }
        }
    }

    fn last_op(&mut self) -> Option<Op> {
        let f = self.f();
        if f.ops.len() > f.barrier { f.ops.last().copied() } else { None }
    }

    fn jump_if_false(&mut self, e: &Expr, target: Label) -> Res {
        match &e.kind {
            ExprKind::Unary(UnaryOp::Not, x) => return self.jump_if_true(x, target),
            ExprKind::Logical(LogicalOp::And, a, b) => {
                self.jump_if_false(a, target)?;
                return self.jump_if_false(b, target);
            }
            ExprKind::Logical(LogicalOp::Or, a, b) => {
                let yes = self.label();
                self.jump_if_true(a, yes)?;
                self.jump_if_false(b, target)?;
                self.bind_label(yes);
                return Ok(());
            }
            _ => {}
        }
        self.expr(e)?;
        let fused = match self.last_op() {
            Some(Op::Lt) => Op::JumpNotLt(target),
            Some(Op::Le) => Op::JumpNotLe(target),
            Some(Op::Gt) => Op::JumpNotGt(target),
            Some(Op::Ge) => Op::JumpNotGe(target),
            Some(Op::StrictEq) => Op::JumpNotStrictEq(target),
            Some(Op::StrictNe) => Op::JumpNotStrictNe(target),
            Some(Op::Not) => Op::JumpIf(target),
            _ => {
                self.emit(Op::JumpIfNot(target));
                return Ok(());
            }
        };
        self.f().ops.pop();
        self.emit(fused);
        Ok(())
    }
    fn jump_if_true(&mut self, e: &Expr, target: Label) -> Res {
        match &e.kind {
            ExprKind::Unary(UnaryOp::Not, x) => return self.jump_if_false(x, target),
            ExprKind::Logical(LogicalOp::Or, a, b) => {
                self.jump_if_true(a, target)?;
                return self.jump_if_true(b, target);
            }
            ExprKind::Logical(LogicalOp::And, a, b) => {
                let no = self.label();
                self.jump_if_false(a, no)?;
                self.jump_if_true(b, target)?;
                self.bind_label(no);
                return Ok(());
            }
            _ => {}
        }
        self.expr(e)?;
        self.jump_if(target);
        Ok(())
    }
    /// Jumps when the value on the stack is truthy.
    fn jump_if(&mut self, target: Label) {
        let fused = match self.last_op() {
            Some(Op::StrictEq) => Op::JumpNotStrictNe(target),
            Some(Op::StrictNe) => Op::JumpNotStrictEq(target),
            _ => return self.emit(Op::JumpIf(target)),
        };
        self.f().ops.pop();
        self.emit(fused);
    }

    fn expr(&mut self, e: &Expr) -> Res {
        match &e.kind {
            ExprKind::Number(n) => self.number(*n),
            ExprKind::String(s) => self.string(s),
            ExprKind::BigInt(d) => {
                let v = num_bigint::BigInt::parse_bytes(d.as_bytes(), 10).unwrap_or_default();
                self.push_const(ConstKey::Big(d.clone()), || Value::bigint(v));
            }
            ExprKind::Bool(b) => self.emit(if *b { Op::True } else { Op::False }),
            ExprKind::Null => self.emit(Op::Null),
            ExprKind::This => {
                self.mark(e.pos);
                self.special(Special::This, false);
            }
            ExprKind::Ident(n) => {
                self.mark(e.pos);
                self.get_name(n, false)?;
            }
            ExprKind::Regex { pattern, flags } => {
                let f = self.f();
                f.regexes.push(RegexLit {
                    source: wstr(pattern),
                    flags: JsStr::from(&**flags),
                    program: RefCell::new(None),
                });
                let i = f.regexes.len() as u32 - 1;
                self.emit(Op::Regexp(i));
            }
            ExprKind::Template(t) => {
                let mut first = true;
                for (i, p) in t.parts.iter().enumerate() {
                    let text = p.cooked.as_ref().unwrap_or(&p.raw);
                    if !text.is_empty() || (i == 0 && t.exprs.is_empty()) {
                        self.string(text);
                        if !first {
                            self.emit(Op::Add);
                        }
                        first = false;
                    }
                    if let Some(x) = t.exprs.get(i) {
                        self.expr(x)?;
                        self.emit(Op::ToStr);
                        if !first {
                            self.emit(Op::Add);
                        }
                        first = false;
                    }
                }
            }
            ExprKind::TaggedTemplate { tag, quasi } => {
                self.callee(tag)?;
                let parts = quasi.parts.iter().map(|p| (p.cooked.as_ref().map(wstr), wstr(&p.raw))).collect();
                let f = self.f();
                f.templates.push(TemplateLit { parts, object: RefCell::new(None) });
                let i = f.templates.len() as u32 - 1;
                self.emit(Op::TemplateObject(i));
                quasi.exprs.iter().try_for_each(|x| self.expr(x))?;
                self.emit_at(e.pos, Op::Call(quasi.exprs.len() as u32 + 1));
            }
            ExprKind::Array(items) => self.array(items)?,
            ExprKind::Object(members) => self.object(members)?,
            ExprKind::Function(_) | ExprKind::Class(_) => self.function_like(e, None)?,
            ExprKind::Unary(op, x) => self.unary(*op, x, e.pos)?,
            ExprKind::Update { delta, prefix, target } => self.update(*delta, *prefix, target, true, e.pos)?,
            ExprKind::Binary(..) => self.binary(e)?,
            ExprKind::Logical(op, a, b) => {
                self.expr(a)?;
                let end = self.label();
                self.emit(match op {
                    LogicalOp::And => Op::JumpIfNotKeep(end),
                    LogicalOp::Or => Op::JumpIfKeep(end),
                    LogicalOp::Nullish => Op::JumpIfNotNullishKeep(end),
                });
                self.expr(b)?;
                self.bind_label(end);
            }
            ExprKind::Assign { op, target, value, infer_name } => {
                self.assign(*op, target, value, *infer_name, true, e.pos)?;
            }
            ExprKind::Cond(t, a, b) => {
                let (no, end) = (self.label(), self.label());
                self.jump_if_false(t, no)?;
                self.expr(a)?;
                self.emit(Op::Jump(end));
                self.bind_label(no);
                self.expr(b)?;
                self.bind_label(end);
            }
            ExprKind::Call { callee, args, optional } => {
                let bare = if let ExprKind::Paren(x) = &callee.kind { x } else { callee };
                if let (ExprKind::Ident(n), false) = (&bare.kind, *optional)
                    && &**n == "eval"
                {
                    return self.direct_eval(args, e.pos);
                }
                self.callee(callee)?;
                if *optional {
                    self.opt_jump(1);
                }
                self.call_args(args, e.pos, Op::Call, Op::CallSpread)?;
            }
            ExprKind::New { callee, args } => {
                self.emit(Op::Reserve);
                self.expr(callee)?;
                self.call_args(args, e.pos, Op::New, Op::NewSpread)?;
            }
            ExprKind::Member { object, name, optional } => {
                self.expr(object)?;
                if *optional {
                    self.opt_jump(0);
                }
                self.mark(e.pos);
                self.get_field(&Atom::from(&**name));
            }
            ExprKind::Index { object, index, optional } => {
                self.expr(object)?;
                if *optional {
                    self.opt_jump(0);
                }
                self.expr(index)?;
                self.emit_at(e.pos, Op::GetIndex);
            }
            ExprKind::PrivateMember { object, name, optional } => {
                self.expr(object)?;
                if *optional {
                    self.opt_jump(0);
                }
                self.private_name(name)?;
                self.emit_at(e.pos, Op::GetPrivate);
            }
            ExprKind::PrivateIn { name, object } => {
                self.expr(object)?;
                self.private_name(name)?;
                self.emit_at(e.pos, Op::HasPrivate);
            }
            ExprKind::SuperMember(_) | ExprKind::SuperIndex(_) => {
                self.prepare_expr(e)?;
                self.emit(Op::SuperGet);
            }
            ExprKind::SuperCall(args) => self.super_call(args, e.pos)?,
            ExprKind::OptionalChain(x) => {
                let end = self.label();
                self.chains.push(end);
                self.expr(x)?;
                self.chains.pop();
                self.bind_label(end);
            }
            ExprKind::Sequence(v) => {
                for (i, x) in v.iter().enumerate() {
                    if i + 1 == v.len() { self.expr(x)? } else { self.discard(x)? }
                }
            }
            ExprKind::Paren(x) => self.expr(x)?,
            ExprKind::Yield { arg, delegate } => self.yield_expr(arg.as_deref(), *delegate)?,
            ExprKind::Await(x) => {
                self.expr(x)?;
                self.mark(e.pos);
                self.await_op();
            }
            ExprKind::ImportCall { specifier, options } => {
                self.expr(specifier)?;
                match options {
                    Some(o) => self.expr(o)?,
                    None => self.emit(Op::Undef),
                }
                self.emit_at(e.pos, Op::ImportCall);
            }
            ExprKind::ImportMeta => self.emit(Op::ImportMeta),
            ExprKind::NewTarget => self.special(Special::NewTarget, false),
        }
        Ok(())
    }

    fn opt_jump(&mut self, drop: u16) {
        if let Some(&jump) = self.chains.last() {
            self.emit(Op::OptJump { drop, jump });
        }
    }

    /// Left-associative chains can be tens of thousands long, so walk them in a loop.
    fn binary(&mut self, e: &Expr) -> Res {
        let mut spine = Vec::new();
        let mut cur = e;
        while let ExprKind::Binary(op, a, b) = &cur.kind {
            spine.push((*op, &**b, cur.pos));
            cur = a;
        }
        // `'x' == y` compares like `y == 'x'`, which can use the constant in place.
        if let Some((op, b, _)) = spine.last_mut()
            && matches!(op, BinaryOp::Eq | BinaryOp::StrictEq | BinaryOp::Ne | BinaryOp::StrictNe)
            && matches!(cur.kind, ExprKind::String(_) | ExprKind::Number(_) | ExprKind::Null)
        {
            std::mem::swap(&mut cur, b);
        }
        self.expr(cur)?;
        for (op, b, pos) in spine.into_iter().rev() {
            if let ExprKind::String(s) = &b.kind
                && let Some(t) = JsType::from_name(s)
                && matches!(op, BinaryOp::Eq | BinaryOp::StrictEq | BinaryOp::Ne | BinaryOp::StrictNe)
                && self.last_op() == Some(Op::TypeOf)
            {
                self.f().ops.pop();
                self.emit(Op::TypeIs(t));
                if matches!(op, BinaryOp::Ne | BinaryOp::StrictNe) {
                    self.emit(Op::Not);
                }
                continue;
            }
            self.expr(b)?;
            self.mark(pos);
            self.binary_op(op);
        }
        Ok(())
    }
    fn binary_op(&mut self, op: BinaryOp) {
        self.emit(match op {
            BinaryOp::Add => Op::Add,
            BinaryOp::Sub => Op::Sub,
            BinaryOp::Mul => Op::Mul,
            BinaryOp::Div => Op::Div,
            BinaryOp::Mod => Op::Mod,
            BinaryOp::Exp => Op::Exp,
            BinaryOp::Shl => Op::Shl,
            BinaryOp::Shr => Op::Shr,
            BinaryOp::UShr => Op::UShr,
            BinaryOp::BitAnd => Op::BitAnd,
            BinaryOp::BitOr => Op::BitOr,
            BinaryOp::BitXor => Op::BitXor,
            BinaryOp::Lt => Op::Lt,
            BinaryOp::Le => Op::Le,
            BinaryOp::Gt => Op::Gt,
            BinaryOp::Ge => Op::Ge,
            BinaryOp::Eq => Op::Eq,
            BinaryOp::Ne => Op::Ne,
            BinaryOp::StrictEq => Op::StrictEq,
            BinaryOp::StrictNe => Op::StrictNe,
            BinaryOp::In => Op::In,
            BinaryOp::InstanceOf => Op::InstanceOf,
        });
    }

    fn unary(&mut self, op: UnaryOp, x: &Expr, pos: u32) -> Res {
        match op {
            UnaryOp::Delete => return self.delete(x, pos),
            UnaryOp::TypeOf => {
                let mut inner = x;
                while let ExprKind::Paren(p) = &inner.kind {
                    inner = p;
                }
                match &inner.kind {
                    ExprKind::Ident(n) => self.get_name(n, true)?,
                    _ => self.expr(x)?,
                }
                self.emit(Op::TypeOf);
                return Ok(());
            }
            UnaryOp::Neg => {
                if let ExprKind::Number(n) = &x.kind {
                    self.number(-n);
                    return Ok(());
                }
            }
            _ => {}
        }
        self.expr(x)?;
        self.mark(pos);
        match op {
            UnaryOp::Neg => self.emit(Op::Neg),
            UnaryOp::Plus => self.emit(Op::Plus),
            UnaryOp::Not => self.emit(Op::Not),
            UnaryOp::BitNot => self.emit(Op::BitNot),
            _ => {
                self.emit(Op::Drop);
                self.emit(Op::Undef);
            }
        }
        Ok(())
    }

    fn delete(&mut self, x: &Expr, pos: u32) -> Res {
        match &x.kind {
            ExprKind::Paren(p) => return self.delete(p, pos),
            ExprKind::Member { object, name, optional } => {
                self.expr(object)?;
                if *optional {
                    self.opt_jump(0);
                }
                let i = self.ic(&Atom::from(&**name));
                self.emit_at(pos, Op::DeleteField(i));
            }
            ExprKind::Index { object, index, optional } => {
                self.expr(object)?;
                if *optional {
                    self.opt_jump(0);
                }
                self.expr(index)?;
                self.emit_at(pos, Op::DeleteIndex);
            }
            ExprKind::OptionalChain(inner) => {
                let (short, end) = (self.label(), self.label());
                self.chains.push(short);
                self.delete(inner, pos)?;
                self.chains.pop();
                self.emit(Op::Jump(end));
                self.bind_label(short);
                self.emit(Op::Drop);
                self.emit(Op::True);
                self.bind_label(end);
            }
            ExprKind::SuperMember(_) | ExprKind::SuperIndex(_) => {
                self.special(Special::This, false);
                self.emit(Op::Drop);
                if let ExprKind::SuperIndex(i) = &x.kind {
                    self.expr(i)?;
                    self.emit(Op::Drop);
                }
                self.mark(pos);
                let m = self.message("Unsupported reference to 'super'");
                self.emit(Op::ThrowRef(m));
                self.emit(Op::True);
            }
            ExprKind::Ident(n) => {
                let r = self.resolve(n);
                let end = self.label();
                self.dynamic_ops(n, &r.dynamic, end, |atom, jump| Op::WithDelete { atom, jump }, |atom, jump| {
                    Op::VarDelete { atom, jump }
                })?;
                match r.target {
                    Target::Var(..) => self.emit(Op::False),
                    Target::Global => {
                        let a = self.atom_str(n);
                        self.emit(Op::DeleteName(a));
                    }
                }
                self.bind_label(end);
            }
            _ => {
                self.expr(x)?;
                self.emit(Op::Drop);
                self.emit(Op::True);
            }
        }
        Ok(())
    }

    fn update(&mut self, delta: i8, prefix: bool, target: &Pattern, keep: bool, pos: u32) -> Res {
        self.mark(pos);
        if let (PatternKind::Ident(n), false) = (&target.kind, keep) {
            let r = self.resolve(n);
            if let (true, Target::Var(VarRef::Bind(b), EvalNameKind::Var { .. })) = (r.dynamic.is_empty(), &r.target)
                && !self.needs_check(VarRef::Bind(*b), EvalNameKind::Special)
            {
                self.emit(if delta > 0 { Op::IncBind(*b) } else { Op::DecBind(*b) });
                return Ok(());
            }
        }
        let lv = self.prepare(target)?;
        self.get_lvalue(&lv)?;
        self.mark(pos);
        if prefix || !keep {
            self.emit(if delta > 0 { Op::Inc } else { Op::Dec });
            self.mark(place(target));
            return self.put_lvalue(&lv, keep);
        }
        self.emit(if delta > 0 { Op::PostInc } else { Op::PostDec });
        match lv.depth() {
            0 => {}
            1 => self.emit(Op::Perm3),
            2 => self.emit(Op::Perm4),
            _ => self.emit(Op::Perm5),
        }
        self.mark(place(target));
        self.put_lvalue(&lv, false)
    }

    fn assign(&mut self, op: AssignOp, target: &Pattern, value: &Expr, infer: bool, keep: bool, pos: u32) -> Res {
        let named = |c: &mut Self| match &target.kind {
            PatternKind::Ident(n) if infer => c.named_expr(value, n),
            _ => c.expr(value),
        };
        if let PatternKind::Array { .. } | PatternKind::Object { .. } = &target.kind {
            self.expr(value)?;
            if keep {
                self.emit(Op::Dup);
            }
            return self.bind_pattern(target, BindMode::Assign);
        }
        let lv = self.prepare(target)?;
        match op {
            AssignOp::Assign => {
                named(self)?;
                self.mark(place(target));
                self.put_lvalue(&lv, keep)
            }
            AssignOp::Binary(b) => {
                self.mark(place(target));
                self.get_lvalue(&lv)?;
                self.expr(value)?;
                self.mark(pos);
                self.binary_op(b);
                self.mark(place(target));
                self.put_lvalue(&lv, keep)
            }
            AssignOp::Logical(l) => {
                let (short, end) = (self.label(), self.label());
                self.mark(place(target));
                self.get_lvalue(&lv)?;
                self.emit(match l {
                    LogicalOp::And => Op::JumpIfNotKeep(short),
                    LogicalOp::Or => Op::JumpIfKeep(short),
                    LogicalOp::Nullish => Op::JumpIfNotNullishKeep(short),
                });
                named(self)?;
                self.mark(place(target));
                self.put_lvalue(&lv, keep)?;
                self.emit(Op::Jump(end));
                self.bind_label(short);
                // [base.. v]
                for _ in 0..lv.depth() {
                    self.emit(Op::Nip);
                }
                if !keep {
                    self.emit(Op::Drop);
                }
                self.bind_label(end);
                Ok(())
            }
        }
    }

    fn array(&mut self, items: &[Element]) -> Res {
        let n = items.iter().take(64).take_while(|e| matches!(e, Element::Expr(_))).count();
        for e in &items[..n] {
            if let Element::Expr(e) = e {
                self.expr(e)?;
            }
        }
        self.emit(Op::NewArray(n as u32));
        for e in &items[n..] {
            match e {
                Element::Hole => self.emit(Op::ArrayHole),
                Element::Expr(e) => {
                    self.expr(e)?;
                    self.emit(Op::ArrayPush);
                }
                Element::Spread(e) => {
                    self.expr(e)?;
                    self.emit_at(e.pos, Op::ArraySpread);
                }
            }
        }
        Ok(())
    }

    fn object(&mut self, members: &[ObjectMember]) -> Res {
        // Plain `{a: 1, b: 2}` with a layout computed once.
        let mut names: Vec<Atom> = Vec::new();
        let simple = members.len() <= 48
            && members.iter().all(|m| match m {
                ObjectMember::Prop { key, is_proto: false, .. } => match static_name(key) {
                    Some(a) if !names.contains(&a) => {
                        names.push(a);
                        true
                    }
                    _ => false,
                },
                _ => false,
            });
        if simple && !members.is_empty() {
            for (m, name) in members.iter().zip(&names) {
                if let ObjectMember::Prop { value, .. } = m {
                    self.named_expr(value, &name.as_str().to_string())?;
                }
            }
            let f = self.f();
            f.literals.push(ObjectLit { names, shape: OnceCell::new() });
            let i = f.literals.len() as u32 - 1;
            self.emit(Op::NewObjectLit(i));
            return Ok(());
        }
        self.emit(Op::NewObject);
        for m in members {
            match m {
                ObjectMember::Spread(e) => {
                    self.expr(e)?;
                    self.emit(Op::CopyData);
                }
                ObjectMember::Prop { value, is_proto: true, .. } => {
                    self.expr(value)?;
                    self.emit(Op::SetProto);
                }
                ObjectMember::Prop { key, value, .. } => match static_name(key) {
                    Some(a) => {
                        self.named_expr(value, &a.as_str().to_string())?;
                        let i = self.atom(&a);
                        self.emit(Op::DefineField(i));
                    }
                    None => {
                        self.prop_key(key)?;
                        self.keyed_value(key, value)?;
                        self.emit(Op::DefineIndex);
                    }
                },
                ObjectMember::Method { key, func } => self.method(key, func, 0, true)?,
                ObjectMember::Getter { key, func } => self.method(key, func, 1, true)?,
                ObjectMember::Setter { key, func } => self.method(key, func, 2, true)?,
            }
        }
        Ok(())
    }
    /// [key -> key v] value of a property whose key is on the stack.
    fn keyed_value(&mut self, key: &PropKey, value: &Expr) -> Res {
        if !is_anonymous_fn(value) {
            return self.expr(value);
        }
        match key_name(key, "") {
            Some(n) => self.function_like(value, Some(n)),
            None => {
                self.function_like(value, None)?;
                self.emit(Op::SetNameComputed(0));
                Ok(())
            }
        }
    }
    /// [-> key] converted to a property key.
    fn prop_key(&mut self, key: &PropKey) -> Res {
        if let PropKey::Computed(e) = key {
            self.expr(e)?;
            self.emit(Op::ToKey);
        } else {
            self.static_key(key);
        }
        Ok(())
    }
    /// [obj -> obj] defines a method or accessor.
    fn method(&mut self, key: &PropKey, func: &Rc<Function>, kind: u8, enumerable: bool) -> Res {
        self.prop_key(key)?;
        let name = key_name(key, ["", "get ", "set "][kind as usize]);
        let computed = name.is_none();
        let i = self.function(func, Some(name.unwrap_or_else(JsStr::empty)))?;
        self.emit(Op::Closure(i));
        self.emit(Op::DefineMethod { kind: kind | if computed { 4 } else { 0 }, enumerable });
        Ok(())
    }

    /// [-> this f]
    fn callee(&mut self, e: &Expr) -> Res {
        match &e.kind {
            ExprKind::Paren(x) if !matches!(x.kind, ExprKind::Ident(_)) => return self.callee(x),
            ExprKind::Member { object, name, optional } => {
                self.expr(object)?;
                if *optional {
                    self.opt_jump(0);
                }
                let i = self.ic(&Atom::from(&**name));
                self.emit_at(e.pos, Op::GetField2(i));
            }
            ExprKind::Index { object, index, optional } => {
                self.expr(object)?;
                if *optional {
                    self.opt_jump(0);
                }
                self.expr(index)?;
                self.emit_at(e.pos, Op::GetIndex2);
            }
            ExprKind::PrivateMember { object, name, optional } => {
                self.expr(object)?;
                if *optional {
                    self.opt_jump(0);
                }
                self.private_name(name)?;
                self.emit_at(e.pos, Op::GetPrivate2);
            }
            ExprKind::SuperMember(_) | ExprKind::SuperIndex(_) => {
                self.special(Special::This, false);
                self.prepare_expr(e)?;
                self.emit(Op::SuperGet);
            }
            ExprKind::OptionalChain(x)
                if matches!(x.kind, ExprKind::Member { .. } | ExprKind::Index { .. } | ExprKind::PrivateMember { .. }) =>
            {
                let (short, end) = (self.label(), self.label());
                self.chains.push(short);
                self.callee(x)?;
                self.chains.pop();
                self.emit(Op::Jump(end));
                self.bind_label(short);
                self.emit(Op::Undef);
                self.bind_label(end);
            }
            ExprKind::Ident(n) => {
                self.mark(e.pos);
                let r = self.resolve(n);
                let end = self.label();
                self.dynamic_ops(n, &r.dynamic, end, |atom, jump| Op::WithCall { atom, jump }, |atom, jump| {
                    Op::VarCall { atom, jump }
                })?;
                self.emit(Op::Undef);
                self.get_target(n, &r.target, false);
                if !r.dynamic.is_empty() {
                    self.bind_label(end);
                }
            }
            // The chain may end inside this call, so nothing may be below it on the stack.
            ExprKind::Call { .. } if !self.chains.is_empty() => {
                self.expr(e)?;
                self.emit(Op::Undef);
                self.emit(Op::Swap);
            }
            _ => {
                self.emit(Op::Undef);
                self.expr(e)?;
            }
        }
        Ok(())
    }

    fn call_args(&mut self, args: &[Element], pos: u32, plain: fn(u32) -> Op, spread: Op) -> Res {
        if args.iter().all(|a| matches!(a, Element::Expr(_))) {
            for a in args {
                if let Element::Expr(e) = a {
                    self.expr(e)?;
                }
            }
            self.emit_at(pos, plain(args.len() as u32));
        } else {
            self.array(args)?;
            self.emit_at(pos, spread);
        }
        Ok(())
    }

    fn super_call(&mut self, args: &[Element], pos: u32) -> Res {
        self.special(Special::Func, false);
        self.emit(Op::SuperCtor);
        self.special(Special::NewTarget, false);
        self.call_args(args, pos, Op::SuperCall, Op::SuperCallSpread)?;
        self.bind_this();
        Ok(())
    }
    /// [r -> this] after super(): binds `this` and runs field initializers.
    fn bind_this(&mut self) {
        let Some((v, _)) = self.special_ref(Special::This) else { return };
        self.get_ref(v, false);
        self.emit(Op::CheckThisUninit);
        self.emit(Op::Dup);
        self.emit(match v {
            VarRef::Bind(b) => Op::InitBind(b),
            VarRef::Up(u) => Op::InitUp(u),
        });
        self.special(Special::Func, false);
        self.emit(Op::RunFields);
    }

    fn yield_expr(&mut self, arg: Option<&Expr>, delegate: bool) -> Res {
        let is_async = self.f().is_async;
        match arg {
            Some(e) => self.expr(e)?,
            None => self.emit(Op::Undef),
        }
        if !delegate {
            if is_async {
                self.await_op();
            }
            let next = self.label();
            self.emit(Op::Yield(next));
            // Resumed by return(v).
            self.debug_stop(StatementKind::Entry, 0);
            if is_async {
                self.await_op();
            }
            self.return_value()?;
            self.bind_label(next);
            self.debug_stop(StatementKind::Entry, 0);
            return Ok(());
        }
        let (start, no_return, done, end) = (self.label(), self.label(), self.label(), self.label());
        self.emit(if is_async { Op::AsyncIterStart } else { Op::IterStart });
        self.emit(Op::Undef);
        self.bind_label(start);
        self.emit(Op::DelegateCall { is_async, jump: no_return });
        if is_async {
            self.await_op();
        }
        self.emit(Op::DelegateCheck(done));
        self.emit(Op::DelegateYield);
        self.debug_stop(StatementKind::Entry, 0);
        self.emit(Op::Loop(start));
        // The inner iterator has no return method: just return the value.
        self.bind_label(no_return);
        if is_async {
            self.await_op();
        }
        self.emit(Op::Nip);
        self.emit(Op::Nip);
        self.return_value()?;
        self.bind_label(done);
        // [iter next v]
        self.emit(Op::Nip);
        self.emit(Op::Nip);
        self.emit(Op::ResumedByReturn);
        self.emit(Op::JumpIfNot(end));
        self.return_value()?;
        self.bind_label(end);
        Ok(())
    }

    fn direct_eval(&mut self, args: &[Element], pos: u32) -> Res {
        let callee = Expr { pos, kind: ExprKind::Ident("eval".into()) };
        self.callee(&callee)?;
        let scope = self.eval_scope();
        if args.iter().all(|a| matches!(a, Element::Expr(_))) && args.len() < 1000 {
            for a in args {
                if let Element::Expr(e) = a {
                    self.expr(e)?;
                }
            }
            self.emit_at(pos, Op::Eval { argc: args.len() as u16, scope });
        } else {
            self.array(args)?;
            self.emit_at(pos, Op::EvalSpread(scope));
        }
        Ok(())
    }

    /// Records everything visible here for a direct eval.
    fn eval_scope(&mut self) -> u32 {
        let top = self.funcs.len() - 1;
        let mut names: Vec<EvalName> = Vec::new();
        let push = |names: &mut Vec<EvalName>, name: &str, kind, v: VarRef| {
            names.push(EvalName { name: name.into(), kind, cell: v.into() });
        };
        for level in (0..=top).rev() {
            for s in (0..self.funcs[level].scopes.len()).rev() {
                let list: Vec<(Name, u32)> =
                    self.funcs[level].scopes[s].names.iter().map(|(n, b)| (n.clone(), *b)).collect();
                for (n, b) in list {
                    let strict = self.funcs[level].strict;
                    let kind = Self::name_kind(&self.funcs[level].bindings[b as usize], strict);
                    let v = self.eval_import(level, b);
                    push(&mut names, &n, kind, v);
                }
                if let Some(d) = self.funcs[level].scopes[s].dynamic {
                    let v = self.eval_import(level, d.binding);
                    let kind = if d.is_with { EvalNameKind::With } else { EvalNameKind::VarObject };
                    push(&mut names, "", kind, v);
                }
            }
            let f = &self.funcs[level];
            if !f.is_arrow && !f.is_program && !f.is_field_init {
                let b = self.arguments_binding(level);
                let v = self.eval_import(level, b);
                push(&mut names, "arguments", EvalNameKind::Var { check: false, lexical: false }, v);
            }
            if let Some(n) = self.funcs[level].self_name.clone() {
                let silent = !self.funcs[level].strict;
                let b = self.fn_name_binding(level);
                let v = self.eval_import(level, b);
                push(&mut names, &n, EvalNameKind::Const { silent, check: false }, v);
            }
            if !self.funcs[level].is_program {
                names.push(EvalName { name: "".into(), kind: EvalNameKind::FunctionScope, cell: Capture::Up(0) });
            }
        }
        for i in 0..self.outer.len() {
            let n = self.outer[i].clone();
            if matches!(n.kind, EvalNameKind::Special) {
                continue;
            }
            if n.kind == EvalNameKind::FunctionScope {
                names.push(n);
                continue;
            }
            let v = self.import_outer(i as u32, n.kind);
            push(&mut names, &n.name, n.kind, v);
        }
        // `this` and friends come from the nearest non-arrow function.
        for (i, s) in [Special::This, Special::NewTarget, Special::Home, Special::Func].into_iter().enumerate() {
            let v = self.special_cell(s);
            push(&mut names, SPECIAL_NAMES[i], EvalNameKind::Special, v);
        }
        let mut level = top;
        while self.funcs[level].is_arrow && level > 0 {
            level -= 1;
        }
        let f = &self.funcs[level];
        let outer = if f.is_program { self.outer_scope } else { None };
        let in_function = !f.is_program || outer.is_some_and(|o| o.in_function);
        // `var` belongs to the innermost function, arrows included.
        let global_vars = self.funcs.iter().all(|f| f.is_program) && self.outer_scope.is_none_or(|o| o.global_vars);
        let scope = EvalScope {
            names: Rc::new(names),
            strict: self.f().strict,
            in_function,
            in_params: self.f().in_params,
            allow_super_prop: self.funcs[level].has_super_prop || outer.is_some_and(|o| o.allow_super_prop),
            allow_super_call: self.funcs[level].is_derived || outer.is_some_and(|o| o.allow_super_call),
            forbid_arguments: self.funcs[level].is_field_init || outer.is_some_and(|o| o.forbid_arguments),
            global_vars,
        };
        let f = self.f();
        f.eval_scopes.push(scope);
        f.eval_scopes.len() as u32 - 1
    }
    /// Like `special_ref`, but always in a cell.
    fn special_cell(&mut self, s: Special) -> VarRef {
        let v = match self.special_ref(s) {
            Some((v, _)) => v,
            None => VarRef::Bind(self.special_binding(self.funcs.len() - 1, s)),
        };
        if let VarRef::Bind(b) = v {
            self.f().bindings[b as usize].captured = true;
        }
        v
    }
    fn eval_import(&mut self, level: usize, b: u32) -> VarRef {
        let v = self.import(level, b);
        if let VarRef::Bind(b) = v {
            let b = &mut self.f().bindings[b as usize];
            b.captured = true;
            b.checked = true;
        }
        v
    }

    // ------------------------------------------------------------ classes

    fn synthetic(&mut self, is_field_init: bool) {
        self.funcs.push(Func {
            strict: true,
            is_field_init,
            simple_params: true,
            has_super_prop: true,
            scopes: vec![ScopeInfo { is_var_scope: true, ..ScopeInfo::default() }],
            ..Func::default()
        });
        self.start_debugging();
        self.debug_stop(StatementKind::Entry, 0);
    }
    fn finish_synthetic(&mut self, name: JsStr, span: Span) -> Res<u32> {
        let (code, _, _) = self.finish(name, 0, span)?;
        let f = self.f();
        f.children.push(code);
        Ok(f.children.len() as u32 - 1)
    }

    /// [-> ctor]
    fn class(&mut self, c: &Class, name: Option<JsStr>) -> Res {
        let was_strict = std::mem::replace(&mut self.f().strict, true);
        let r = self.class_inner(c, name);
        self.f().strict = was_strict;
        r
    }
    fn class_inner(&mut self, c: &Class, name: Option<JsStr>) -> Res {
        let name = name.or_else(|| c.name.as_ref().map(|n| JsStr::from(&**n))).unwrap_or_else(JsStr::empty);
        self.push_scope();
        let mut inner = None;
        if let Some(n) = &c.name {
            let b = self.declare(n, BindKind::Const, true);
            self.emit(Op::UninitBind(b));
            inner = Some(b);
        }
        for m in &c.members {
            if let PropKey::Private(n) = &m.key {
                let key: Name = format!("#{n}").into();
                let known = self.f().scopes.last().is_some_and(|s| s.names.contains_key(&key));
                if !known {
                    let b = self.declare(&key, BindKind::Var, false);
                    self.emit(Op::UninitBind(b));
                    let a = self.atom_str(n);
                    self.emit(Op::NewPrivateName(a));
                    self.emit(Op::PutBind(b));
                }
            }
        }
        match &c.superclass {
            Some(e) => self.expr(e)?,
            None => self.emit(Op::Uninit),
        }
        let ctor = match &c.constructor {
            Some(f) => {
                let i = self.function(f, Some(name))?;
                self.f().children[i as usize].span = c.span;
                i
            }
            None => self.default_ctor(c, name)?,
        };
        self.emit(Op::Closure(ctor));
        self.mark(c.superclass.as_ref().map_or(c.span.start, |e| e.pos));
        self.emit(Op::DefineClass);

        // [ctor proto]. Computed field keys and private methods wait in hidden bindings.
        enum Init<'a> {
            Field(&'a PropKey, Option<u32>, Option<&'a Expr>),
            Private(&'a str, u32, u8),
            Block(&'a Rc<Function>),
        }
        let mut instance: Vec<Init> = Vec::new();
        let mut statics: Vec<Init> = Vec::new();
        let (mut n_instance_methods, mut n_static_methods) = (0, 0);
        for m in &c.members {
            let (func, kind) = match &m.kind {
                ClassMemberKind::Method(f) => (f, 0),
                ClassMemberKind::Getter(f) => (f, 1),
                ClassMemberKind::Setter(f) => (f, 2),
                ClassMemberKind::Field { value, .. } => {
                    let key = if let PropKey::Computed(_) = &m.key {
                        self.prop_key(&m.key)?;
                        let b = self.hidden();
                        self.emit(Op::PutBind(b));
                        Some(b)
                    } else {
                        None
                    };
                    let list = if m.is_static { &mut statics } else { &mut instance };
                    list.push(Init::Field(&m.key, key, value.as_ref()));
                    continue;
                }
                ClassMemberKind::StaticBlock(f) => {
                    statics.push(Init::Block(f));
                    continue;
                }
            };
            if let PropKey::Private(n) = &m.key {
                let fname = key_name(&m.key, ["", "get ", "set "][kind as usize]);
                let i = self.function(func, fname)?;
                if m.is_static {
                    self.emit(Op::Pick(1));
                } else {
                    self.emit(Op::Dup);
                }
                self.emit(Op::Closure(i));
                self.emit(Op::SetHome);
                self.emit(Op::Nip);
                let b = self.hidden();
                self.emit(Op::PutBind(b));
                // Private methods exist before any field initializer runs.
                if m.is_static {
                    statics.insert(n_static_methods, Init::Private(n, b, kind));
                    n_static_methods += 1;
                } else {
                    instance.insert(n_instance_methods, Init::Private(n, b, kind));
                    n_instance_methods += 1;
                }
                continue;
            }
            if m.is_static {
                self.emit(Op::Swap);
            }
            self.method(&m.key, func, kind, false)?;
            if m.is_static {
                self.emit(Op::Swap);
            }
        }
        let compile_init = |this: &mut Self, list: &[Init]| -> Res<u32> {
            this.synthetic(true);
            for i in list {
                this.emit(Op::This);
                match i {
                    Init::Private(n, b, kind) => {
                        this.private_name(n)?;
                        let level = this.funcs.len() - 2;
                        let v = this.import(level, *b);
                        this.get_ref(v, false);
                        this.emit(Op::DefinePrivateMethod(*kind));
                        this.emit(Op::Drop);
                    }
                    Init::Block(f) => {
                        // [this f] -> call
                        let i = this.function(f, None)?;
                        this.emit(Op::Closure(i));
                        this.emit(Op::SetHome);
                        this.emit(Op::Call(0));
                        this.emit(Op::Drop);
                    }
                    Init::Field(key, computed, value) => {
                        if let PropKey::Private(n) = key {
                            this.private_name(n)?;
                        } else if let Some(b) = computed {
                            let level = this.funcs.len() - 2;
                            let v = this.import(level, *b);
                            this.get_ref(v, false);
                        } else {
                            this.static_key(key);
                        }
                        match value {
                            Some(e) => {
                                this.mark(e.pos);
                                this.stop_at(e.pos);
                                this.keyed_value(key, e)?;
                            }
                            None => this.emit(Op::Undef),
                        }
                        let private = matches!(key, PropKey::Private(_));
                        this.emit(if private { Op::DefinePrivate } else { Op::DefineIndex });
                        this.emit(Op::Drop);
                    }
                }
            }
            this.emit(Op::ReturnUndef);
            this.finish_synthetic(JsStr::from("<instance_members_initializer>"), c.span)
        };
        // The class name is visible to initializers but those run later, or after it is bound.
        let has_statics = !statics.is_empty();
        if !instance.is_empty() {
            let i = compile_init(self, &instance)?;
            self.emit(Op::Closure(i));
            self.emit(Op::SetHome);
            self.emit(Op::SetFields);
        }
        self.emit(Op::Drop);
        if let Some(b) = inner {
            self.emit(Op::Dup);
            self.emit(Op::InitBind(b));
            self.f().bindings[b as usize].init = true;
        }
        if has_statics {
            // [ctor] -> [ctor ctor f] -> call -> [ctor]
            let i = compile_init(self, &statics)?;
            self.emit(Op::Dup);
            self.emit(Op::Closure(i));
            self.emit(Op::SetHome);
            self.emit(Op::Call(0));
            self.emit(Op::Drop);
        }
        self.pop_scope();
        Ok(())
    }

    fn default_ctor(&mut self, c: &Class, name: JsStr) -> Res<u32> {
        let derived = c.superclass.is_some();
        self.synthetic(false);
        self.f().is_derived = derived;
        if derived {
            self.emit(Op::PushFunc);
            self.emit(Op::SuperCtor);
            self.emit(Op::PushNewTarget);
            self.emit(Op::Rest(0));
            self.emit(Op::SuperCallSpread);
            self.bind_this();
            self.emit(Op::Return);
        } else {
            self.emit(Op::ReturnUndef);
        }
        let i = self.finish_synthetic(name, c.span)?;
        let code = &mut self.f().children[i as usize];
        code.is_class = true;
        code.is_ctor = true;
        Ok(i)
    }
}

/// Where errors about storing to `p` are reported.
fn place(p: &Pattern) -> u32 {
    match &p.kind {
        PatternKind::Expr(e) => e.pos,
        _ => p.pos,
    }
}
