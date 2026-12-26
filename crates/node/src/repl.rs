//! Code typed at a console: whether it is complete, and `await` at the top level.

use crate::util::{functions, string_arg};
use nw_js::{Args, Context, JsResult, Object, Value};
use nw_syntax::ast::{Pattern, PatternKind, Program, ProgramKind, StmtKind};
use nw_syntax::{ParseError, ParseOptions, parse_program};
use std::fmt::Write;

fn parse(source: &str) -> Result<Program, ParseError> {
    parse_program(source.as_bytes(), &ParseOptions::new(ProgramKind::Script, &|_, _| Ok(())))
}

/// Whether more input could make this valid.
fn is_incomplete(e: &ParseError) -> bool {
    e.message == "Unexpected end of input" || e.message.starts_with("Unterminated template") || e.message.contains("nterminated comment")
}

fn names(p: &Pattern, out: &mut Vec<String>) {
    match &p.kind {
        PatternKind::Ident(n) => out.push(n.to_string()),
        PatternKind::Expr(_) => {}
        PatternKind::Array { elems, rest } => {
            elems.iter().flatten().for_each(|e| names(&e.target, out));
            rest.iter().for_each(|r| names(r, out));
        }
        PatternKind::Object { props, rest } => {
            props.iter().for_each(|p| names(&p.value.target, out));
            rest.iter().for_each(|r| names(r, out));
        }
    }
}

/// Code with top-level `await` as a call of an async function, whose promise is for the value of
/// the last statement. What the code declares becomes global. None if there is no need for it.
pub fn with_await(source: &str) -> Option<String> {
    const HEAD: &str = "(async () => {";
    if !source.contains("await") || parse(source).is_ok() {
        return None;
    }
    let wrapped = format!("{HEAD}{source}\n}})()");
    let program = parse(&wrapped).ok()?;
    let [stmt] = &program.body[..] else { return None };
    let StmtKind::Expr(call) = &stmt.kind else { return None };
    let nw_syntax::ast::ExprKind::Call { callee, .. } = &call.kind else { return None };
    let nw_syntax::ast::ExprKind::Function(f) = &callee.kind else { return None };
    let mut declared = Vec::new();
    let mut functions = String::new();
    // Text to put in, at places in order, with the number of bytes that it replaces.
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    for (i, s) in f.body.iter().enumerate() {
        let at = s.pos as usize;
        let last = i + 1 == f.body.len();
        match &s.kind {
            StmtKind::Expr(_) => edits.push((at, 0, if last { ";return " } else { ";" }.into())),
            StmtKind::Var { decls, .. } => {
                decls.iter().for_each(|d| names(&d.target, &mut declared));
                let first = decls.first()?.pos as usize;
                // An assignment. The number keeps `{` from starting a block.
                edits.push((at, first - at, ";0, ".into()));
            }
            StmtKind::Function { func, .. } => {
                let name = func.name.as_ref()?;
                let _ = write!(functions, "globalThis.{name} = {name};");
            }
            StmtKind::Class(c) => {
                let name = c.name.as_ref()?.to_string();
                edits.push((at, 0, format!(";{name} = ")));
                declared.push(name);
            }
            _ => edits.push((at, 0, ";".into())),
        }
    }
    let mut out = String::new();
    for name in &declared {
        let _ = write!(out, "if (typeof {name} === 'undefined') globalThis.{name} = undefined;");
    }
    out = format!("{out}{HEAD}{functions}");
    let mut from = HEAD.len();
    for (at, len, text) in edits {
        out += &wrapped[from..at];
        out += &text;
        from = at + len;
    }
    out += &wrapped[from..];
    Some(out)
}

pub(crate) fn native(ctx: &mut Context) -> JsResult<Object> {
    Ok(functions(ctx, &[
        // Whether more has to be typed. Throws if the code is wrong.
        ("isIncomplete", 1, |ctx, _, args| {
            let source = string_arg(ctx, args.at(0))?;
            let Err(e) = ctx.parse_only(source.as_bytes(), false) else { return Ok(false.into()) };
            if with_await(&source).is_some() {
                return Ok(false.into());
            }
            // What misses only its end does so with `await` too.
            let more = |s: &str| parse(s).is_err_and(|e| is_incomplete(&e));
            if more(&source) || source.contains("await") && more(&format!("async () => {{{source}\n}}")) {
                return Ok(true.into());
            }
            Err(e)
        }),
        ("withAwait", 1, |ctx, _, args| {
            let source = string_arg(ctx, args.at(0))?;
            Ok(with_await(&source).map_or(Value::Undefined, Into::into))
        }),
        // Names of `let`, `const` and classes at the top level.
        ("lexicals", 0, |ctx, _, _| {
            let names = ctx.global_lexicals().iter().map(|v| (*v.name).into()).collect();
            Ok(ctx.new_array(names).into())
        }),
    ]))
}

#[cfg(test)]
mod tests {
    use super::with_await;

    #[test]
    fn awaits() {
        assert_eq!(with_await("1 + 1"), None);
        assert_eq!(with_await("async () => await 1"), None);
        assert_eq!(with_await("await )"), None);
        assert_eq!(with_await("await x").unwrap(), "(async () => {;return await x\n})()");
        assert_eq!(
            with_await("const {a, b: [c = 1]} = await x, d = 2; function f() {} class G {} a").unwrap(),
            "if (typeof a === 'undefined') globalThis.a = undefined;if (typeof c === 'undefined') globalThis.c = undefined;\
             if (typeof d === 'undefined') globalThis.d = undefined;if (typeof G === 'undefined') globalThis.G = undefined;\
             (async () => {globalThis.f = f;;0, {a, b: [c = 1]} = await x, d = 2; function f() {} ;G = class G {} ;return a\n})()"
        );
    }
}
