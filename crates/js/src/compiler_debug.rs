// What the compiler adds for a debugger. Without one, nothing here has an effect.

/// Functions can use that many outer variables in a debugger that their code does not mention.
const MAX_VISIBLE: usize = 200;

/// Other statements have their stops inside, or do nothing.
fn stops_before(s: &StmtKind) -> bool {
    !matches!(
        s,
        StmtKind::Empty
        | StmtKind::Debugger
        | StmtKind::Block(_)
        | StmtKind::Labeled { .. }
        | StmtKind::Function { .. }
        | StmtKind::Var { .. }
        | StmtKind::If { .. }
        | StmtKind::Try { .. }
        | StmtKind::While { .. }
        | StmtKind::DoWhile { .. }
        | StmtKind::For { .. }
    )
}

impl Compiler<'_> {
    fn start_debugging(&mut self) {
        if !self.source.debug {
            return;
        }
        // The first cell stands for the call.
        let b = self.hidden();
        self.f().bindings[b as usize].captured = true;
        let this = Some(self.special_cell(Special::This).into());
        self.f().debug = Some(Box::new(DebugInfo { this, ..DebugInfo::default() }));
    }
    fn stop_at(&mut self, pos: u32) {
        if self.source.debug && self.source.visible().contains(&pos) {
            self.debug_stop(StatementKind::Plain, pos);
        }
    }
    fn debug_stop(&mut self, kind: StatementKind, pos: u32) {
        let Some(mut d) = self.f().debug.take() else { return };
        if matches!(kind, StatementKind::Plain | StatementKind::Debugger) {
            self.mark(pos);
            self.source.stops.borrow_mut().push(pos);
        }
        let scope = self.debug_scope(&mut d);
        self.emit(Op::Statement(d.statements.len() as u32));
        d.statements.push(Statement { kind, pos, scope });
        self.f().debug = Some(d);
    }
    fn await_op(&mut self) {
        self.debug_stop(StatementKind::Await, 0);
        self.emit(Op::Await);
        self.debug_stop(StatementKind::Entry, 0);
    }

    /// The names visible here within the function.
    fn debug_scope(&mut self, d: &mut DebugInfo) -> u32 {
        let whole = match self.source_kind() {
            _ if self.funcs.len() > 1 => ScopeKind::Local,
            ProgramKind::Module => ScopeKind::Module,
            _ => ScopeKind::Eval,
        };
        let f = self.f();
        let mut parent = NO_SCOPE;
        let mut whole_next = true;
        for s in &mut f.scopes {
            let is_whole = std::mem::replace(&mut whole_next, s.is_var_scope) || s.is_var_scope;
            if s.names.is_empty() && s.dynamic.is_none() {
                continue;
            }
            let count = s.names.len() + s.dynamic.is_some() as usize;
            if let Some(id) = s.debug
                && d.scopes[id as usize].parent == parent
                && d.scopes[id as usize].names.len() == count
            {
                parent = id;
                continue;
            }
            let mut binds: Vec<_> = s.names.iter().collect();
            binds.sort_unstable_by_key(|(_, b)| **b);
            let mut names: Vec<EvalName> = binds
                .into_iter()
                .map(|(n, b)| {
                    let kind = Self::name_kind(&f.bindings[*b as usize], f.strict);
                    EvalName { name: n.clone(), kind, cell: Capture::Local(*b) }
                })
                .collect();
            let kind = match s.dynamic {
                Some(DynScope { is_with: true, .. }) => ScopeKind::With,
                _ if is_whole => whole,
                _ if names.iter().any(|n| n.kind == EvalNameKind::CatchParam) => ScopeKind::Catch,
                _ => ScopeKind::Block,
            };
            if let Some(o) = s.dynamic {
                f.bindings[o.binding as usize].captured = true;
                names.push(EvalName { name: "".into(), kind: EvalNameKind::With, cell: Capture::Local(o.binding) });
            }
            d.scopes.push(DebugScope { kind, parent, names });
            parent = d.scopes.len() as u32 - 1;
            s.debug = Some(parent);
        }
        parent
    }
    fn source_kind(&self) -> ProgramKind {
        match (self.funcs[0].is_module, self.outer_scope) {
            (true, _) => ProgramKind::Module,
            (_, Some(_)) => ProgramKind::Eval,
            _ => ProgramKind::Script,
        }
    }

    fn name_capture(&mut self, v: VarRef, name: &str) {
        if self.source.debug
            && let VarRef::Up(u) = v
            && let Some(up) = self.f().ups.get_mut(u as usize)
        {
            up.name.get_or_insert_with(|| name.into());
        }
    }
    /// Captures outer variables that only a debugger may ask for.
    fn capture_visible(&mut self) {
        if self.f().debug.is_none() {
            return;
        }
        let mut known: std::collections::HashSet<Name> = self.f().ups.iter().filter_map(|u| u.name.clone()).collect();
        for level in (0..self.funcs.len() - 1).rev() {
            for s in (0..self.funcs[level].scopes.len()).rev() {
                let mut names: Vec<_> = self.funcs[level].scopes[s].names.iter().map(|(n, b)| (*b, n.clone())).collect();
                names.sort_unstable_by_key(|n| n.0);
                for (b, n) in names {
                    if known.len() >= MAX_VISIBLE {
                        return;
                    }
                    if known.insert(n.clone()) {
                        let v = self.import(level, b);
                        self.name_capture(v, &n);
                    }
                }
            }
        }
        for (i, n) in self.outer.iter().enumerate() {
            if is_variable(n.kind) && self.funcs.len() > 1 && known.len() < MAX_VISIBLE && known.insert(n.name.clone()) {
                let v = self.import_outer(i as u32, n.kind);
                self.name_capture(v, &n.name);
            }
        }
    }
    /// The names a complete function uses besides those in its scopes.
    fn debug_captures(&self, d: &mut DebugInfo, f: &Func) {
        let own = [
            f.arguments.map(|b| ("arguments".into(), b, EvalNameKind::Var { check: false, lexical: false })),
            f.fn_name.zip(f.self_name.clone()).map(|(b, n)| (n, b, EvalNameKind::Const { silent: !f.strict, check: false })),
        ];
        let own = own.into_iter().flatten().map(|(name, b, kind)| EvalName { name, kind, cell: Capture::Local(b) });
        d.captured = own.collect();
        if f.is_program {
            // These are its captured variables directly.
            let outer = self.outer.iter().enumerate().filter(|(_, n)| is_variable(n.kind));
            d.captured.extend(outer.map(|(i, n)| EvalName { cell: Capture::Up(i as u32), ..n.clone() }));
        } else {
            let ups = f.ups.iter().enumerate();
            d.captured.extend(ups.filter_map(|(i, u)| Some(EvalName { name: u.name.clone()?, kind: u.kind, cell: Capture::Up(i as u32) })));
        }
    }
}

fn is_variable(k: EvalNameKind) -> bool {
    matches!(k, EvalNameKind::Var { .. } | EvalNameKind::CatchParam | EvalNameKind::Const { .. })
}

impl From<VarRef> for Capture {
    fn from(v: VarRef) -> Capture {
        match v {
            VarRef::Bind(b) => Capture::Local(b),
            VarRef::Up(u) => Capture::Up(u),
        }
    }
}
