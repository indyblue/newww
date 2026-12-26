//! ES modules: loading, linking and evaluation, following the spec's algorithms for cycles and
//! top-level await.

use crate::atom::PropKey;
use crate::bytecode::FunctionCode;
use crate::context::*;
use crate::heap::{CellRef, VarCell};
use crate::interp::{Exit, Frame, Resume};
use crate::object::*;
use crate::shape::{ENUMERABLE, WRITABLE};
use crate::string::JsStr;
use crate::value::{JsResult, Value};
use nw_syntax::ast::{ImportEntry, ImportName, ModuleInfo, ModuleRequest, ProgramKind};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

/// What a loader returns for a module name.
pub enum ModuleSource {
    /// ES module source text.
    Js(Vec<u8>),
    /// Default export is the parsed JSON.
    Json(Vec<u8>),
    /// Default export is the text.
    Text(Vec<u8>),
    /// Fixed exports, for modules implemented natively or by CommonJS.
    Synthetic(Vec<(JsStr, Value)>),
    /// Not there yet. The import waits until the host calls [`Context::resume_modules`].
    Pending,
}

/// Finds and reads modules for `import`.
pub trait ModuleLoader {
    /// Turns a specifier into a unique module name (a path or URL).
    fn resolve(&self, ctx: &mut Context, specifier: &JsStr, referrer: &str) -> JsResult<String>;
    fn load(&self, ctx: &mut Context, name: &str, attributes: &[(JsStr, JsStr)]) -> JsResult<ModuleSource>;
    /// Modules, and exports of them that the module `name` can use without importing them.
    fn ambient_imports(&self, _name: &str, _src: &[u8]) -> Vec<(String, &'static [&'static str])> {
        Vec::new()
    }
    /// Fills in `import.meta`.
    fn meta(&self, ctx: &mut Context, name: &str, meta: &Object) -> JsResult<()> {
        ctx.def(meta, "url", name, crate::ALL);
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Debug)]
enum Status {
    Unlinked,
    Linking,
    Linked,
    Evaluating,
    EvaluatingAsync,
    Evaluated,
}

pub struct Module {
    pub name: String,
    code: Option<Rc<FunctionCode>>,
    info: ModuleInfo,
    has_tla: bool,
    /// Own top-level variables, or the exports of a synthetic module.
    cells: Vec<CellRef>,
    synthetic: Vec<(JsStr, CellRef)>,
    requests: RefCell<Vec<Rc<Module>>>,
    /// Everything it imports is loaded, directly or not.
    loaded: Cell<bool>,
    status: Cell<Status>,
    dfs: Cell<(u32, u32)>,
    func: RefCell<Option<Object>>,
    frame: RefCell<Option<Box<Frame>>>,
    namespace: RefCell<Option<Object>>,
    meta: RefCell<Option<Object>>,
    error: RefCell<Option<Value>>,
    cycle_root: RefCell<Option<Rc<Module>>>,
    /// Order in which async evaluation started; 0 when not async.
    async_order: Cell<u64>,
    pending: Cell<u32>,
    async_parents: RefCell<Vec<Rc<Module>>>,
    promise: RefCell<Option<Object>>,
}

/// An `import()` whose modules are not all there yet.
pub(crate) struct Waiting {
    spec: JsStr,
    referrer: String,
    attrs: Vec<(JsStr, JsStr)>,
    promise: Object,
}

enum Export {
    Cell(CellRef),
    Namespace(Rc<Module>),
    Missing,
    Ambiguous,
}

