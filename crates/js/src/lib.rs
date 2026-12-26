//! A JavaScript engine in safe Rust, following the design of QuickJS by Fabrice Bellard and
//! Charlie Gordon (MIT license, see `LICENSE-QUICKJS`).
//!
//! Start with [`Context::new`], then [`Context::eval`] or [`Context::eval_module`], and call
//! [`Context::run_jobs`] to run promise reactions.

pub mod atom;
pub mod builtins;
mod bytecode;
mod cold;
mod compiler;
pub mod context;
pub mod convert;
pub mod debug;
mod error;
mod eval;
pub mod function;
mod generator;
pub mod heap;
mod ic;
mod interp;
pub mod iter;
mod lower;
pub mod module;
pub mod object;
mod ops;
pub mod promise;
mod props;
mod proxy;
pub mod shape;
pub mod string;
pub mod typed;
pub mod value;

pub use bytecode::{ScopeKind, Source};
pub use builtins::{default_locale, set_time_zone};
pub use atom::{Atom, PropKey};
pub use context::{Context, I, K, Realm, RejectionEvent, Sym, ToKey};
pub use object::{Desc, Exotic, Host, Kind, Object, Prop, Slot};
pub use shape::{ALL, CONFIG, CONFIGURABLE, ENUMERABLE, HIDDEN, WRITABLE};
pub use string::{Flat, JsStr, StrBuilder};
pub use value::{Args, JsResult, Value};
