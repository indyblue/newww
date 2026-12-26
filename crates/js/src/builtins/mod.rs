//! Built-in objects. Each module has an `init` that installs its part into the current realm.

mod array;
mod atomics;
mod bigint;
mod collections;
mod date;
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
mod typedarray;
mod tz;
mod weak;

pub(crate) use iterator::array_iterator_next;
pub(crate) use regexp::{RegExpStatics, new_regexp};
pub(crate) use weak::run_finalizer;

use crate::context::Context;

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
    math::init(ctx);
    date::init(ctx);
    regexp::init(ctx);
    json::init(ctx);
    intl::init(ctx);
    collections::init(ctx);
    weak::init(ctx);
    typedarray::init(ctx);
    atomics::init(ctx);
    proxy::init(ctx);
}