impl Module {
    fn synthetic(name: &str, exports: Vec<(JsStr, Value)>) -> Rc<Module> {
        let synthetic = exports.into_iter().map(|(n, v)| (n, VarCell::new(v))).collect();
        Rc::new(Module::base(name, None, ModuleInfo::default(), false, Vec::new(), synthetic))
    }
    fn base(name: &str, code: Option<Rc<FunctionCode>>, info: ModuleInfo, has_tla: bool, cells: Vec<CellRef>, synthetic: Vec<(JsStr, CellRef)>) -> Module {
        Module {
            name: name.into(),
            code,
            info,
            has_tla,
            cells,
            synthetic,
            requests: RefCell::default(),
            loaded: Cell::new(false),
            status: Cell::new(Status::Unlinked),
            dfs: Cell::new((0, 0)),
            func: RefCell::default(),
            frame: RefCell::default(),
            namespace: RefCell::default(),
            meta: RefCell::default(),
            error: RefCell::default(),
            cycle_root: RefCell::default(),
            async_order: Cell::new(0),
            pending: Cell::new(0),
            async_parents: RefCell::default(),
            promise: RefCell::default(),
        }
    }
    fn own_cell(&self, local: &str) -> Option<CellRef> {
        let code = self.code.as_ref()?;
        let i = code.module_cells.iter().find(|c| *c.0 == *local)?.1;
        self.cells.get(i as usize).cloned()
    }
    /// Breaks reference cycles between modules when a realm goes away.
    pub(crate) fn dispose(&self) {
        drop((
            self.requests.take(),
            self.func.take(),
            self.frame.take(),
            self.namespace.take(),
            self.meta.take(),
            self.error.take(),
            self.cycle_root.take(),
            self.async_parents.take(),
            self.promise.take(),
        ));
        self.cells.iter().for_each(|c| c.set(Value::Undefined));
        self.synthetic.iter().for_each(|c| c.1.set(Value::Undefined));
    }

    fn resolve_export(self: &Rc<Module>, name: &JsStr, seen: &mut Vec<(*const Module, JsStr)>) -> Export {
        let key = (Rc::as_ptr(self), name.clone());
        if seen.contains(&key) {
            return Export::Missing;
        }
        seen.push(key);
        if let Some((_, c)) = self.synthetic.iter().find(|(n, _)| n == name) {
            return Export::Cell(c.clone());
        }
        let eq = |w: &nw_syntax::ast::WStr| JsStr::from_utf16(w) == *name;
        if let Some(e) = self.info.local_exports.iter().find(|e| eq(&e.export)) {
            return self.own_cell(&e.local).map_or(Export::Missing, Export::Cell);
        }
        let requests = self.requests.borrow();
        if let Some(e) = self.info.indirect_exports.iter().find(|e| eq(&e.export)) {
            let Some(m) = requests.get(e.request as usize) else { return Export::Missing };
            return match &e.import {
                ImportName::Namespace => Export::Namespace(m.clone()),
                ImportName::Named(n) => m.resolve_export(&JsStr::from_utf16(n), seen),
            };
        }
        if name.eq_str("default") {
            return Export::Missing;
        }
        let mut found = Export::Missing;
        for s in &self.info.star_exports {
            let Some(m) = requests.get(*s as usize) else { continue };
            let r = m.resolve_export(name, seen);
            found = match (found, r) {
                (_, Export::Ambiguous) => return Export::Ambiguous,
                (f, Export::Missing) => f,
                (Export::Missing, r) => r,
                (Export::Cell(a), Export::Cell(b)) if Rc::ptr_eq(&a, &b) => Export::Cell(a),
                (Export::Namespace(a), Export::Namespace(b)) if Rc::ptr_eq(&a, &b) => Export::Namespace(a),
                _ => return Export::Ambiguous,
            };
        }
        found
    }
    fn exported_names(self: &Rc<Module>, seen: &mut Vec<*const Module>) -> Vec<JsStr> {
        if seen.contains(&Rc::as_ptr(self)) {
            return Vec::new();
        }
        seen.push(Rc::as_ptr(self));
        let mut out: Vec<JsStr> = self.synthetic.iter().map(|s| s.0.clone()).collect();
        out.extend(self.info.local_exports.iter().map(|e| JsStr::from_utf16(&e.export)));
        out.extend(self.info.indirect_exports.iter().map(|e| JsStr::from_utf16(&e.export)));
        for s in &self.info.star_exports {
            if let Some(m) = self.requests.borrow().get(*s as usize) {
                for n in m.exported_names(seen) {
                    if !n.eq_str("default") && !out.contains(&n) {
                        out.push(n);
                    }
                }
            }
        }
        out
    }
}

impl Context {
    // ------------------------------------------------------------ embedding API

