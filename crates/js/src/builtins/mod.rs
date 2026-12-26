//! Built-in objects. Each module has an `init` that installs its part into the current realm.

mod array;
mod atomics;
mod bigint;
mod boolean;
mod collections;
mod date;
mod disposable;
mod error;
mod from_async;
mod function;
mod generator;
mod global;
mod intl;
mod iterator;
mod json;
mod math;
mod number;
mod object;
mod proxy;
mod regexp;
mod string;
mod symbol;
mod temporal;
mod typedarray;
mod tz;
pub use intl::default_locale;
pub use tz::set_time_zone;
mod weak;

pub(crate) use atomics::AsyncWait;
pub(crate) use collections::fast_step;
pub(crate) use string::fast_step as string_step;
pub(crate) use disposable::new_dispose_scope;
pub(crate) use generator::async_from_sync::wrap as async_from_sync;
pub(crate) use iterator::array_iterator_next;
pub(crate) use json::parse_plain as json_parse;
pub(crate) use math::pow;
pub(crate) use regexp::{RegExpStatics, new_regexp};
pub(crate) use weak::{run_finalizer, runs_finalizers};

use crate::*;

pub(crate) fn init(ctx: &mut Context) {
    // Function.prototype comes first: every function needs it.
    function::init(ctx);
    object::init(ctx);
    error::init(ctx);
    symbol::init(ctx);
    iterator::init(ctx);
    array::init(ctx);
    global::init(ctx);
    crate::promise::init(ctx);
    generator::init(ctx);
    string::init(ctx);
    number::init(ctx);
    bigint::init(ctx);
    boolean::init(ctx);
    math::init(ctx);
    date::init(ctx);
    regexp::init(ctx);
    json::init(ctx);

    collections::init(ctx);
    weak::init(ctx);
    disposable::init(ctx);
    typedarray::init(ctx);
    atomics::init(ctx);
    proxy::init(ctx);
    for name in LAZY {
        ctx.def(&ctx.global(), name, Value::Uninit, HIDDEN);
    }
}

/// Globals that few programs use. They are made when first read.
const LAZY: [&str; 2] = ["Intl", "Temporal"];
pub(crate) fn lazy_global(ctx: &mut Context, name: &PropKey) -> Value {
    lazy(ctx, if *name == PropKey::from("Intl") { I::Intl } else { I::Temporal }).into()
}
/// Makes the lazy global that `i` is or belongs to, if it is not there yet.
pub(crate) fn lazy(ctx: &mut Context, i: I) -> Object {
    let (global, create) =
        if i as usize >= I::Temporal as usize { (I::Temporal, temporal::create as fn(&mut Context) -> Object) } else { (I::Intl, intl::create as _) };
    ctx.realm.try_intr(global).unwrap_or_else(|| create(ctx))
}
