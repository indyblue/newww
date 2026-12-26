//! Interned strings and symbols. Atoms compare by pointer. As in QuickJS, property keys are
//! either array indexes or atoms, and symbols and private names are atoms too.

use crate::string::*;
use hashbrown::HashTable;
use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;

/// An interned string, a symbol or a private name.
#[derive(Clone)]
pub struct Atom(pub(crate) JsStr);

#[derive(Clone, PartialEq, Eq)]
pub enum PropKey {
    Index(u32),
    Atom(Atom),
}

thread_local! {
    static TABLE: RefCell<HashTable<Atom>> = const { RefCell::new(HashTable::new()) };
    static SYMBOL_HASH: std::cell::Cell<u32> = const { std::cell::Cell::new(1) };
}

#[inline]
fn mix(h: u32) -> u64 {
    (h as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
}

impl Atom {
    pub fn from_js(s: &JsStr) -> Atom {
        if s.0.kind.get() == KIND_STRING_ATOM {
            return Atom(s.clone());
        }
        let hash = s.hash();
        TABLE.with_borrow_mut(|t| {
            if let Some(a) = t.find(mix(hash), |a| a.0 == *s) {
                return a.clone();
            }
            // Symbols share the string type, so make sure to intern a plain copy.
            let own = if s.0.kind.get() == 0 {
                s.flat();
                s.clone()
            } else {
                JsStr::from_utf16(&s.units())
            };
            own.hash();
            own.0.kind.set(KIND_STRING_ATOM);
            let a = Atom(own);
            t.insert_unique(mix(hash), a.clone(), |a| {
                mix(a.0.hash())
            });
            a
        })
    }

    fn new_unique(desc: Option<&JsStr>, kind: u8) -> Atom {
        let s = match desc {
            Some(d) => JsStr::from_utf16(&d.units()),
            None => JsStr::from_latin1([]),
        };
        let h = SYMBOL_HASH.get().wrapping_add(0x9E37_79B9) | 1;
        SYMBOL_HASH.set(h.wrapping_add(2));
        s.set_hash(h);
        s.0.kind.set(kind | if desc.is_none() { KIND_NO_DESC } else { 0 });
        Atom(s)
    }

    pub fn new_symbol(desc: Option<&JsStr>) -> Atom {
        Atom::new_unique(desc, KIND_SYMBOL)
    }
    /// A symbol made by `Symbol.for`. The caller keeps the registry.
    pub fn new_registered_symbol(key: &JsStr) -> Atom {
        Atom::new_unique(Some(key), KIND_SYMBOL | KIND_REGISTERED)
    }
    pub fn new_private(name: &JsStr) -> Atom {
        Atom::new_unique(Some(name), KIND_PRIVATE)
    }

    #[inline]
    pub fn is_symbol(&self) -> bool {
        self.0.0.kind.get() & KIND_SYMBOL != 0
    }
    #[inline]
    pub fn is_private(&self) -> bool {
        self.0.0.kind.get() & KIND_PRIVATE != 0
    }
    #[inline]
    pub fn is_string(&self) -> bool {
        self.0.0.kind.get() == KIND_STRING_ATOM
    }
    pub fn is_registered_symbol(&self) -> bool {
        self.0.0.kind.get() & KIND_REGISTERED != 0
    }
    /// Symbol description; None when created without one.
    pub fn description(&self) -> Option<JsStr> {
        (self.0.0.kind.get() & KIND_NO_DESC == 0).then(|| JsStr::from_utf16(&self.0.units()))
    }
    /// The string of a string atom (or the raw text of a symbol description).
    #[inline]
    pub fn as_str(&self) -> &JsStr {
        &self.0
    }
    #[inline]
    pub(crate) fn hash(&self) -> u32 {
        self.0.hash()
    }
    #[inline]
    pub fn ptr_eq(&self, o: &Atom) -> bool {
        Rc::ptr_eq(&self.0.0, &o.0.0)
    }
}

/// Drops atoms that nothing else references. Called by the garbage collector.
pub(crate) fn sweep_atoms() {
    let mut dead = Vec::new();
    TABLE.with_borrow_mut(|t| {
        t.retain(|a| {
            let keep = Rc::strong_count(&a.0.0) > 1;
            if !keep {
                dead.push(a.clone());
            }
            keep
        });
    });
}

impl PartialEq for Atom {
    #[inline]
    fn eq(&self, o: &Atom) -> bool {
        self.ptr_eq(o)
    }
}
impl Eq for Atom {}
impl std::hash::Hash for Atom {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        h.write_u32(self.0.hash())
    }
}
impl std::hash::Hash for PropKey {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        match self {
            PropKey::Index(i) => h.write_u32(*i),
            PropKey::Atom(a) => h.write_u32(a.0.hash()),
        }
    }
}
impl From<&str> for Atom {
    fn from(s: &str) -> Atom {
        Atom::from_js(&JsStr::from(s))
    }
}
impl fmt::Debug for Atom {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_symbol() { write!(f, "Symbol({})", self.0) } else { write!(f, "{}", self.0) }
    }
}

impl PropKey {
    pub fn from_js(s: &JsStr) -> PropKey {
        match s.as_index() {
            Some(i) => PropKey::Index(i),
            None => PropKey::Atom(Atom::from_js(s)),
        }
    }
    pub fn is_symbol(&self) -> bool {
        matches!(self, PropKey::Atom(a) if a.is_symbol())
    }
    pub fn is_string(&self) -> bool {
        !matches!(self, PropKey::Atom(a) if !a.is_string())
    }
    pub fn as_atom(&self) -> Option<&Atom> {
        match self {
            PropKey::Atom(a) => Some(a),
            _ => None,
        }
    }
    /// String form of a string or index key; description for symbols.
    pub fn to_js_str(&self) -> JsStr {
        match self {
            PropKey::Index(i) => i32::try_from(*i).map_or_else(|_| i.to_string().into(), JsStr::from),
            PropKey::Atom(a) => a.0.clone(),
        }
    }
    /// The key as a JS value: a string or a symbol.
    pub fn to_value(&self) -> crate::Value {
        match self {
            PropKey::Atom(a) if a.is_symbol() => crate::Value::Symbol(a.clone()),
            _ => crate::Value::String(self.to_js_str()),
        }
    }
}
impl From<&str> for PropKey {
    fn from(s: &str) -> PropKey {
        PropKey::from_js(&JsStr::from(s))
    }
}
impl From<Atom> for PropKey {
    fn from(a: Atom) -> PropKey {
        PropKey::Atom(a)
    }
}
impl From<u32> for PropKey {
    fn from(i: u32) -> PropKey {
        if i == u32::MAX { PropKey::from("4294967295") } else { PropKey::Index(i) }
    }
}
impl fmt::Debug for PropKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PropKey::Index(i) => write!(f, "{i}"),
            PropKey::Atom(a) => write!(f, "{a:?}"),
        }
    }
}