    /// Evaluates a module given as source. Returns the promise of its evaluation.
    pub fn eval_module(&mut self, src: &[u8], name: &str) -> JsResult<Object> {
        let m = self.add_module(src, name)?;
        self.link_module(&m)?;
        Ok(self.evaluate_module(&m))
    }
    /// Resolve and link the graph without running any module bodies.
    pub fn link_module(&mut self, m: &Rc<Module>) -> JsResult<()> {
        if !self.load_requests(m)? {
            return Err(self.type_error("An imported module is still loading"));
        }
        self.link(m)
    }
    /// Synchronous hosts cannot wait for a fetch or top-level await. Check the
    /// graph before executing it, without servicing unrelated promise jobs.
    pub fn import_module_sync(&mut self, specifier: &str, referrer: &str) -> JsResult<Option<Object>> {
        let Some(m) = self.load_module(&JsStr::from(specifier), referrer, &[])? else { return Ok(None) };
        if !self.load_requests(&m)? {
            return Ok(None);
        }
        self.link(&m)?;
        let mut work = vec![m.clone()];
        let mut seen = std::collections::HashSet::new();
        while let Some(dep) = work.pop() {
            if dep.has_tla {
                return Ok(None);
            }
            if seen.insert(Rc::as_ptr(&dep)) {
                work.extend(dep.requests.borrow().iter().cloned());
            }
        }
        let p = self.evaluate_module(&m);
        if let Some((crate::promise::PromiseState::Rejected, e)) = self.promise_state(&p) {
            self.promise_then(&p, None, None);
            return Err(e);
        }
        Ok(Some(self.namespace_of(&m)))
    }
    /// Makes a module known by `name` without running it.
    pub fn add_module(&mut self, src: &[u8], name: &str) -> JsResult<Rc<Module>> {
        let m = self.compile_module(src, name)?;
        self.realm.modules.borrow_mut().insert(JsStr::from(name), m.clone());
        Ok(m)
    }
    /// Loads a module and all it imports. False while the host is still fetching some of it.
    pub fn module_ready(&mut self, specifier: &str, referrer: &str) -> JsResult<bool> {
        match self.load_module(&JsStr::from(specifier), referrer, &[])? {
            Some(m) => self.load_requests(&m),
            None => Ok(false),
        }
    }
    /// Continues imports that waited for the host.
    pub fn resume_modules(&mut self) {
        let all = self.realm.waiting.take();
        for w in all {
            let p = w.promise.clone();
            if let Err(e) = self.continue_import(w) {
                self.reject_promise(&p, e);
            }
        }
    }
    /// Imports a module through the loader. Returns the promise of its namespace.
    pub fn import_module(&mut self, specifier: &str, referrer: &str) -> JsResult<Object> {
        self.import_dynamic(&JsStr::from(specifier), referrer, &[])
    }
    /// Namespace object of a module that is already loaded.
    pub fn module_namespace(&mut self, name: &str) -> Option<Object> {
        let m = self.realm.modules.borrow().get(&JsStr::from(name)).cloned()?;
        Some(self.namespace_of(&m))
    }
    /// Registers a module with fixed exports under `name`.
    pub fn register_module(&mut self, name: &str, exports: Vec<(JsStr, Value)>) {
        let m = Module::synthetic(name, exports);
        self.realm.modules.borrow_mut().insert(JsStr::from(name), m);
    }

    // ------------------------------------------------------------ loading

