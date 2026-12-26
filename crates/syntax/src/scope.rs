//! Declared names per scope: redeclaration errors and Annex B.3.3 hoisting.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

use crate::ast::{Decl, DeclKind, Name, Scope};

#[derive(Default)]
pub(crate) struct IdHasher(u64);

impl Hasher for IdHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.write_u32(*b as u32);
        }
    }
    fn write_u32(&mut self, v: u32) {
        self.0 = (self.0.rotate_left(5) ^ v as u64).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

pub(crate) type IdMap<V> = HashMap<u32, V, BuildHasherDefault<IdHasher>>;

/// let, const, class, import, and functions that may not be redeclared.
pub(crate) const LEX: u8 = 1;
/// Plain function in a sloppy block: may be repeated.
const BLOCK_FN: u8 = 2;
/// `var` declared here or hoisted through here.
pub(crate) const VAR: u8 = 4;
pub(crate) const PARAM: u8 = 8;
/// `catch (e)`: a `var e` inside is allowed.
const CATCH_SIMPLE: u8 = 16;
/// Name from a destructuring catch parameter.
const CATCH_PATTERN: u8 = 32;

const LINEAR_MAX: usize = 12;

#[derive(Default)]
struct NameSet {
    items: Vec<(u32, u8)>,
    /// Index into `items`; used once there are more than `LINEAR_MAX`.
    map: IdMap<u32>,
}

impl NameSet {
    #[inline]
    fn find(&self, sym: u32) -> Option<usize> {
        if self.items.len() <= LINEAR_MAX {
            self.items.iter().position(|i| i.0 == sym)
        } else {
            self.map.get(&sym).map(|i| *i as usize)
        }
    }

    fn get(&self, sym: u32) -> u8 {
        self.find(sym).map_or(0, |i| self.items[i].1)
    }

    /// Adds flags and returns the previous ones.
    fn add(&mut self, sym: u32, flags: u8) -> u8 {
        if let Some(i) = self.find(sym) {
            let old = self.items[i].1;
            self.items[i].1 |= flags;
            return old;
        }
        self.items.push((sym, flags));
        let n = self.items.len();
        if n == LINEAR_MAX + 1 {
            self.map = self
                .items
                .iter()
                .enumerate()
                .map(|(i, it)| (it.0, i as u32))
                .collect();
        } else if n > LINEAR_MAX {
            self.map.insert(sym, n as u32 - 1);
        }
        0
    }
}

#[derive(Default)]
struct ScopeData {
    names: NameSet,
    decls: Vec<Decl>,
    /// Functions from nested blocks that may still hoist: symbol, statement position.
    hoisting: Vec<(u32, u32)>,
    /// The same for functions declared directly in this block.
    own_functions: Vec<(u32, u32)>,
    /// Body block of a catch clause; the parent scope holds its parameter.
    catch_body: bool,
}

#[derive(Default)]
pub(crate) struct Scopes {
    stack: Vec<ScopeData>,
    pool: Vec<ScopeData>,
    /// Statement positions of block functions that turned out not to hoist, for the
    /// function being parsed.
    pub not_hoisted: Vec<u32>,
}

/// The name is already declared.
pub(crate) struct Conflict;

impl Scopes {
    pub fn push(&mut self, catch_body: bool) {
        let mut s = self.pool.pop().unwrap_or_default();
        s.catch_body = catch_body;
        self.stack.push(s);
    }

    pub fn len(&self) -> usize {
        self.stack.len()
    }

    fn recycle(&mut self, mut s: ScopeData) {
        s.names.items.clear();
        s.names.map = IdMap::default();
        s.hoisting.clear();
        s.own_functions.clear();
        self.pool.push(s);
    }

    /// Records a block function that hoists unless a surrounding scope conflicts.
    pub fn add_hoistable(&mut self, sym: u32, pos: u32) {
        if let Some(s) = self.stack.last_mut() {
            s.own_functions.push((sym, pos));
        }
    }

    /// Closes a block scope. Its functions, and those from nested blocks that do not conflict
    /// with a name declared here, may hoist on to the parent.
    pub fn pop_block(&mut self) -> Scope {
        let mut s = self.stack.pop().unwrap_or_default();
        if let Some(parent) = self.stack.last_mut() {
            for (sym, pos) in &s.hoisting {
                if s.names.get(*sym) & (LEX | BLOCK_FN | CATCH_PATTERN) == 0 {
                    parent.hoisting.push((*sym, *pos));
                } else {
                    self.not_hoisted.push(*pos);
                }
            }
            parent.hoisting.extend_from_slice(&s.own_functions);
        }
        let scope = Scope {
            decls: std::mem::take(&mut s.decls),
        };
        self.recycle(s);
        scope
    }

    /// Closes a function or program scope. Returns its lexical names and the symbols of
    /// hoisted block functions that need a new `var` binding.
    pub fn pop_function(&mut self) -> (Scope, Vec<u32>) {
        let mut s = self.stack.pop().unwrap_or_default();
        let scope = Scope {
            decls: std::mem::take(&mut s.decls),
        };
        let mut vars = Vec::new();
        for (sym, pos) in std::mem::take(&mut s.hoisting) {
            if s.names.get(sym) & (LEX | PARAM) != 0 {
                self.not_hoisted.push(pos);
            } else if s.names.add(sym, VAR) & VAR == 0 {
                vars.push(sym);
            }
        }
        self.recycle(s);
        (scope, vars)
    }

    pub fn declare_lexical(
        &mut self,
        sym: u32,
        name: Name,
        kind: DeclKind,
        repeatable: bool,
    ) -> Result<(), Conflict> {
        let n = self.stack.len();
        if n > 1 && self.stack[n - 1].catch_body {
            let outer = self.stack[n - 2].names.get(sym);
            if outer & (CATCH_SIMPLE | CATCH_PATTERN) != 0 {
                return Err(Conflict);
            }
        }
        let Some(s) = self.stack.last_mut() else {
            return Ok(());
        };
        let old = s.names.add(sym, if repeatable { BLOCK_FN } else { LEX });
        if old == 0 {
            s.decls.push(Decl { name, kind });
            Ok(())
        } else if old == BLOCK_FN && repeatable {
            Ok(())
        } else {
            Err(Conflict)
        }
    }

    /// Declares an import binding, which is not listed in the scope's `decls`.
    pub fn declare_import(&mut self, sym: u32) -> Result<(), Conflict> {
        let Some(s) = self.stack.last_mut() else {
            return Ok(());
        };
        if s.names.add(sym, LEX) != 0 {
            Err(Conflict)
        } else {
            Ok(())
        }
    }

    pub fn declare_catch(&mut self, sym: u32, name: Name, simple: bool) -> Result<(), Conflict> {
        let Some(s) = self.stack.last_mut() else {
            return Ok(());
        };
        if s.names
            .add(sym, if simple { CATCH_SIMPLE } else { CATCH_PATTERN })
            != 0
        {
            return Err(Conflict);
        }
        s.decls.push(Decl {
            name,
            kind: DeclKind::CatchParam,
        });
        Ok(())
    }

    /// Returns whether the parameter name was already declared.
    pub fn declare_param(&mut self, sym: u32) -> bool {
        self.stack
            .last_mut()
            .is_some_and(|s| s.names.add(sym, PARAM) != 0)
    }

    /// Declares a `var` up to the function scope at index `base`. Returns whether it is new
    /// there.
    pub fn declare_var(&mut self, sym: u32, base: usize) -> Result<bool, Conflict> {
        let mut new = false;
        for s in self.stack[base..].iter_mut().rev() {
            let old = s.names.add(sym, VAR);
            if old & (LEX | BLOCK_FN | CATCH_PATTERN) != 0 {
                return Err(Conflict);
            }
            new = old & VAR == 0;
            if !new {
                break;
            }
        }
        Ok(new)
    }

    /// Flags of a name in the innermost scope.
    pub fn flags(&self, sym: u32) -> u8 {
        self.stack.last().map_or(0, |s| s.names.get(sym))
    }
}
