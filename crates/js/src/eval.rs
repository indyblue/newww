//! Turning source text into running code: scripts, `eval` and `new Function`.

use crate::bytecode::*;
use crate::compiler::{EvalContext, compile_program};
use crate::context::*;
use crate::heap::{CellRef, VarCell};
use crate::object::*;
use crate::string::JsStr;
use crate::value::{JsResult, Value};
use nw_syntax::ast::{ExprKind, Name, Program, ProgramKind, StmtKind};
use nw_syntax::{ParseError, ParseOptions};
use std::rc::Rc;

fn check_regex(pattern: &[u16], flags: &str) -> Result<(), String> {
    nw_regexp::validate(pattern, flags).map_err(|e| format!("Invalid regular expression: {}", e.message))
}

impl Context {
    fn parse_error(&mut self, e: ParseError, src: &[u8], name: &str) -> Value {
        let (line, col) = nw_syntax::line_col(src, e.pos);
        self.syntax_error_at(&e.message, &format!("{name}:{line}:{col}"))
    }
    /// Parser stack use that leaves enough of the thread's stack for everything else.
    fn parse_budget(&self) -> usize {
        self.stack_left() / 2
    }
    pub(crate) fn parse(&mut self, src: &[u8], name: &str, kind: ProgramKind) -> JsResult<Program> {
        let mut opts = ParseOptions::new(kind, &check_regex);
        opts.stack_budget = self.parse_budget();
        nw_syntax::parse_program(src, &opts).map_err(|e| self.parse_error(e, src, name))
    }

    /// Runs WTF-8 source as a script and returns its completion value.
    pub fn eval(&mut self, src: &[u8], name: &str) -> JsResult<Value> {
        self.eval_hiding(src, name, (0, 0))
    }
    /// For a file with so many bytes added before and after it.
    fn eval_hiding(&mut self, src: &[u8], name: &str, hidden: (u32, u32)) -> JsResult<Value> {
        let program = self.parse(src, name, ProgramKind::Script)?;
        let source = self.source(name, src.to_vec(), hidden);
        let code = compile_program(&program, &source, None).map_err(|e| self.syntax_error(&e))?;
        self.run_program(code, Box::new([]))
    }
    /// Checks syntax without running anything.
    pub fn parse_only(&mut self, src: &[u8], is_module: bool) -> JsResult<()> {
        let kind = if is_module { ProgramKind::Module } else { ProgramKind::Script };
        self.parse(src, "<parse>", kind).map(|_| ())
    }
    fn run_program(&mut self, code: FunctionCode, cells: Box<[CellRef]>) -> JsResult<Value> {
        self.source_compiled(&code.source);
        self.declare_globals(&code.globals)?;
        let code = Rc::new(code);
        let f = self.make_closure(&code, cells, None);
        let this = Value::Object(self.global());
        self.call(&f.into(), &this, &[])
    }

    /// The function bodies of CommonJS-like wrappers: compiles `body` as a sloppy function with
    /// the given parameter names. Positions in errors match the file.
    pub fn compile_function(&mut self, params: &[&str], body: &[u8], name: &str) -> JsResult<Object> {
        // On one line with the start of the body, so that line numbers are right.
        let mut src = b"(function (".to_vec();
        src.extend_from_slice(params.join(", ").as_bytes());
        src.extend_from_slice(b") {");
        let before = src.len() as u32;
        src.extend_from_slice(body);
        src.extend_from_slice(b"\n})");
        match self.eval_hiding(&src, name, (before, 3))? {
            Value::Object(o) => Ok(o),
            _ => Err(self.syntax_error("not a function body")),
        }
    }