    fn compile_module(&mut self, src: &[u8], name: &str) -> JsResult<Rc<Module>> {
        let source = self.source(name, src.to_vec(), (0, 0));
        let mut program = self.parse(src, name, ProgramKind::Module)?;
        if let (Some(info), Some(loader)) = (&mut program.module, &self.loader) {
            for (from, names) in loader.ambient_imports(name, src) {
                info.requests.push(ModuleRequest { specifier: from.encode_utf16().collect(), attributes: vec![], pos: 0 });
                let request = info.requests.len() as u32 - 1;
                // Declarations and imports of the module itself come first when names are looked up.
                info.imports.extend(names.iter().map(|&n| ImportEntry {
                    request,
                    import: ImportName::Named(n.encode_utf16().collect()),
                    local: n.into(),
                    pos: 0,
                }));
            }
        }
        let code = crate::compiler::compile_program(&program, &source, None).map_err(|e| self.syntax_error(&e))?;
        self.source_compiled(&source);
        let cells = (0..code.ncells).map(|_| VarCell::new(Value::Undefined)).collect();
        let info = program.module.take().unwrap_or_default();
        let m = Module::base(name, Some(Rc::new(code)), info, program.has_top_level_await, cells, Vec::new());
        Ok(Rc::new(m))
    }
    /// False if something is pending.
    fn load_requests(&mut self, m: &Rc<Module>) -> JsResult<bool> {
        let mut work = vec![m.clone()];
        let mut seen = HashMap::new();
        let mut complete = true;
        while let Some(m) = work.pop() {
            if m.loaded.get() || seen.insert(Rc::as_ptr(&m), m.clone()).is_some() {
                continue;
            }
            if m.requests.borrow().len() == m.info.requests.len() {
                work.extend(m.requests.borrow().iter().cloned());
                continue;
            }
            let mut loaded = Vec::new();
            for r in &m.info.requests {
                if let Some((k, _)) = r.attributes.iter().find(|(k, _)| !JsStr::from_utf16(k).eq_str("type")) {
                    let k = JsStr::from_utf16(k);
                    return Err(self.syntax_error(&format!("Import attribute '{k}' is not supported")));
                }
                let attrs: Vec<_> =
                    r.attributes.iter().map(|(k, v)| (JsStr::from_utf16(k), JsStr::from_utf16(v))).collect();
                if let Some(dep) = self.load_module(&JsStr::from_utf16(&r.specifier), &m.name, &attrs)? {
                    work.push(dep.clone());
                    loaded.push(dep);
                }
            }
            if loaded.len() == m.info.requests.len() {
                *m.requests.borrow_mut() = loaded;
            } else {
                complete = false;
            }
        }
        if complete {
            seen.values().for_each(|m| m.loaded.set(true));
        }
        Ok(complete)
    }
    fn load_module(&mut self, spec: &JsStr, referrer: &str, attrs: &[(JsStr, JsStr)]) -> JsResult<Option<Rc<Module>>> {
        for (k, _) in attrs {
            if !k.eq_str("type") {
                return Err(self.type_error(&format!("Import attribute '{k}' is not supported")));
            }
        }
        // What a name stands for is up to the loader.
        let Some(loader) = self.loader.clone() else {
            if let Some(m) = self.realm.modules.borrow().get(spec) {
                return Ok(Some(m.clone()));
            }
            return Err(self.type_error(&format!("Cannot import '{spec}': no module loader")));
        };
        let name = loader.resolve(self, spec, referrer)?;
        let mut key = JsStr::from(name.as_str());
        if let Some((_, t)) = attrs.first() {
            // The same file imported as JSON and as code gives two modules.
            key = key.concat(&JsStr::from("#type=")).concat(t);
        }
        if let Some(m) = self.realm.modules.borrow().get(&key) {
            return Ok(Some(m.clone()));
        }
        let m = match loader.load(self, &name, attrs)? {
            ModuleSource::Js(src) => self.compile_module(&src, &name)?,
            ModuleSource::Json(src) => {
                let v = self.parse_json(&JsStr::from_wtf8(&src))?;
                Module::synthetic(&name, vec![(JsStr::from("default"), v)])
            }
            ModuleSource::Text(src) => {
                Module::synthetic(&name, vec![(JsStr::from("default"), JsStr::from_wtf8(&src).into())])
            }
            ModuleSource::Synthetic(e) => Module::synthetic(&name, e),
            ModuleSource::Pending => return Ok(None),
        };
        self.realm.modules.borrow_mut().insert(key, m.clone());
        Ok(Some(m))
    }

    // ------------------------------------------------------------ linking

