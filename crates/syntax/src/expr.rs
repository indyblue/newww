//! Expressions and classes.

use std::rc::Rc;

use crate::ast::*;
use crate::lexer::{PResult, T, err, sym, to_utf16};
use crate::parser::{ClassCtx, FnCtx, ParsedParams, Parser, for_each_name};

const PREC_NULLISH: u8 = 1;
const PREC_OR: u8 = 2;
const PREC_AND: u8 = 3;
const PREC_BIT_OR: u8 = 4;
const PREC_RELATIONAL: u8 = 8;
const PREC_EXP: u8 = 12;

/// Binary operator precedence, or 0.
#[inline]
pub(crate) fn precedence(kind: T) -> u8 {
    match kind {
        T::Nullish => PREC_NULLISH,
        T::LogOr => PREC_OR,
        T::LogAnd => PREC_AND,
        T::BitOr => PREC_BIT_OR,
        T::BitXor => 5,
        T::BitAnd => 6,
        T::EqEq | T::Ne | T::StrictEq | T::StrictNe => 7,
        T::Lt | T::Le | T::Gt | T::Ge | T::In | T::InstanceOf => PREC_RELATIONAL,
        T::Shl | T::Shr | T::UShr => 9,
        T::Add | T::Sub => 10,
        T::Mul | T::Div | T::Mod => 11,
        T::Exp => PREC_EXP,
        _ => 0,
    }
}

fn binary_op(kind: T) -> Option<BinaryOp> {
    Some(match kind {
        T::BitOr | T::OrAssign => BinaryOp::BitOr,
        T::BitXor | T::XorAssign => BinaryOp::BitXor,
        T::BitAnd | T::AndAssign => BinaryOp::BitAnd,
        T::EqEq => BinaryOp::Eq,
        T::Ne => BinaryOp::Ne,
        T::StrictEq => BinaryOp::StrictEq,
        T::StrictNe => BinaryOp::StrictNe,
        T::Lt => BinaryOp::Lt,
        T::Le => BinaryOp::Le,
        T::Gt => BinaryOp::Gt,
        T::Ge => BinaryOp::Ge,
        T::In => BinaryOp::In,
        T::InstanceOf => BinaryOp::InstanceOf,
        T::Shl | T::ShlAssign => BinaryOp::Shl,
        T::Shr | T::ShrAssign => BinaryOp::Shr,
        T::UShr | T::UShrAssign => BinaryOp::UShr,
        T::Add | T::AddAssign => BinaryOp::Add,
        T::Sub | T::SubAssign => BinaryOp::Sub,
        T::Mul | T::MulAssign => BinaryOp::Mul,
        T::Div | T::DivAssign => BinaryOp::Div,
        T::Mod | T::ModAssign => BinaryOp::Mod,
        T::Exp | T::ExpAssign => BinaryOp::Exp,
        _ => return None,
    })
}

pub(crate) fn assign_op(kind: T) -> Option<AssignOp> {
    match kind {
        T::Assign => Some(AssignOp::Assign),
        T::LogAndAssign => Some(AssignOp::Logical(LogicalOp::And)),
        T::LogOrAssign => Some(AssignOp::Logical(LogicalOp::Or)),
        T::NullishAssign => Some(AssignOp::Logical(LogicalOp::Nullish)),
        T::AddAssign
        | T::SubAssign
        | T::MulAssign
        | T::DivAssign
        | T::ModAssign
        | T::ExpAssign
        | T::ShlAssign
        | T::ShrAssign
        | T::UShrAssign
        | T::AndAssign
        | T::OrAssign
        | T::XorAssign => binary_op(kind).map(AssignOp::Binary),
        _ => None,
    }
}

/// Any IdentifierName, reserved or not.
pub(crate) fn is_identifier_name(kind: T) -> bool {
    matches!(kind, T::Ident | T::EscapedKeyword) || kind as u8 >= T::Break as u8
}

fn starts_prop_key(kind: T) -> bool {
    is_identifier_name(kind)
        || matches!(
            kind,
            T::String | T::Number | T::BigInt | T::LBracket | T::PrivateName
        )
}

/// Property names with special rules. Not set for computed keys.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyName {
    Constructor,
    Prototype,
    Proto,
    Other,
}

pub(crate) struct Key {
    pub key: PropKey,
    pub name: KeyName,
}

/// What precedes the name of a method, getter, setter or field.
#[derive(Clone, Copy, Default)]
struct Modifiers {
    is_async: bool,
    is_generator: bool,
    getter: bool,
    setter: bool,
}

impl Modifiers {
    fn any(self) -> bool {
        self.is_async || self.is_generator || self.getter || self.setter
    }

    fn method_kind(self) -> FunctionKind {
        if self.getter {
            FunctionKind::Getter
        } else if self.setter {
            FunctionKind::Setter
        } else {
            FunctionKind::Method
        }
    }
}

const PRIVATE_GETTER: u8 = 1;
const PRIVATE_SETTER: u8 = 2;
const PRIVATE_STATIC: u8 = 4;
const PRIVATE_OTHER: u8 = 8;

const INVALID_ASSIGN: &str = "Invalid left-hand side in assignment";

fn deletes_private(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::PrivateMember { .. } => true,
        ExprKind::Paren(e) | ExprKind::OptionalChain(e) => deletes_private(e),
        _ => false,
    }
}