    /// The global `eval` function called indirectly.
    pub(crate) fn indirect_eval(&mut self, v: &Value) -> JsResult<Value> {
        let Value::String(s) = v else { return Ok(v.clone()) };
        let scope = EvalScope {
            names: Rc::new(Vec::new()),
            strict: false,
            in_function: false,
            in_params: false,
            allow_super_prop: false,
            allow_super_call: false,
            forbid_arguments: false,
            global_vars: true,
        };
        let name = self.caller_name();
        self.eval_in(s, &scope, Box::new([]), &name)
    }
    fn caller_name(&self) -> String {
        self.activations.last().map_or_else(|| "<eval>".to_string(), |a| a.code().source.name.clone())
    }
    pub(crate) fn is_eval(&self, f: &Value) -> bool {
        matches!(f, Value::Object(f) if self.realm.try_intr(I::Eval).is_some_and(|e| e == *f))
    }
    pub(crate) fn direct_eval(&mut self, v: &Value, code: &FunctionCode, scope: u32, cells: &[CellRef], ups: &[CellRef]) -> JsResult<Value> {
        let Value::String(s) = v else { return Ok(v.clone()) };
        self.check_stack()?;
        let scope = &code.eval_scopes[scope as usize];
        let captured = scope
            .names
            .iter()
            .map(|n| match (n.kind, n.cell) {
                (EvalNameKind::FunctionScope, _) => VarCell::new(Value::Undefined),
                (_, Capture::Local(i)) => cells[i as usize].clone(),
                (_, Capture::Up(i)) => ups[i as usize].clone(),
            })
            .collect();
        self.eval_in(s, scope, captured, &code.source.name)
    }
    pub(crate) fn eval_in(&mut self, s: &JsStr, scope: &EvalScope, cells: Box<[CellRef]>, name: &str) -> JsResult<Value> {
        let src = s.to_wtf8();
        let private: Vec<Name> = scope.names.iter().filter_map(|n| n.name.strip_prefix('#').map(Name::from)).collect();
        let mut opts = ParseOptions::new(ProgramKind::Eval, &check_regex);
        opts.strict = scope.strict;
        opts.allow_new_target = scope.in_function;
        opts.allow_super_prop = scope.allow_super_prop;
        opts.allow_super_call = scope.allow_super_call;
        opts.forbid_arguments = scope.forbid_arguments;
        opts.private_names = &private;
        opts.stack_budget = self.parse_budget();
        let program = nw_syntax::parse_program(&src, &opts).map_err(|e| self.parse_error(e, &src, "<eval>"))?;
        let source = self.eval_source(name, src);
        let code = compile_program(&program, &source, Some(EvalContext { scope })).map_err(|e| self.syntax_error(&e))?;
        self.run_program(code, cells)
    }

    /// `Function(...args)` and its async and generator variants.
    pub(crate) fn dynamic_function(&mut self, args: &[Value], new_target: Option<&Object>, is_async: bool, is_generator: bool) -> JsResult<Value> {
        let mut params = Vec::new();
        let (body, names) = match args.split_last() {
            Some((b, p)) => (Some(b), p),
            None => (None, args),
        };
        for (i, p) in names.iter().enumerate() {
            if i > 0 {
                params.push(b',');
            }
            params.extend_from_slice(&self.to_string(p)?.to_wtf8());
        }
        let body = match body {
            Some(b) => self.to_string(b)?.to_wtf8(),
            None => Vec::new(),
        };
        let mut opts = ParseOptions::new(ProgramKind::Script, &check_regex);
        opts.stack_budget = self.parse_budget();
        let (mut program, src) = nw_syntax::parse_dynamic_function(&params, &body, is_async, is_generator, &opts)
            .map_err(|e| self.syntax_error(&e.message))?;
        // Called "anonymous", but the body does not see that name.
        if let Some(s) = program.body.first_mut()
            && let StmtKind::Expr(e) = &mut s.kind
            && let ExprKind::Function(f) = &mut e.kind
            && let Some(f) = Rc::get_mut(f)
        {
            f.name = None;
        }
        let source = self.eval_source(&self.caller_name(), src);
        let code = compile_program(&program, &source, None).map_err(|e| self.syntax_error(&e))?;
        let f = self.run_program(code, Box::new([]))?;
        if let Value::Object(f) = &f {
            self.name_function(f, self.atom(K::anonymous).as_str().clone());
            let default = match (is_async, is_generator) {
                (false, false) => I::FunctionP,
                (false, true) => I::GeneratorFunctionP,
                (true, false) => I::AsyncFunctionP,
                (true, true) => I::AsyncGeneratorFunctionP,
            };
            let proto = self.proto_from_ctor(new_target, default)?;
            f.set_raw_proto(Some(proto));
        }
        Ok(f)
    }

    pub(crate) fn parse_json(&mut self, s: &JsStr) -> JsResult<Value> {
        crate::builtins::json_parse(self, s)
    }
}