    fn link(&mut self, m: &Rc<Module>) -> JsResult<()> {
        let mut stack = Vec::new();
        let mut index = 0;
        let r = self.link_inner(m, &mut stack, &mut index);
        if r.is_err() {
            for m in stack {
                m.status.set(Status::Unlinked);
            }
        }
        r
    }
    fn link_inner(&mut self, m: &Rc<Module>, stack: &mut Vec<Rc<Module>>, index: &mut u32) -> JsResult<()> {
        if m.status.get() != Status::Unlinked {
            return Ok(());
        }
        self.check_stack()?;
        m.status.set(Status::Linking);
        m.dfs.set((*index, *index));
        *index += 1;
        stack.push(m.clone());
        let deps = m.requests.borrow().clone();
        for d in &deps {
            self.link_inner(d, stack, index)?;
            if d.status.get() == Status::Linking {
                m.dfs.set((m.dfs.get().0, m.dfs.get().1.min(d.dfs.get().1)));
            }
        }
        self.init_environment(m)?;
        if m.dfs.get().0 == m.dfs.get().1 {
            while let Some(x) = stack.pop() {
                x.status.set(Status::Linked);
                if Rc::ptr_eq(&x, m) {
                    break;
                }
            }
        }
        Ok(())
    }
    fn export_error(&mut self, m: &Module, name: &JsStr, e: &Export) -> Value {
        let why = if matches!(e, Export::Ambiguous) { "contains conflicting star exports for" } else { "does not provide an export named" };
        self.syntax_error(&format!("The requested module '{}' {why} '{name}'", m.name))
    }
    fn init_environment(&mut self, m: &Rc<Module>) -> JsResult<()> {
        let Some(code) = &m.code else { return Ok(()) };
        for e in &m.info.indirect_exports {
            let n = JsStr::from_utf16(&e.export);
            let r = m.resolve_export(&n, &mut Vec::new());
            if matches!(r, Export::Missing | Export::Ambiguous) {
                let from = m.requests.borrow()[e.request as usize].clone();
                let n = if let ImportName::Named(n) = &e.import { JsStr::from_utf16(n) } else { n };
                return Err(self.export_error(&from, &n, &r));
            }
        }
        let mut imports = Vec::new();
        for i in &m.info.imports {
            let from = m.requests.borrow()[i.request as usize].clone();
            imports.push(match &i.import {
                ImportName::Namespace => VarCell::new(self.namespace_of(&from).into()),
                ImportName::Named(n) => {
                    let n = JsStr::from_utf16(n);
                    match from.resolve_export(&n, &mut Vec::new()) {
                        Export::Cell(c) => c,
                        Export::Namespace(ns) => VarCell::new(self.namespace_of(&ns).into()),
                        e => return Err(self.export_error(&from, &n, &e)),
                    }
                }
            });
        }
        let func = self.make_closure(code, imports.into());
        let mut frame = self.new_frame(code, Value::Undefined, Vec::new());
        frame.state.cells = m.cells.clone();
        // Runs up to `ModuleBody`: creates functions and dead zones.
        self.resume_frame(&func, &mut frame, Resume::Next, Value::Undefined, true)?;
        *m.func.borrow_mut() = Some(func);
        *m.frame.borrow_mut() = Some(frame);
        Ok(())
    }

    fn namespace_of(&mut self, m: &Rc<Module>) -> Object {
        if let Some(n) = &*m.namespace.borrow() {
            return n.clone();
        }
        let ns = Object::new(Kind::Namespace(m.clone()), None);
        *m.namespace.borrow_mut() = Some(ns.clone());
        let mut names = m.exported_names(&mut Vec::new());
        names.sort();
        for n in names {
            let cell = match m.resolve_export(&n, &mut Vec::new()) {
                Export::Cell(c) => c,
                Export::Namespace(x) => VarCell::new(self.namespace_of(&x).into()),
                _ => continue,
            };
            // Even index-like names go through atoms-or-index keys as usual.
            ns.raw_put(&PropKey::from_js(&n), Slot::Cell(cell), WRITABLE | ENUMERABLE);
        }
        self.def(&ns, Sym::ToStringTag, "Module", 0);
        ns.set_flag(NOT_EXTENSIBLE);
        ns
    }

    // ------------------------------------------------------------ evaluation

