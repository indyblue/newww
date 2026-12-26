//! Shapes: the ordered (name, flags) layout shared by objects built the same way.

use crate::atom::Atom;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub const WRITABLE: u8 = 1;
pub const ENUMERABLE: u8 = 2;
pub const CONFIGURABLE: u8 = 4;
/// The slot holds getter/setter functions.
pub const ACCESSOR: u8 = 8;
/// Plain assignment: writable, enumerable, configurable.
pub const ALL: u8 = 7;
/// Built-in methods: writable, configurable.
pub const HIDDEN: u8 = 5;
/// `name` and `length` of functions: configurable only.
pub const CONFIG: u8 = 4;

const LINEAR_MAX: usize = 8;
const DICT_MIN: usize = 64;
const NONE: u32 = u32::MAX;

pub(crate) struct Shape {
    /// Identifies this exact layout. Dictionaries take a new id whenever they change.
    pub id: Cell<u64>,
    /// Owned by one object and changed in place.
    dict: bool,
    /// None marks a deleted entry (dictionaries only).
    pub props: Vec<Option<(Atom, u8)>>,
    /// Open-addressed index into `props`, when there are more than `LINEAR_MAX`.
    table: Vec<u32>,
    dead: usize,
    /// Id for which no property was found to be visible to `for-in`.
    hidden: Cell<u64>,
    transitions: RefCell<Vec<(Atom, u8, Rc<Shape>)>>,
}

thread_local! {
    static NEXT_ID: Cell<u64> = const { Cell::new(1) };
    static ROOT: Rc<Shape> = Rc::new(Shape::empty(false));
    static COUNT: Cell<usize> = const { Cell::new(0) };
}

fn next_id() -> u64 {
    NEXT_ID.with(|n| n.replace(n.get() + 1))
}

impl Shape {
    fn empty(dict: bool) -> Shape {
        Shape {
            id: Cell::new(next_id()),
            dict,
            props: Vec::new(),
            table: Vec::new(),
            dead: 0,
            hidden: Cell::new(0),
            transitions: RefCell::new(Vec::new()),
        }
    }

    pub fn root() -> Rc<Shape> {
        ROOT.with(|r| r.clone())
    }

    #[inline]
    pub fn find(&self, a: &Atom) -> Option<usize> {
        if self.table.is_empty() {
            return self.props.iter().position(|p| matches!(p, Some((b, _)) if b.ptr_eq(a)));
        }
        let mask = self.table.len() - 1;
        let mut i = a.hash() as usize & mask;
        loop {
            let e = self.table[i];
            if e == NONE {
                return None;
            }
            if let Some((b, _)) = &self.props[e as usize]
                && b.ptr_eq(a)
            {
                return Some(e as usize);
            }
            i = (i + 1) & mask;
        }
    }

    /// Whether `for-in` would visit a property.
    pub fn any_enumerable(&self) -> bool {
        let id = self.id.get();
        if self.hidden.get() != id {
            if self.props.iter().flatten().any(|(a, f)| f & ENUMERABLE != 0 && a.is_string()) {
                return true;
            }
            self.hidden.set(id);
        }
        false
    }

    /// Whether this layout belongs to one object, which edits it in place.
    pub fn is_dict(&self) -> bool {
        self.dict
    }

    #[inline]
    pub fn flags(&self, i: usize) -> u8 {
        self.props[i].as_ref().map_or(0, |p| p.1)
    }

    fn index(&mut self, i: usize) {
        if self.props.len() <= LINEAR_MAX {
            return;
        }
        if self.table.len() < self.props.len() * 2 {
            let cap = (self.props.len() * 4).next_power_of_two();
            self.table = vec![NONE; cap];
            for i in 0..self.props.len() {
                self.insert_index(i);
            }
        } else {
            self.insert_index(i);
        }
    }

    fn insert_index(&mut self, i: usize) {
        if let Some((a, _)) = &self.props[i] {
            let mask = self.table.len() - 1;
            let mut at = a.hash() as usize & mask;
            while self.table[at] != NONE {
                at = (at + 1) & mask;
            }
            self.table[at] = i as u32;
        }
    }

    fn copy(&self, dict: bool) -> Shape {
        Shape {
            id: Cell::new(next_id()),
            dict,
            props: self.props.clone(),
            table: self.table.clone(),
            dead: self.dead,
            hidden: Cell::new(0),
            transitions: RefCell::new(Vec::new()),
        }
    }

    /// Layout after adding a property at the end.
    pub fn add(this: &mut Rc<Shape>, a: &Atom, flags: u8) {
        if this.dict {
            Shape::edit(this, |s| {
                s.props.push(Some((a.clone(), flags)));
                s.index(s.props.len() - 1);
            });
            return;
        }
        let hit = this
            .transitions
            .borrow()
            .iter()
            .find(|t| t.1 == flags && t.0.ptr_eq(a))
            .map(|t| t.2.clone());
        if let Some(next) = hit {
            *this = next;
            return;
        }
        // A shape with very many children is being used as a map.
        let dict = this.props.len() >= DICT_MIN || this.transitions.borrow().len() >= 512;
        let mut s = this.copy(dict);
        s.props.push(Some((a.clone(), flags)));
        s.index(s.props.len() - 1);
        let s = Rc::new(s);
        if !dict {
            COUNT.with(|c| c.set(c.get() + 1));
            this.transitions.borrow_mut().push((a.clone(), flags, s.clone()));
        }
        *this = s;
    }

    /// Changes a layout in place, making it a private dictionary first if it is shared.
    fn edit(this: &mut Rc<Shape>, f: impl FnOnce(&mut Shape)) {
        if !this.dict || Rc::strong_count(this) > 1 {
            *this = Rc::new(this.copy(true));
        }
        if let Some(s) = Rc::get_mut(this) {
            f(s);
            s.id.set(next_id());
        }
    }

    pub fn set_flags(this: &mut Rc<Shape>, i: usize, flags: u8) {
        if this.flags(i) != flags {
            Shape::edit(this, |s| {
                if let Some(p) = &mut s.props[i] {
                    p.1 = flags;
                }
            });
        }
    }

    /// Marks entry `i` deleted. Returns true when the caller should call [`Shape::compact`].
    pub fn remove(this: &mut Rc<Shape>, i: usize) -> bool {
        Shape::edit(this, |s| {
            s.props[i] = None;
            s.dead += 1;
        });
        this.dead > 8 && this.dead * 2 > this.props.len()
    }

    /// Drops deleted entries. The caller must drop the matching slots.
    pub fn compact(this: &mut Rc<Shape>) {
        Shape::edit(this, |s| {
            s.props.retain(|p| p.is_some());
            s.dead = 0;
            s.table = Vec::new();
            if s.props.len() > LINEAR_MAX {
                s.index(0);
            }
        });
    }
}

/// Forgets unused transitions once there are many of them.
pub(crate) fn sweep_shapes() {
    fn sweep(s: &Shape, n: &mut usize) {
        s.transitions.borrow_mut().retain(|t| {
            sweep(&t.2, n);
            let keep = Rc::strong_count(&t.2) > 1 || !t.2.transitions.borrow().is_empty();
            *n += keep as usize;
            keep
        });
    }
    COUNT.with(|c| {
        if c.get() > 4096 {
            let mut n = 0;
            ROOT.with(|r| sweep(r, &mut n));
            c.set(n / 2);
        }
    });
}