impl Parser<'_> {
    pub fn expression(&mut self) -> PResult<Expr> {
        let first = self.assign()?;
        if self.tok.kind != T::Comma {
            return Ok(first);
        }
        let pos = first.pos;
        let mut items = vec![first];
        while self.eat(T::Comma)? {
            items.push(self.assign()?);
        }
        Ok(Expr {
            pos,
            kind: ExprKind::Sequence(items),
        })
    }

    /// Expression where `in` is an operator, whatever the surroundings.
    pub fn expression_in(&mut self) -> PResult<Expr> {
        let no_in = std::mem::replace(&mut self.no_in, false);
        let e = self.expression()?;
        self.no_in = no_in;
        Ok(e)
    }

    /// AssignmentExpression that is really an expression, not a possible pattern.
    pub fn assign(&mut self) -> PResult<Expr> {
        let cover = self.cover;
        let start = self.tok.start;
        let e = self.assign_cover()?;
        self.check_cover(start)?;
        self.cover = cover;
        Ok(e)
    }

    fn assign_in(&mut self) -> PResult<Expr> {
        let no_in = std::mem::replace(&mut self.no_in, false);
        let e = self.assign()?;
        self.no_in = no_in;
        Ok(e)
    }

    /// Rejects `{a = 1}` and repeated `__proto__` seen since `start`.
    pub fn check_cover(&self, start: u32) -> PResult<()> {
        if self.cover.expr_err > start {
            let pos = self.cover.expr_err - 1;
            let shorthand = self.lx.src.get(pos as usize) == Some(&b'=');
            return err(
                pos,
                if shorthand {
                    "Invalid shorthand property initializer"
                } else {
                    "Duplicate __proto__ fields are not allowed in object literals"
                },
            );
        }
        Ok(())
    }

    /// AssignmentExpression that the caller may still convert to a pattern. Leaves notes in
    /// `cover` when it is an array or object literal.
    pub fn assign_cover(&mut self) -> PResult<Expr> {
        if self.f.is_generator && self.is_word(sym::YIELD) {
            return self.yield_expr();
        }
        self.enter()?;
        let start = self.tok.start;
        let saved = self.cover;
        self.assign_start = start;
        let lhs = self.conditional()?;
        self.leave();
        if self.just_arrow {
            self.just_arrow = false;
            self.cover = saved;
            return Ok(lhs);
        }
        let Some(op) = assign_op(self.tok.kind) else {
            if !matches!(lhs.kind, ExprKind::Array(_) | ExprKind::Object(_)) {
                self.check_cover(start)?;
                self.cover = saved;
            }
            return Ok(lhs);
        };
        let paren = self.last_paren == (start, self.prev_end);
        let mut cover = saved;
        let target = match lhs.kind {
            ExprKind::Array(_) | ExprKind::Object(_) if op == AssignOp::Assign => {
                if paren {
                    return err(start, INVALID_ASSIGN);
                }
                if self.cover.assign_err > start {
                    return err(
                        self.cover.assign_err - 1,
                        "Invalid destructuring assignment target",
                    );
                }
                cover.bind_err = self.cover.bind_err;
                self.convert_pattern(lhs)?
            }
            ExprKind::Call { .. } if matches!(op, AssignOp::Logical(_)) => {
                return err(start, INVALID_ASSIGN);
            }
            _ => {
                self.check_cover(start)?;
                self.simple_target(lhs, INVALID_ASSIGN)?
            }
        };
        if paren {
            cover.bind_err = start + 1;
        }
        let pos = self.tok.start;
        self.next()?;
        self.enter()?;
        let value = self.assign()?;
        self.leave();
        self.cover = cover;
        let kind = ExprKind::Assign {
            op,
            target: Box::new(target),
            value: Box::new(value),
            infer_name: !paren,
        };
        Ok(Expr { pos, kind })
    }

    fn yield_expr(&mut self) -> PResult<Expr> {
        let pos = self.tok.start;
        if self.f.in_params {
            return err(pos, "Yield expression not allowed in formal parameter");
        }
        self.param_err = pos + 1;
        self.next()?;
        let mut delegate = false;
        let ends = matches!(
            self.tok.kind,
            T::Eof | T::Semi | T::RBrace | T::RBracket | T::RParen | T::Colon | T::Comma | T::In
        );
        let arg = if self.tok.nl || ends {
            None
        } else {
            delegate = self.eat(T::Mul)?;
            self.enter()?;
            let arg = self.assign()?;
            self.leave();
            Some(Box::new(arg))
        };
        Ok(Expr {
            pos,
            kind: ExprKind::Yield { arg, delegate },
        })
    }

    fn conditional(&mut self) -> PResult<Expr> {
        let pos = self.tok.start;
        let test = self.binary(1)?;
        if self.tok.kind != T::Question || self.just_arrow {
            return Ok(test);
        }
        self.next()?;
        let yes = self.assign_in()?;
        self.expect(T::Colon)?;
        let no = self.assign()?;
        Ok(Expr {
            pos,
            kind: ExprKind::Cond(Box::new(test), Box::new(yes), Box::new(no)),
        })
    }

    fn binary(&mut self, min_prec: u8) -> PResult<Expr> {
        let mut left = if self.tok.kind == T::PrivateName {
            self.private_in(min_prec)?
        } else {
            self.unary()?
        };
        if self.just_arrow {
            return Ok(left);
        }
        // The last operator applied here, to reject mixing `??` with `||` and `&&`.
        let mut last = T::Eof;
        for links in 0.. {
            self.check_chain(links)?;
            let op = self.tok.kind;
            let prec = precedence(op);
            if prec < min_prec || prec == 0 || (op == T::In && self.no_in) {
                break;
            }
            let logical = match op {
                T::Nullish => Some(LogicalOp::Nullish),
                T::LogOr => Some(LogicalOp::Or),
                T::LogAnd => Some(LogicalOp::And),
                _ => None,
            };
            let mixed = match op {
                T::Nullish => matches!(last, T::LogOr | T::LogAnd),
                T::LogOr | T::LogAnd => last == T::Nullish,
                _ => false,
            };
            if mixed {
                return self.unexpected();
            }
            last = op;
            let pos = self.tok.start;
            self.next()?;
            let right = if op == T::Exp {
                self.enter()?;
                let right = self.binary(PREC_EXP)?;
                self.leave();
                right
            } else {
                self.binary(if op == T::Nullish {
                    PREC_BIT_OR
                } else {
                    prec + 1
                })?
            };
            let (l, r) = (Box::new(left), Box::new(right));
            let kind = match (logical, binary_op(op)) {
                (Some(op), _) => ExprKind::Logical(op, l, r),
                (None, Some(op)) => ExprKind::Binary(op, l, r),
                (None, None) => return self.unexpected(),
            };
            left = Expr { pos, kind };
        }
        Ok(left)
    }

    /// `#name in object`.
    fn private_in(&mut self, min_prec: u8) -> PResult<Expr> {
        let tok = self.tok;
        if min_prec > PREC_RELATIONAL || self.no_in {
            return self.unexpected();
        }
        self.next()?;
        if self.tok.kind != T::In {
            return self.unexpected_token(&tok);
        }
        self.private_ref(tok.sym, tok.start)?;
        self.next()?;
        let object = Box::new(self.binary(PREC_RELATIONAL + 1)?);
        let kind = ExprKind::PrivateIn {
            name: self.name(tok.sym),
            object,
        };
        Ok(Expr {
            pos: tok.start,
            kind,
        })
    }

    fn unary(&mut self) -> PResult<Expr> {
        let pos = self.tok.start;
        let op = match self.tok.kind {
            T::Not => UnaryOp::Not,
            T::BitNot => UnaryOp::BitNot,
            T::Add => UnaryOp::Plus,
            T::Sub => UnaryOp::Neg,
            T::TypeOf => UnaryOp::TypeOf,
            T::Void => UnaryOp::Void,
            T::Delete => UnaryOp::Delete,
            T::Inc | T::Dec => {
                let delta = if self.tok.kind == T::Inc { 1 } else { -1 };
                self.next()?;
                self.enter()?;
                let e = self.unary()?;
                self.leave();
                let target = Box::new(
                    self.simple_target(e, "Invalid left-hand side expression in prefix operation")?,
                );
                return Ok(Expr {
                    pos,
                    kind: ExprKind::Update {
                        delta,
                        prefix: true,
                        target,
                    },
                });
            }
            T::Ident if self.f.is_async && self.is_word(sym::AWAIT) => return self.await_expr(),
            _ => {
                let e = self.left_hand_side()?;
                if !matches!(self.tok.kind, T::Inc | T::Dec) || self.tok.nl || self.just_arrow {
                    return Ok(e);
                }
                let delta = if self.tok.kind == T::Inc { 1 } else { -1 };
                let target =
                    Box::new(self.simple_target(
                        e,
                        "Invalid left-hand side expression in postfix operation",
                    )?);
                let pos = self.tok.start;
                self.next()?;
                return Ok(Expr {
                    pos,
                    kind: ExprKind::Update {
                        delta,
                        prefix: false,
                        target,
                    },
                });
            }
        };
        self.next()?;
        self.enter()?;
        let e = self.unary()?;
        self.leave();
        if op == UnaryOp::Delete {
            let target = if let ExprKind::Paren(inner) = &e.kind {
                inner
            } else {
                &e
            };
            if self.strict && matches!(target.kind, ExprKind::Ident(_)) {
                return err(pos, "Delete of an unqualified identifier in strict mode.");
            }
            if deletes_private(target) {
                return err(pos, "Private fields can not be deleted");
            }
        }
        self.no_exponent()?;
        Ok(Expr {
            pos,
            kind: ExprKind::Unary(op, Box::new(e)),
        })
    }

    fn no_exponent(&self) -> PResult<()> {
        if self.tok.kind == T::Exp {
            return err(
                self.tok.start,
                "Unary operator used immediately before exponentiation expression. Parenthesis \
                 must be used to disambiguate operator precedence",
            );
        }
        Ok(())
    }

    fn await_expr(&mut self) -> PResult<Expr> {
        let pos = self.tok.start;
        if self.f.in_params {
            return err(
                pos,
                "Illegal await-expression in formal parameters of async function",
            );
        }
        self.param_err = pos + 1;
        self.has_tla |= self.f.is_module_top;
        self.next()?;
        self.enter()?;
        let e = self.unary()?;
        self.leave();
        self.no_exponent()?;
        Ok(Expr {
            pos,
            kind: ExprKind::Await(Box::new(e)),
        })
    }

    // ------------------------------------------------------------ calls and members

    pub fn left_hand_side(&mut self) -> PResult<Expr> {
        let e = match self.tok.kind {
            T::New => self.new_expr()?,
            T::Super => self.super_expr(false)?,
            T::Import => self.import_expr(false)?,
            _ => {
                let e = self.primary(false)?;
                if self.just_arrow {
                    return Ok(e);
                }
                e
            }
        };
        self.postfix(e, true)
    }

    /// Member accesses, calls and templates after `e`.
    fn postfix(&mut self, mut e: Expr, calls: bool) -> PResult<Expr> {
        let start = e.pos;
        let mut chain = false;
        for links in 0.. {
            self.check_chain(links)?;
            let tok = self.tok;
            let mut optional = false;
            match tok.kind {
                T::Dot => self.next()?,
                T::QDot if calls => {
                    self.next()?;
                    chain = true;
                    optional = true;
                }
                T::LBracket | T::LParen | T::Template => {}
                _ => break,
            }
            let pos = self.tok.start;
            let member = matches!(tok.kind, T::Dot | T::QDot);
            match self.tok.kind {
                T::LBracket if tok.kind != T::Dot => {
                    self.next()?;
                    let index_pos = self.tok.start;
                    let index = Box::new(self.expression_in()?);
                    self.expect(T::RBracket)?;
                    let kind = ExprKind::Index {
                        object: Box::new(e),
                        index,
                        optional,
                    };
                    e = Expr {
                        pos: index_pos,
                        kind,
                    };
                }
                T::LParen if tok.kind != T::Dot => {
                    if !calls {
                        break;
                    }
                    let pos = match &e.kind {
                        ExprKind::Ident(name) => {
                            self.f.has_direct_eval |= !optional && &**name == "eval";
                            pos
                        }
                        ExprKind::Paren(x) => {
                            self.f.has_direct_eval |= !optional && matches!(&x.kind, ExprKind::Ident(n) if &**n == "eval");
                            pos
                        }
                        ExprKind::Member { .. }
                        | ExprKind::Index { .. }
                        | ExprKind::PrivateMember { .. }
                        | ExprKind::SuperMember(_)
                        | ExprKind::SuperIndex(_) => e.pos,
                        _ => pos,
                    };
                    let (args, _) = self.arguments(false)?;
                    e = Expr {
                        pos,
                        kind: ExprKind::Call {
                            callee: Box::new(e),
                            args,
                            optional,
                        },
                    };
                }
                T::Template if !member => {
                    if chain {
                        return err(pos, "Invalid tagged template on optional chain");
                    }
                    let quasi = Box::new(self.template(true)?);
                    e = Expr {
                        pos,
                        kind: ExprKind::TaggedTemplate {
                            tag: Box::new(e),
                            quasi,
                        },
                    };
                }
                T::PrivateName if member => {
                    let sym = self.tok.sym;
                    self.private_ref(sym, pos)?;
                    self.next()?;
                    let (object, name) = (Box::new(e), self.name(sym));
                    e = Expr {
                        pos,
                        kind: ExprKind::PrivateMember {
                            object,
                            name,
                            optional,
                        },
                    };
                }
                kind if member && is_identifier_name(kind) => {
                    let name = self.name(self.tok.sym);
                    self.next()?;
                    e = Expr {
                        pos,
                        kind: ExprKind::Member {
                            object: Box::new(e),
                            name,
                            optional,
                        },
                    };
                }
                _ => return self.unexpected(),
            }
        }
        if chain {
            e = Expr {
                pos: start,
                kind: ExprKind::OptionalChain(Box::new(e)),
            };
        }
        Ok(e)
    }

    /// Parses `(...)`. With `cover`, items may still become arrow parameters; the second
    /// result then tells whether a comma follows a spread item.
    fn arguments(&mut self, cover: bool) -> PResult<(Vec<Element>, bool)> {
        let no_in = std::mem::replace(&mut self.no_in, false);
        self.next()?;
        let mut args = Vec::new();
        let mut comma_after_spread = false;
        while self.tok.kind != T::RParen {
            let spread = self.eat(T::Ellipsis)?;
            let e = if cover {
                let start = self.tok.start;
                let e = self.assign_cover()?;
                self.note_element(start, &e);
                e
            } else {
                self.assign()?
            };
            args.push(if spread {
                Element::Spread(e)
            } else {
                Element::Expr(e)
            });
            if self.tok.kind == T::RParen {
                break;
            }
            if self.tok.kind != T::Comma {
                return err(self.tok.start, "missing ) after argument list");
            }
            comma_after_spread |= spread;
            self.next()?;
        }
        self.no_in = no_in;
        self.next()?;
        Ok((args, comma_after_spread))
    }

    fn new_expr(&mut self) -> PResult<Expr> {
        let pos = self.tok.start;
        self.next()?;
        if self.eat(T::Dot)? {
            if !self.is_word(sym::TARGET) {
                return self.unexpected();
            }
            if !self.f.new_target {
                return err(pos, "new.target expression is not allowed here");
            }
            self.next()?;
            return Ok(Expr {
                pos,
                kind: ExprKind::NewTarget,
            });
        }
        self.enter()?;
        let callee = match self.tok.kind {
            T::New => self.new_expr()?,
            T::Super => self.super_expr(true)?,
            T::Import => self.import_expr(true)?,
            _ => self.primary(true)?,
        };
        let callee = self.postfix(callee, false)?;
        self.leave();
        if self.tok.kind == T::QDot {
            return err(self.tok.start, "Invalid optional chain from new expression");
        }
        let args = if self.tok.kind == T::LParen {
            self.arguments(false)?.0
        } else {
            Vec::new()
        };
        Ok(Expr {
            pos,
            kind: ExprKind::New {
                callee: Box::new(callee),
                args,
            },
        })
    }

    fn super_expr(&mut self, in_new: bool) -> PResult<Expr> {
        const BAD: &str = "'super' keyword unexpected here";
        let pos = self.tok.start;
        self.next()?;
        match self.tok.kind {
            T::LParen if self.f.super_call && !in_new => {
                let (args, _) = self.arguments(false)?;
                Ok(Expr {
                    pos,
                    kind: ExprKind::SuperCall(args),
                })
            }
            T::Dot if self.f.super_prop => {
                self.next()?;
                let tok = self.tok;
                if !is_identifier_name(tok.kind) {
                    return self.unexpected();
                }
                self.next()?;
                Ok(Expr {
                    pos: tok.start,
                    kind: ExprKind::SuperMember(self.name(tok.sym)),
                })
            }
            T::LBracket if self.f.super_prop => {
                self.next()?;
                let pos = self.tok.start;
                let index = Box::new(self.expression_in()?);
                self.expect(T::RBracket)?;
                Ok(Expr {
                    pos,
                    kind: ExprKind::SuperIndex(index),
                })
            }
            _ => err(pos, BAD),
        }
    }

    fn import_expr(&mut self, in_new: bool) -> PResult<Expr> {
        let pos = self.tok.start;
        self.next()?;
        if self.eat(T::Dot)? {
            if !self.is_word(sym::META) {
                return self.unexpected();
            }
            if !self.is_module {
                return err(pos, "Cannot use 'import.meta' outside a module");
            }
            self.next()?;
            return Ok(Expr {
                pos,
                kind: ExprKind::ImportMeta,
            });
        }
        if in_new {
            return err(pos, "Cannot use new with import");
        }
        self.expect(T::LParen)?;
        let specifier = Box::new(self.assign_in()?);
        let mut options = None;
        if self.eat(T::Comma)? && self.tok.kind != T::RParen {
            options = Some(Box::new(self.assign_in()?));
            self.eat(T::Comma)?;
        }
        self.expect(T::RParen)?;
        Ok(Expr {
            pos,
            kind: ExprKind::ImportCall { specifier, options },
        })
    }

    /// Parses a template literal, starting at its "`" token.
    fn template(&mut self, tagged: bool) -> PResult<Template> {
        let mut parts = Vec::new();
        let mut exprs = Vec::new();
        loop {
            // The current token is "`" or the `}` ending a substitution.
            let chunk = self.lx.template_chunk()?;
            if chunk.cooked.is_none() && !tagged {
                return err(chunk.bad_escape.0, chunk.bad_escape.1);
            }
            parts.push(TemplatePart {
                cooked: chunk.cooked,
                raw: chunk.raw,
            });
            self.tok.end = self.lx.pos as u32;
            self.next()?;
            if chunk.tail {
                return Ok(Template { parts, exprs });
            }
            exprs.push(self.expression_in()?);
            if self.tok.kind != T::RBrace {
                return self.unexpected();
            }
        }
    }

    // ------------------------------------------------------------ primary expressions

    fn ident_ref(&mut self, sym: u32, pos: u32) -> PResult<()> {
        self.check_ident(sym, pos)?;
        if sym == sym::ARGUMENTS && self.f.no_arguments {
            return err(
                pos,
                "'arguments' is not allowed in class field initializer or static initialization \
                 block",
            );
        }
        Ok(())
    }

    fn primary(&mut self, in_new: bool) -> PResult<Expr> {
        let tok = self.tok;
        let pos = tok.start;
        let kind = match tok.kind {
            T::Ident => return self.ident_expr(in_new),
            T::String => ExprKind::String(self.take_string()?),
            T::Number => {
                if tok.octal && self.strict {
                    return err(
                        pos,
                        "Decimals with leading zeros and octal literals are not allowed in \
                         strict mode.",
                    );
                }
                self.next()?;
                ExprKind::Number(tok.num)
            }
            T::BigInt => {
                let text = self.lx.bigint_text(&tok);
                self.next()?;
                ExprKind::BigInt(text.into())
            }
            T::LParen => return self.paren(),
            T::LBrace => return self.object(),
            T::LBracket => return self.array(),
            T::Function => {
                let func = self.function_expr(pos, false)?;
                ExprKind::Function(func)
            }
            T::Class => {
                self.next()?;
                ExprKind::Class(Box::new(self.class(pos, false)?))
            }
            T::Template => ExprKind::Template(Box::new(self.template(false)?)),
            T::Div | T::DivAssign => {
                let (pattern, flags) = self.lx.regex(pos)?;
                if let Err(message) = (self.opts.check_regex)(&pattern, &flags) {
                    return err(pos, message);
                }
                self.tok.end = self.lx.pos as u32;
                self.next()?;
                ExprKind::Regex { pattern, flags }
            }
            T::This | T::Null | T::True | T::False => {
                self.next()?;
                match tok.kind {
                    T::This => ExprKind::This,
                    T::Null => ExprKind::Null,
                    kind => ExprKind::Bool(kind == T::True),
                }
            }
            _ => return self.unexpected(),
        };
        Ok(Expr { pos, kind })
    }

    /// `function ...`, with `async` already consumed.
    fn function_expr(&mut self, start: u32, is_async: bool) -> PResult<Rc<Function>> {
        self.next()?;
        let is_generator = self.eat(T::Mul)?;
        let mut name = None;
        if self.tok.kind == T::Ident {
            // The name is checked with the function's own `yield` and `await` rules.
            let ctx = FnCtx {
                is_async,
                is_generator,
                ..FnCtx::default()
            };
            let outer = std::mem::replace(&mut self.f, ctx);
            let await_ident = self.await_ident;
            name = Some(self.binding_ident()?);
            self.await_ident = await_ident;
            self.f = outer;
        }
        self.function(start, FunctionKind::Normal, is_async, is_generator, name)
    }

    fn ident_expr(&mut self, in_new: bool) -> PResult<Expr> {
        let tok = self.tok;
        let pos = tok.start;
        let can_arrow = pos == self.assign_start && !in_new;
        if self.is_word(sym::ASYNC) {
            let next = self.peek()?;
            match next.kind {
                T::Function if !next.nl => {
                    self.next()?;
                    let func = self.function_expr(pos, true)?;
                    return Ok(Expr {
                        pos,
                        kind: ExprKind::Function(func),
                    });
                }
                T::LParen if !next.nl && can_arrow => return self.async_call_or_arrow(),
                T::Ident if !next.nl && can_arrow => {
                    self.next()?;
                    let param = self.tok;
                    self.next()?;
                    if self.tok.kind != T::Arrow || self.tok.nl {
                        return self.unexpected_token(&param);
                    }
                    let kind = PatternKind::Ident(self.name(param.sym));
                    return self.simple_arrow(
                        pos,
                        true,
                        Pattern {
                            pos: param.start,
                            kind,
                        },
                    );
                }
                _ => {}
            }
        }
        self.ident_ref(tok.sym, pos)?;
        self.next()?;
        let name = self.name(tok.sym);
        if self.tok.kind == T::Arrow && can_arrow && !self.tok.nl {
            return self.simple_arrow(
                pos,
                false,
                Pattern {
                    pos,
                    kind: PatternKind::Ident(name),
                },
            );
        }
        Ok(Expr {
            pos,
            kind: ExprKind::Ident(name),
        })
    }

    fn simple_arrow(&mut self, start: u32, is_async: bool, target: Pattern) -> PResult<Expr> {
        let params = vec![Param {
            target,
            default: None,
        }];
        self.arrow(start, is_async, ParsedParams { params, rest: None }, false)
    }

    /// Parses from `=>` on. `eval` tells whether the parameters contain a direct eval.
    fn arrow(
        &mut self,
        start: u32,
        is_async: bool,
        params: ParsedParams,
        eval: bool,
    ) -> PResult<Expr> {
        if self.param_err > start {
            return err(
                self.param_err - 1,
                "Yield and await expressions are not allowed in arrow function parameters",
            );
        }
        if is_async && self.await_ident > start {
            return err(self.await_ident - 1, "Unexpected reserved word");
        }
        let f = &self.f;
        let ctx = FnCtx {
            is_async,
            allow_return: true,
            super_prop: f.super_prop,
            super_call: f.super_call,
            new_target: f.new_target,
            no_arguments: f.no_arguments,
            has_direct_eval: eval,
            ..FnCtx::default()
        };
        let saved = self.enter_function(ctx);
        self.next()?;
        let func = self.function_body(start, FunctionKind::Arrow, None, params, saved)?;
        self.just_arrow = true;
        Ok(Expr {
            pos: start,
            kind: ExprKind::Function(func),
        })
    }

    /// Converts the items of a parenthesized list since `start` to arrow parameters.
    fn arrow_params(
        &mut self,
        start: u32,
        items: impl Iterator<Item = Expr>,
        rest: Option<Pattern>,
    ) -> PResult<ParsedParams> {
        const BAD: &str = "Invalid destructuring assignment target";
        let bad = self.cover.bind_err.max(self.cover.assign_err);
        if bad > start {
            return err(bad - 1, BAD);
        }
        let mut params = Vec::new();
        for e in items {
            let elem = self.convert_elem(e)?;
            for_each_name(&elem.target, &mut |_, _| Ok(()))?;
            params.push(Param {
                target: elem.target,
                default: elem.default,
            });
        }
        Ok(ParsedParams { params, rest })
    }

    /// `async(...)`: a call, or the head of an async arrow.
    fn async_call_or_arrow(&mut self) -> PResult<Expr> {
        let start = self.tok.start;
        let saved = self.cover;
        let eval = std::mem::replace(&mut self.f.has_direct_eval, false);
        let name = self.name(self.tok.sym);
        self.next()?;
        let pos = self.tok.start;
        let (mut args, comma_after_spread) = self.arguments(true)?;
        if self.tok.kind == T::Arrow && !self.tok.nl {
            if comma_after_spread {
                return err(start, "Rest parameter must be last formal parameter");
            }
            let mut rest = None;
            if matches!(args.last(), Some(Element::Spread(_)))
                && let Some(Element::Spread(e)) = args.pop()
            {
                let target = self.convert_pattern(e)?;
                for_each_name(&target, &mut |_, _| Ok(()))?;
                rest = Some(target);
            }
            // Any spread left is not last, which `convert_elem` cannot see.
            if let Some(Element::Spread(e)) = args.iter().find(|a| matches!(a, Element::Spread(_)))
            {
                return err(e.pos, "Rest parameter must be last formal parameter");
            }
            let items = args.into_iter().filter_map(|a| match a {
                Element::Expr(e) => Some(e),
                _ => None,
            });
            let params = self.arrow_params(start, items, rest)?;
            self.cover = saved;
            let eval = std::mem::replace(&mut self.f.has_direct_eval, eval);
            return self.arrow(start, true, params, eval);
        }
        self.check_cover(start)?;
        self.cover = saved;
        self.f.has_direct_eval |= eval;
        let callee = Box::new(Expr {
            pos: start,
            kind: ExprKind::Ident(name),
        });
        Ok(Expr {
            pos,
            kind: ExprKind::Call {
                callee,
                args,
                optional: false,
            },
        })
    }

    /// Parenthesized expression or arrow function.
    fn paren(&mut self) -> PResult<Expr> {
        let start = self.tok.start;
        let can_arrow = start == self.assign_start;
        let saved = self.cover;
        let eval = std::mem::replace(&mut self.f.has_direct_eval, false);
        let no_in = std::mem::replace(&mut self.no_in, false);
        self.next()?;
        let mut first = None;
        let mut more = Vec::new();
        let mut rest = None;
        // `()`, a rest element or a trailing comma is only valid before `=>`.
        let mut arrow_only = self.tok.kind == T::RParen;
        while self.tok.kind != T::RParen {
            if can_arrow && self.eat(T::Ellipsis)? {
                rest = Some(self.binding_target()?);
                arrow_only = true;
                break;
            }
            let item_start = self.tok.start;
            let e = self.assign_cover()?;
            self.note_element(item_start, &e);
            if first.is_none() {
                first = Some(e);
            } else {
                more.push(e);
            }
            if !self.eat(T::Comma)? {
                break;
            }
            arrow_only = self.tok.kind == T::RParen;
        }
        self.expect(T::RParen)?;
        self.no_in = no_in;
        if can_arrow && self.tok.kind == T::Arrow && !self.tok.nl {
            let params = self.arrow_params(start, first.into_iter().chain(more), rest)?;
            self.cover = saved;
            let eval = std::mem::replace(&mut self.f.has_direct_eval, eval);
            return self.arrow(start, false, params, eval);
        }
        let (false, Some(first)) = (arrow_only, first) else {
            return self.unexpected();
        };
        self.check_cover(start)?;
        self.cover = saved;
        self.f.has_direct_eval |= eval;
        self.last_paren = (start, self.prev_end);
        if !more.is_empty() {
            let pos = first.pos;
            more.insert(0, first);
            return Ok(Expr {
                pos,
                kind: ExprKind::Sequence(more),
            });
        }
        Ok(match first.kind {
            ExprKind::Ident(_)
            | ExprKind::Member { .. }
            | ExprKind::Index { .. }
            | ExprKind::OptionalChain(_) => Expr {
                pos: start,
                kind: ExprKind::Paren(Box::new(first)),
            },
            _ => first,
        })
    }

    fn array(&mut self) -> PResult<Expr> {
        let pos = self.tok.start;
        let no_in = std::mem::replace(&mut self.no_in, false);
        self.next()?;
        let mut items = Vec::new();
        loop {
            match self.tok.kind {
                T::RBracket => break,
                T::Comma => {
                    self.next()?;
                    items.push(Element::Hole);
                    continue;
                }
                _ => {}
            }
            let spread = self.eat(T::Ellipsis)?;
            let start = self.tok.start;
            let e = self.assign_cover()?;
            self.note_element(start, &e);
            items.push(if spread {
                Element::Spread(e)
            } else {
                Element::Expr(e)
            });
            if self.tok.kind == T::RBracket {
                break;
            }
            self.expect(T::Comma)?;
            if spread {
                self.cover.assign_err = start + 1;
            }
        }
        self.no_in = no_in;
        self.next()?;
        Ok(Expr {
            pos,
            kind: ExprKind::Array(items),
        })
    }

    // ------------------------------------------------------------ object literals

    /// Parses `async`, `get`, `set` and `*` before a property name.
    fn modifiers(&mut self) -> PResult<Modifiers> {
        let mut m = Modifiers::default();
        if self.tok.kind == T::Ident
            && !self.tok.escaped
            && matches!(self.tok.sym, sym::ASYNC | sym::GET | sym::SET)
        {
            let next = self.peek()?;
            if self.tok.sym == sym::ASYNC {
                m.is_async = !next.nl && (next.kind == T::Mul || starts_prop_key(next.kind));
            } else if starts_prop_key(next.kind) {
                m.getter = self.tok.sym == sym::GET;
                m.setter = !m.getter;
            }
            if m.any() {
                self.next()?;
            }
        }
        if !m.getter && !m.setter {
            m.is_generator = self.eat(T::Mul)?;
        }
        Ok(m)
    }

    pub fn prop_key(&mut self, allow_private: bool) -> PResult<Key> {
        let tok = self.tok;
        let mut name = KeyName::Other;
        let key = match tok.kind {
            T::String => {
                let s = self.take_string()?;
                let is = |text: &str| text.encode_utf16().eq(s.iter().copied());
                name = match s.len() {
                    11 if is("constructor") => KeyName::Constructor,
                    9 if is("prototype") => KeyName::Prototype,
                    9 if is("__proto__") => KeyName::Proto,
                    _ => KeyName::Other,
                };
                PropKey::String(s)
            }
            T::Number => {
                if tok.octal && self.strict {
                    return err(tok.start, "Octal literals are not allowed in strict mode.");
                }
                self.next()?;
                PropKey::Number(tok.num)
            }
            T::BigInt => {
                let digits = self.lx.bigint_digits(&tok);
                self.next()?;
                PropKey::String(to_utf16(digits.as_bytes()))
            }
            T::LBracket => {
                self.next()?;
                let e = self.assign_in()?;
                self.expect(T::RBracket)?;
                PropKey::Computed(Box::new(e))
            }
            T::PrivateName if allow_private => {
                self.next()?;
                PropKey::Private(self.name(tok.sym))
            }
            kind if is_identifier_name(kind) => {
                self.next()?;
                name = match tok.sym {
                    sym::CONSTRUCTOR => KeyName::Constructor,
                    sym::PROTOTYPE => KeyName::Prototype,
                    sym::PROTO => KeyName::Proto,
                    _ => KeyName::Other,
                };
                PropKey::Ident(self.name(tok.sym))
            }
            _ => return self.unexpected(),
        };
        Ok(Key { key, name })
    }

    fn object(&mut self) -> PResult<Expr> {
        let pos = self.tok.start;
        let no_in = std::mem::replace(&mut self.no_in, false);
        self.next()?;
        let mut members = Vec::new();
        let mut has_proto = false;
        while self.tok.kind != T::RBrace {
            if self.eat(T::Ellipsis)? {
                let start = self.tok.start;
                let e = self.assign_cover()?;
                self.note_element(start, &e);
                members.push(ObjectMember::Spread(e));
                if self.tok.kind == T::Comma {
                    self.cover.assign_err = start + 1;
                }
            } else {
                members.push(self.object_member(&mut has_proto)?);
            }
            if self.tok.kind == T::RBrace {
                break;
            }
            self.expect(T::Comma)?;
        }
        self.no_in = no_in;
        self.next()?;
        Ok(Expr {
            pos,
            kind: ExprKind::Object(members),
        })
    }

    fn object_member(&mut self, has_proto: &mut bool) -> PResult<ObjectMember> {
        let start = self.tok.start;
        let m = self.modifiers()?;
        let tok = self.tok;
        let Key { key, name } = self.prop_key(false)?;
        if m.any() || self.tok.kind == T::LParen {
            let func = self.function(start, m.method_kind(), m.is_async, m.is_generator, None)?;
            return Ok(if m.getter {
                ObjectMember::Getter { key, func }
            } else if m.setter {
                ObjectMember::Setter { key, func }
            } else {
                ObjectMember::Method { key, func }
            });
        }
        if self.eat(T::Colon)? {
            let is_proto = name == KeyName::Proto;
            let value_start = self.tok.start;
            let value = self.assign_cover()?;
            self.note_element(value_start, &value);
            if is_proto && std::mem::replace(has_proto, true) {
                self.cover.expr_err = self.cover.expr_err.max(start + 1);
            }
            return Ok(ObjectMember::Prop {
                key,
                value,
                is_proto,
            });
        }
        if tok.kind != T::Ident {
            let keyword = matches!(key, PropKey::Ident(_));
            return self.unexpected_token(if keyword { &tok } else { &self.tok });
        }
        self.ident_ref(tok.sym, start)?;
        let ident = self.name(tok.sym);
        let mut value = Expr {
            pos: start,
            kind: ExprKind::Ident(ident),
        };
        if self.tok.kind == T::Assign {
            let assign_pos = self.tok.start;
            let target = Box::new(self.simple_target(value, INVALID_ASSIGN)?);
            self.next()?;
            let default = Box::new(self.assign()?);
            self.cover.expr_err = assign_pos + 1;
            let op = AssignOp::Assign;
            let kind = ExprKind::Assign {
                op,
                target,
                value: default,
                infer_name: true,
            };
            value = Expr { pos: assign_pos, kind };
        }
        Ok(ObjectMember::Prop {
            key,
            value,
            is_proto: false,
        })
    }

    // ------------------------------------------------------------ classes

    /// Parses a class after the `class` keyword.
    pub fn class(&mut self, start: u32, need_name: bool) -> PResult<Class> {
        self.enter()?;
        let strict = std::mem::replace(&mut self.strict, true);
        let no_in = std::mem::replace(&mut self.no_in, false);
        let mut name = None;
        if need_name || self.tok.kind == T::Ident {
            name = Some(self.binding_ident()?.0);
        }
        let superclass = if self.eat(T::Extends)? {
            Some(self.left_hand_side()?)
        } else {
            None
        };
        self.expect(T::LBrace)?;
        self.classes.push(ClassCtx::default());
        let mut constructor = None;
        let mut members = Vec::new();
        while self.tok.kind != T::RBrace {
            if !self.eat(T::Semi)? {
                let derived = superclass.is_some();
                members.extend(self.class_member(derived, &mut constructor)?);
            }
        }
        let end = self.tok.end;
        if let Some(ctx) = self.classes.pop() {
            for (sym, pos) in ctx.refs {
                if !ctx.declared.contains_key(&sym) {
                    self.private_ref(sym, pos)?;
                }
            }
        }
        self.strict = strict;
        self.no_in = no_in;
        self.next()?;
        self.leave();
        let span = Span { start, end };
        let name = name.map(|sym| self.name(sym));
        Ok(Class {
            span,
            name,
            superclass,
            constructor,
            members,
        })
    }

    fn declare_private(&mut self, sym: u32, pos: u32, how: u8) -> PResult<()> {
        let Some(class) = self.classes.last_mut() else {
            return Ok(());
        };
        let entry = class.declared.entry(sym).or_insert(0);
        let accessors = PRIVATE_GETTER | PRIVATE_SETTER;
        let pair = *entry & accessors != 0
            && how & accessors != 0
            && *entry & how & accessors == 0
            && (*entry ^ how) & PRIVATE_STATIC == 0;
        if *entry != 0 && !pair {
            return self.redeclared(&format!("#{}", self.name(sym)), pos);
        }
        *entry |= how;
        Ok(())
    }

    /// Parses one member. A constructor goes to `constructor` and returns None.
    fn class_member(
        &mut self,
        derived: bool,
        constructor: &mut Option<Rc<Function>>,
    ) -> PResult<Option<ClassMember>> {
        let mut is_static = false;
        if self.is_word(sym::STATIC) {
            match self.peek()?.kind {
                T::LParen | T::Assign | T::Semi | T::RBrace => {}
                T::LBrace => return self.static_block().map(Some),
                _ => {
                    is_static = true;
                    self.next()?;
                }
            }
        }
        let start = self.tok.start;
        let m = self.modifiers()?;
        let tok = self.tok;
        let Key { key, name } = self.prop_key(true)?;
        let is_method = m.any() || self.tok.kind == T::LParen;
        if is_static && name == KeyName::Prototype {
            return err(
                tok.start,
                "Classes may not have a static property named 'prototype'",
            );
        }
        if tok.kind == T::PrivateName {
            if tok.sym == sym::CONSTRUCTOR {
                return err(
                    tok.start,
                    "Classes may not have a private field named '#constructor'",
                );
            }
            let how = match m.method_kind() {
                FunctionKind::Getter => PRIVATE_GETTER,
                FunctionKind::Setter => PRIVATE_SETTER,
                _ => PRIVATE_OTHER,
            };
            let how = how | if is_static { PRIVATE_STATIC } else { 0 };
            self.declare_private(tok.sym, tok.start, how)?;
        }
        if !is_method {
            if name == KeyName::Constructor {
                return err(
                    tok.start,
                    "Classes may not have a field named 'constructor'",
                );
            }
            let mut value = None;
            let mut has_direct_eval = false;
            if self.eat(T::Assign)? {
                let saved = self.enter_function(FnCtx {
                    super_prop: true,
                    new_target: true,
                    no_arguments: true,
                    ..FnCtx::default()
                });
                value = Some(self.assign()?);
                has_direct_eval = self.leave_function(saved, &mut []).1.has_direct_eval;
            }
            self.semicolon()?;
            let kind = ClassMemberKind::Field {
                value,
                has_direct_eval,
            };
            return Ok(Some(ClassMember {
                is_static,
                key,
                kind,
            }));
        }
        if name == KeyName::Constructor && !is_static {
            if m.any() {
                return err(
                    tok.start,
                    "Class constructor may not be an accessor, generator or async",
                );
            }
            if constructor.is_some() {
                return err(tok.start, "A class may only have one constructor");
            }
            let kind = if derived {
                FunctionKind::DerivedConstructor
            } else {
                FunctionKind::ClassConstructor
            };
            *constructor = Some(self.function(start, kind, false, false, None)?);
            return Ok(None);
        }
        let func = self.function(start, m.method_kind(), m.is_async, m.is_generator, None)?;
        let kind = match m.method_kind() {
            FunctionKind::Getter => ClassMemberKind::Getter(func),
            FunctionKind::Setter => ClassMemberKind::Setter(func),
            _ => ClassMemberKind::Method(func),
        };
        Ok(Some(ClassMember {
            is_static,
            key,
            kind,
        }))
    }

    fn static_block(&mut self) -> PResult<ClassMember> {
        let start = self.tok.start;
        self.next()?;
        self.next()?;
        let saved = self.enter_function(FnCtx {
            super_prop: true,
            new_target: true,
            no_arguments: true,
            await_reserved: true,
            ..FnCtx::default()
        });
        let mut body = Vec::new();
        self.block_body(&mut body)?;
        let end = self.tok.end;
        let (scope, f) = self.leave_function(saved, &mut body);
        self.next()?;
        let func = Rc::new(Function {
            span: Span { start, end },
            kind: FunctionKind::StaticBlock,
            is_async: false,
            is_generator: false,
            strict: true,
            name: None,
            params: Vec::new(),
            rest: None,
            simple_params: true,
            has_param_exprs: false,
            length: 0,
            body,
            param_names: Vec::new(),
            var_names: f.var_names,
            scope,
            has_direct_eval: f.has_direct_eval,
        });
        Ok(ClassMember {
            is_static: true,
            key: PropKey::Ident("".into()),
            kind: ClassMemberKind::StaticBlock(func),
        })
    }
}