    fn evaluate_module(&mut self, m: &Rc<Module>) -> Object {
        let root = match m.status.get() {
            Status::EvaluatingAsync | Status::Evaluated => {
                m.cycle_root.borrow().clone().unwrap_or_else(|| m.clone())
            }
            _ => m.clone(),
        };
        if let Some(p) = &*root.promise.borrow() {
            return p.clone();
        }
        let p = self.new_promise();
        *root.promise.borrow_mut() = Some(p.clone());
        let mut stack = Vec::new();
        let mut index = 0;
        match self.evaluate_inner(&root, &mut stack, &mut index) {
            Err(e) => {
                for x in &stack {
                    x.status.set(Status::Evaluated);
                    *x.error.borrow_mut() = Some(e.clone());
                    x.cycle_root.borrow_mut().get_or_insert_with(|| x.clone());
                }
                self.reject_promise(&p, e);
            }
            Ok(()) => {
                if root.async_order.get() == 0 || root.status.get() == Status::Evaluated {
                    self.resolve_promise(&p, Value::Undefined);
                }
            }
        }
        p
    }
    fn evaluate_inner(&mut self, m: &Rc<Module>, stack: &mut Vec<Rc<Module>>, index: &mut u32) -> JsResult<()> {
        match m.status.get() {
            Status::EvaluatingAsync | Status::Evaluated => {
                return m.error.borrow().clone().map_or(Ok(()), Err);
            }
            Status::Evaluating => return Ok(()),
            _ => {}
        }
        self.check_stack()?;
        m.status.set(Status::Evaluating);
        m.dfs.set((*index, *index));
        *index += 1;
        stack.push(m.clone());
        let deps = m.requests.borrow().clone();
        for d in &deps {
            self.evaluate_inner(d, stack, index)?;
            let mut d = d.clone();
            if d.status.get() == Status::Evaluating {
                m.dfs.set((m.dfs.get().0, m.dfs.get().1.min(d.dfs.get().1)));
            } else {
                let root = d.cycle_root.borrow().clone();
                if let Some(r) = root {
                    d = r;
                }
                if let Some(e) = &*d.error.borrow() {
                    return Err(e.clone());
                }
            }
            if d.async_order.get() > 0 && d.status.get() != Status::Evaluated {
                m.pending.set(m.pending.get() + 1);
                d.async_parents.borrow_mut().push(m.clone());
            }
        }
        if m.pending.get() > 0 || m.has_tla {
            m.async_order.set(self.async_ids.replace(self.async_ids.get() + 1));
            if m.pending.get() == 0 {
                self.execute_async_module(m);
            }
        } else {
            self.execute_module(m)?;
        }
        if m.dfs.get().0 == m.dfs.get().1 {
            while let Some(x) = stack.pop() {
                x.status.set(if x.async_order.get() == 0 { Status::Evaluated } else { Status::EvaluatingAsync });
                *x.cycle_root.borrow_mut() = Some(m.clone());
                if Rc::ptr_eq(&x, m) {
                    break;
                }
            }
        }
        Ok(())
    }
    /// Runs a module without top-level await.
    fn execute_module(&mut self, m: &Rc<Module>) -> JsResult<()> {
        let (func, frame) = (m.func.borrow().clone(), m.frame.borrow_mut().take());
        if let (Some(func), Some(mut frame)) = (func, frame) {
            match self.resume_frame(&func, &mut frame, Resume::Next, Value::Undefined, true)? {
                Exit::Await(_) => return Err(self.type_error("unexpected await in module")),
                _ => return Ok(()),
            }
        }
        Ok(())
    }
    fn execute_async_module(&mut self, m: &Rc<Module>) {
        let (func, frame) = (m.func.borrow().clone(), m.frame.borrow_mut().take());
        let (Some(func), Some(frame)) = (func, frame) else { return };
        let Value::Object(p) = self.start_async(&func, frame) else { return };
        let (a, b) = (m.clone(), m.clone());
        let ok = self.new_closure("", 0, move |ctx, _, _| {
            ctx.async_module_done(&a);
            Ok(Value::Undefined)
        });
        let err = self.new_closure("", 1, move |ctx, _, args| {
            ctx.async_module_failed(&b, args.first().cloned().unwrap_or_default());
            Ok(Value::Undefined)
        });
        self.promise_then(&p, Some(ok), Some(err));
    }
    fn gather_ready(m: &Rc<Module>, out: &mut Vec<Rc<Module>>) {
        for p in m.async_parents.borrow().iter() {
            let root_failed = p.cycle_root.borrow().as_ref().is_some_and(|r| r.error.borrow().is_some());
            if out.iter().any(|x| Rc::ptr_eq(x, p)) || root_failed {
                continue;
            }
            p.pending.set(p.pending.get().saturating_sub(1));
            if p.pending.get() == 0 {
                out.push(p.clone());
                if !p.has_tla {
                    Context::gather_ready(p, out);
                }
            }
        }
    }
    fn async_module_done(&mut self, m: &Rc<Module>) {
        if m.status.get() == Status::Evaluated {
            return;
        }
        m.status.set(Status::Evaluated);
        if let Some(p) = m.promise.borrow().clone() {
            self.resolve_promise(&p, Value::Undefined);
        }
        let mut ready = Vec::new();
        Context::gather_ready(m, &mut ready);
        ready.sort_by_key(|m| m.async_order.get());
        for r in ready {
            if r.status.get() == Status::Evaluated {
                continue;
            }
            if r.has_tla {
                self.execute_async_module(&r);
                continue;
            }
            match self.execute_module(&r) {
                Err(e) => self.async_module_failed(&r, e),
                Ok(()) => {
                    r.status.set(Status::Evaluated);
                    if let Some(p) = r.promise.borrow().clone() {
                        self.resolve_promise(&p, Value::Undefined);
                    }
                }
            }
        }
    }
    fn async_module_failed(&mut self, m: &Rc<Module>, e: Value) {
        if m.status.get() == Status::Evaluated {
            return;
        }
        *m.error.borrow_mut() = Some(e.clone());
        m.status.set(Status::Evaluated);
        if let Some(p) = m.promise.borrow().clone() {
            self.reject_promise(&p, e.clone());
        }
        let parents = m.async_parents.borrow().clone();
        for p in parents {
            self.async_module_failed(&p, e.clone());
        }
    }

