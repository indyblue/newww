//! ECMAScript regular expressions over Latin-1 and UTF-16 strings.
//!
//! A port of QuickJS's `libregexp` and `libunicode` to safe Rust: a compiler to
//! bytecode and a backtracking matcher that never recurses and can be
//! interrupted. [`unicode`] exposes the Unicode data the JS engine needs too.
//!
//! Portions copyright (c) 2017-2018 Fabrice Bellard. MIT license, see
//! LICENSE-QUICKJS.
#![forbid(unsafe_code)]

mod charset;
mod compiler;
mod exec;
mod parser;
#[rustfmt::skip]
#[allow(dead_code)] // kept complete, as generated
mod tables;
pub mod unicode;

use std::fmt;
use std::rc::Rc;

/// An immutable compiled regular expression.
#[derive(Debug)]
pub struct Regex {
    program: compiler::Program,
    group_names: Vec<(Rc<str>, u32)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyntaxError {
    pub message: String,
}

impl fmt::Display for SyntaxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SyntaxError {}

#[derive(Clone, Copy, Debug)]
pub enum Input<'a> {
    Latin1(&'a [u8]),
    Utf16(&'a [u16]),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecError {
    /// The interrupt callback returned true.
    Interrupted,
    /// The backtrack stack exceeded its limit.
    OutOfMemory,
}

fn parse_flags(flags: &str) -> Option<parser::Flags> {
    let mut seen = [false; 8];
    for c in flags.chars() {
        let index = "dgimsuvy".find(c)?;
        if std::mem::replace(&mut seen[index], true) {
            return None;
        }
    }
    let [_d, _g, ignore_case, multiline, dot_all, u, sets, sticky] = seen;
    (!(u && sets)).then_some(parser::Flags {
        ignore_case,
        multiline,
        dot_all,
        unicode: u || sets,
        sets,
        sticky,
    })
}

fn parse(
    pattern: &[u16],
    flags: &str,
) -> Result<(parser::Flags, parser::Ast, parser::NodeId), SyntaxError> {
    let flags = parse_flags(flags).ok_or_else(|| SyntaxError {
        message: "invalid regular expression flags".into(),
    })?;
    let (ast, root) = parser::parse(pattern, &flags)?;
    Ok((flags, ast, root))
}

/// Checks a pattern and its flags without compiling, for early errors.
pub fn validate(pattern: &[u16], flags: &str) -> Result<(), SyntaxError> {
    parse(pattern, flags).map(|_| ())
}

impl Regex {
    pub fn compile(pattern: &[u16], flags: &str) -> Result<Regex, SyntaxError> {
        let (flags, mut ast, root) = parse(pattern, flags)?;
        let group_names = std::mem::take(&mut ast.group_names);
        Ok(Regex {
            program: compiler::compile(ast, root, &flags),
            group_names,
        })
    }

    /// Number of captures, including group 0 (the whole match).
    pub fn capture_count(&self) -> usize {
        self.program.capture_count as usize
    }

    /// Named groups with their numbers, in source order. A name can occur more
    /// than once.
    pub fn group_names(&self) -> &[(Rc<str>, u32)] {
        &self.group_names
    }

    /// Finds the first match at or after `start` (only at `start` with the `y`
    /// flag). Captures are (start, end) in code units.
    ///
    /// With `u` or `v`, a `start` inside a surrogate pair moves back to the
    /// start of the pair, as the specification requires.
    ///
    /// `interrupt` is called about every 10,000 steps; true aborts the match.
    #[allow(clippy::type_complexity)]
    pub fn exec(
        &self,
        input: Input<'_>,
        mut start: usize,
        interrupt: &mut dyn FnMut() -> bool,
    ) -> Result<Option<Vec<Option<(usize, usize)>>>, ExecError> {
        match input {
            Input::Latin1(s) => exec::exec(&self.program, exec::Latin1Text(s), start, interrupt),
            Input::Utf16(s) if self.program.unicode => {
                if start > 0
                    && start < s.len()
                    && unicode::is_low_surrogate(s[start].into())
                    && unicode::is_high_surrogate(s[start - 1].into())
                {
                    start -= 1;
                }
                exec::exec(&self.program, exec::Utf16CodePoints(s), start, interrupt)
            }
            Input::Utf16(s) => exec::exec(&self.program, exec::Utf16Units(s), start, interrupt),
        }
    }
}
