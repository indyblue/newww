//! JavaScript lexer, parser and early errors.
//!
//! Conventions of the tree beyond what `ast` says:
//! - `if (x) function f() {}` has its function wrapped in a `Block`, which holds the scope.
//! - A function declaration may sit inside `Labeled`; it is hoisted like an unlabelled one.
//! - `export default` of anything but a named declaration adds `*default*` to the module scope.
//! - Import and export declarations leave an `Empty` statement or the exported declaration.
//!   Imported names are only in `ModuleInfo::imports`, not in `Program::scope`.
//! - A default value `(a) = function() {}` in an assignment pattern, which must not be named
//!   after its target, is wrapped in a one-item `Sequence`.
//! - Operator, member and else-if chains can be up to 50,000 links deep on one side.

pub mod ast;
mod expr;
mod lexer;
mod module;
mod parser;
mod scope;
mod stmt;

use ast::{Name, Program, ProgramKind};

#[derive(Debug, Clone)]
pub struct ParseError {
    pub message: String,
    /// Byte offset into the source.
    pub pos: u32,
    /// Always false: every early error is a SyntaxError since ES2020.
    pub is_reference_error: bool,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SyntaxError: {}", self.message)
    }
}

impl std::error::Error for ParseError {}

/// Validates a regex literal: pattern and flags. The error is the full message.
pub type CheckRegex<'a> = &'a dyn Fn(&[u16], &str) -> Result<(), String>;

pub struct ParseOptions<'a> {
    pub kind: ProgramKind,
    /// Inherited strictness (direct eval in strict code).
    pub strict: bool,
    pub allow_new_target: bool,
    pub allow_super_prop: bool,
    pub allow_super_call: bool,
    /// Eval in a class field initializer.
    pub forbid_arguments: bool,
    /// Private names visible to a direct eval, without `#`.
    pub private_names: &'a [Name],
    pub check_regex: CheckRegex<'a>,
    /// Nesting that would use more stack than this many bytes is a "too much recursion"
    /// error. Lower it when parsing on a small stack or deep inside other calls.
    pub stack_budget: usize,
}

impl<'a> ParseOptions<'a> {
    pub fn new(kind: ProgramKind, check_regex: CheckRegex<'a>) -> Self {
        ParseOptions {
            kind,
            strict: false,
            allow_new_target: false,
            allow_super_prop: false,
            allow_super_call: false,
            forbid_arguments: false,
            private_names: &[],
            check_regex,
            stack_budget: 5 << 20,
        }
    }
}

pub fn parse_program(src: &[u8], opts: &ParseOptions) -> Result<Program, ParseError> {
    parser::Parser::new(src, opts)
        .and_then(|p| p.program())
        .map_err(|e| *e)
}

/// `new Function(...)` and its generator and async variants. The parameters and the body must
/// each be valid alone, so neither can close the other's bracket. Returns a script whose
/// single statement is a function expression named "anonymous", and the source text its
/// positions refer to.
pub fn parse_dynamic_function(
    params: &[u8],
    body: &[u8],
    is_async: bool,
    is_generator: bool,
    opts: &ParseOptions,
) -> Result<(Program, Vec<u8>), ParseError> {
    // Text such as `/*` or `) {` could join the parameters to the body, so check each alone.
    if !body.is_empty() && !params.is_empty() && params.iter().any(|b| b"/`(){}".contains(b)) {
        parse_dynamic_function(params, b"", is_async, is_generator, opts)?;
        parse_dynamic_function(b"", body, is_async, is_generator, opts)?;
    }
    let mut src = Vec::with_capacity(params.len() + body.len() + 40);
    if is_async {
        src.extend_from_slice(b"async ");
    }
    src.extend_from_slice(if is_generator {
        b"function*"
    } else {
        b"function"
    });
    src.extend_from_slice(b" anonymous(");
    src.extend_from_slice(params);
    src.push(b'\n');
    let params_end = src.len() as u32;
    src.extend_from_slice(b") {\n");
    src.extend_from_slice(body);
    src.extend_from_slice(b"\n}");
    let program = parser::Parser::new(&src, opts)
        .and_then(|p| p.dynamic_function(params_end, is_async, is_generator))
        .map_err(|e| *e)?;
    Ok((program, src))
}

/// Bytes that the first `units` UTF-16 units of a line take, at most up to its end.
pub fn column_offset(line: &[u8], units: u32) -> usize {
    let (mut i, mut left) = (0, units);
    while left > 0 && i < line.len() {
        let (c, n) = lexer::decode(line, i);
        if matches!(c, 10 | 13) {
            break;
        }
        i += n;
        left = left.saturating_sub(if c > 0xFFFF { 2 } else { 1 });
    }
    i
}

/// 1-based line and column of a byte offset. Columns count UTF-16 units.
pub fn line_col(src: &[u8], pos: u32) -> (u32, u32) {
    let end = (pos as usize).min(src.len());
    let (mut line, mut col, mut i) = (1, 1, 0);
    while i < end {
        let (c, n) = lexer::decode(src, i);
        i += n;
        let crlf = c == 13 && src.get(i) == Some(&b'\n');
        if matches!(c, 10 | 13 | 0x2028 | 0x2029) && !crlf {
            line += 1;
            col = 1;
        } else {
            col += if c > 0xFFFF { 2 } else { 1 };
        }
    }
    (line, col)
}