    // ------------------------------------------------------------ dynamic import

    pub(crate) fn import_dynamic(&mut self, spec: &JsStr, referrer: &str, attrs: &[(JsStr, JsStr)]) -> JsResult<Object> {
        let p = self.new_promise();
        self.continue_import(Waiting { spec: spec.clone(), referrer: referrer.into(), attrs: attrs.to_vec(), promise: p.clone() })?;
        Ok(p)
    }
    fn continue_import(&mut self, w: Waiting) -> JsResult<()> {
        let m = match self.load_module(&w.spec, &w.referrer, &w.attrs)? {
            Some(m) if self.load_requests(&m)? => m,
            _ => {
                self.realm.waiting.borrow_mut().push(w);
                return Ok(());
            }
        };
        let out = w.promise;
        // Evaluation waits for a job, so it never runs in the middle of another module.
        let loaded = self.new_promise();
        self.resolve_promise(&loaded, Value::Undefined);
        let run = self.new_closure("", 0, move |ctx, _, _| {
            if let Err(e) = ctx.link(&m) {
                ctx.reject_promise(&out, e);
            } else {
                ctx.finish_import(&m, &out);
            }
            Ok(Value::Undefined)
        });
        self.promise_then(&loaded, Some(run), None);
        Ok(())
    }
    fn finish_import(&mut self, m: &Rc<Module>, p: &Object) {
        let done = self.evaluate_module(m);
        let (m, a, b) = (m.clone(), p.clone(), p.clone());
        let ok = self.new_closure("", 0, move |ctx, _, _| {
            let ns = ctx.namespace_of(&m);
            ctx.resolve_promise(&a, ns.into());
            Ok(Value::Undefined)
        });
        let err = self.new_closure("", 1, move |ctx, _, args| {
            ctx.reject_promise(&b, args.first().cloned().unwrap_or_default());
            Ok(Value::Undefined)
        });
        self.promise_then(&done, Some(ok), Some(err));
    }
    /// `import(specifier, options)`: every failure becomes a rejection.
    pub(crate) fn import_call(&mut self, spec: &Value, options: &Value, referrer: &str) -> Value {
        let r = (|ctx: &mut Context| {
            let spec = ctx.to_string(spec)?;
            let mut attrs = Vec::new();
            if !options.is_undefined() {
                let Value::Object(o) = options else {
                    return Err(ctx.type_error("The second argument of import() must be an object"));
                };
                match ctx.get(o, K::with)? {
                    Value::Undefined => {}
                    Value::Object(w) => {
                        for k in ctx.enumerable_keys(&w)? {
                            let Value::String(v) = ctx.get(&w, &k)? else {
                                return Err(ctx.type_error("Import attribute value must be a string"));
                            };
                            attrs.push((k.to_js_str(), v));
                        }
                    }
                    _ => return Err(ctx.type_error("The 'with' option must be an object")),
                }
            }
            ctx.import_dynamic(&spec, referrer, &attrs)
        })(self);
        match r {
            Ok(p) => p.into(),
            Err(e) => {
                let p = self.new_promise();
                self.reject_promise(&p, e);
                p.into()
            }
        }
    }
    pub(crate) fn import_meta(&mut self, name: &str) -> JsResult<Value> {
        let m = self.realm.modules.borrow().values().find(|m| m.name == name && m.code.is_some()).cloned();
        let Some(m) = m else { return Ok(Value::Undefined) };
        if let Some(o) = &*m.meta.borrow() {
            return Ok(o.into());
        }
        let o = self.new_object_with_proto(None);
        match self.loader.clone() {
            Some(l) => l.meta(self, name, &o)?,
            None => self.def(&o, "url", name, crate::ALL),
        }
        *m.meta.borrow_mut() = Some(o.clone());
        Ok(o.into())
    }
}

