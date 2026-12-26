//! Atomics. Shared memory is behind a lock (see `typed.rs`), which makes every operation here
//! sequentially consistent.

use super::typedarray::validate;
use crate::convert::{bigint_to_u64, f64_to_i32};
use crate::typed::{ElemType, SharedMem, ViewData};
use crate::*;
use std::collections::HashMap;
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------- validation

/// ValidateIntegerTypedArray.
fn integer_array<'a>(ctx: &mut Context, v: &'a Value, waitable: bool, write: bool) -> JsResult<(&'a ViewData, usize)> {
    let (t, len) = validate(ctx, v, write)?;
    let ok = match t.ty {
        ElemType::I32 | ElemType::I64 => true,
        ElemType::U8C | ElemType::F16 | ElemType::F32 | ElemType::F64 => false,
        _ => !waitable,
    };
    if !ok {
        return Err(ctx.type_error(&format!("Atomics operation is not possible on {}", t.ty.name())));
    }
    Ok((t, len))
}
/// ValidateAtomicAccess.
fn access(ctx: &mut Context, len: usize, index: &Value) -> JsResult<usize> {
    let i = ctx.to_index(index)?;
    if i >= len as f64 {
        return Err(ctx.range_error("Atomics index out of range"));
    }
    Ok(i as usize)
}
/// RevalidateAtomicAccess: converting arguments may have resized or detached the buffer.
fn revalidate(ctx: &mut Context, t: &ViewData, i: usize) -> JsResult<()> {
    match t.len() {
        None => Err(ctx.type_error("typed array is detached or out of bounds")),
        Some(n) if i >= n => Err(ctx.range_error("Atomics index out of range")),
        _ => Ok(()),
    }
}
fn operand(ctx: &mut Context, ty: ElemType, v: &Value) -> JsResult<Value> {
    Ok(if ty.is_bigint() { Value::BigInt(ctx.to_bigint(v)?) } else { Value::num(ctx.to_integer(v)?) })
}

/// Raw bits of an element, zero-extended.
type Bits = u64;
fn bits(b: &[u8]) -> Bits {
    let mut a = [0u8; 8];
    a[..b.len()].copy_from_slice(b);
    u64::from_le_bytes(a)
}
/// Replaces an element with `f(old)` in one step and returns the old value.
fn modify(t: &ViewData, i: usize, f: impl FnOnce(Bits) -> Bits) -> Value {
    let s = t.ty.size();
    t.with_bytes_mut(|b| {
        let Some(c) = b.get_mut(i * s..(i + 1) * s) else { return Value::Undefined };
        let old = t.ty.read(c);
        let new = f(bits(c));
        c.copy_from_slice(&new.to_le_bytes()[..s]);
        old
    })
}

// ---------------------------------------------------------------- operations

/// AtomicReadModifyWrite.
fn rmw(ctx: &mut Context, args: &[Value], op: fn(Bits, Bits) -> Bits) -> JsResult<Value> {
    let (t, len) = integer_array(ctx, args.at(0), false, true)?;
    let i = access(ctx, len, args.at(1))?;
    let v = operand(ctx, t.ty, args.at(2))?;
    revalidate(ctx, t, i)?;
    let v = bits(&t.ty.write(&v));
    Ok(modify(t, i, |old| op(old, v)))
}
fn compare_exchange(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let (t, len) = integer_array(ctx, args.at(0), false, true)?;
    let i = access(ctx, len, args.at(1))?;
    let expected = operand(ctx, t.ty, args.at(2))?;
    let new = operand(ctx, t.ty, args.at(3))?;
    revalidate(ctx, t, i)?;
    let s = t.ty.size();
    let expected = bits(&t.ty.write(&expected)[..s]);
    let new = bits(&t.ty.write(&new));
    Ok(modify(t, i, |old| if old == expected { new } else { old }))
}
fn load(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let (t, len) = integer_array(ctx, args.at(0), false, false)?;
    let i = access(ctx, len, args.at(1))?;
    revalidate(ctx, t, i)?;
    Ok(t.get(i).unwrap_or_default())
}
fn store(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let (t, len) = integer_array(ctx, args.at(0), false, true)?;
    let i = access(ctx, len, args.at(1))?;
    let v = operand(ctx, t.ty, args.at(2))?;
    revalidate(ctx, t, i)?;
    t.set(i, &v);
    Ok(v)
}
fn is_lock_free(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let n = ctx.to_integer(args.at(0))?;
    Ok([1.0, 2.0, 4.0, 8.0].contains(&n).into())
}
fn pause(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    match args.at(0) {
        Value::Undefined | Value::Int(_) => {}
        Value::Float(f) if f.get().is_finite() && f.get().fract() == 0.0 => {}
        _ => return Err(ctx.type_error("Atomics.pause needs an integral number")),
    }
    std::hint::spin_loop();
    Ok(Value::Undefined)
}

// ---------------------------------------------------------------- wait and notify

struct Waiter {
    /// Memory block and byte index waited on. Holding the block keeps its address unique.
    mem: Arc<SharedMem>,
    at: usize,
    woken: Mutex<bool>,
    wake: Condvar,
}
impl Waiter {
    fn is_on(&self, mem: &Arc<SharedMem>, at: usize) -> bool {
        self.at == at && Arc::ptr_eq(&self.mem, mem)
    }
    fn is_woken(&self) -> bool {
        *lock(&self.woken)
    }
}

/// Waiters of the whole process in arrival order, by byte index. The lock is the spec's
/// critical section: comparing the value and starting to wait happen under it.
static WAITERS: LazyLock<Mutex<HashMap<usize, Vec<Arc<Waiter>>>>> = LazyLock::new(Mutex::default);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Stops waiting. False if a notification came first.
fn leave(w: &Arc<Waiter>) -> bool {
    let mut all = lock(&WAITERS);
    let Some(list) = all.get_mut(&w.at) else { return false };
    let before = list.len();
    list.retain(|x| !Arc::ptr_eq(x, w));
    let left = list.len() != before;
    if list.is_empty() {
        all.remove(&w.at);
    }
    left
}

/// A pending `Atomics.waitAsync`. Leaves the queue when dropped with its context.
pub(crate) struct AsyncWait {
    waiter: Arc<Waiter>,
    deadline: Option<Instant>,
    promise: Object,
}
impl Drop for AsyncWait {
    fn drop(&mut self) {
        leave(&self.waiter);
    }
}

impl Context {
    /// True while `Atomics.waitAsync` promises are pending. [`Context::run_jobs`] settles them
    /// once notified or timed out, so an event loop has to call it regularly while this holds.
    pub fn has_async_waits(&self) -> bool {
        !self.async_waits.is_empty()
    }
    /// Settles the async waits that are due.
    #[cold]
    pub(crate) fn poll_async_waits(&mut self) {
        let now = Instant::now();
        let mut i = 0;
        while let Some(w) = self.async_waits.get(i) {
            let timed_out = w.deadline.is_some_and(|d| d <= now);
            let result = if w.waiter.is_woken() || (timed_out && !leave(&w.waiter)) {
                "ok"
            } else if timed_out {
                "timed-out"
            } else {
                i += 1;
                continue;
            };
            let w = self.async_waits.remove(i);
            self.resolve_promise(&w.promise, result.into());
        }
    }
}

/// DoWait.
fn do_wait(ctx: &mut Context, args: &[Value], is_async: bool) -> JsResult<Value> {
    let (t, len) = integer_array(ctx, args.at(0), true, false)?;
    let Some(mem) = t.buf().shared_mem() else {
        return Err(ctx.type_error("Atomics.wait needs a SharedArrayBuffer"));
    };
    let i = access(ctx, len, args.at(1))?;
    let expected = if t.ty.is_bigint() {
        bigint_to_u64(&*ctx.to_bigint(args.at(2))?)
    } else {
        f64_to_i32(ctx.to_number(args.at(2))?) as u32 as u64
    };
    let timeout = ctx.to_number(args.at(3))?;
    let timeout = if timeout.is_nan() { f64::INFINITY } else { timeout.max(0.0) };
    if !is_async && !ctx.can_block {
        return Err(ctx.type_error("Atomics.wait cannot be called in this context"));
    }
    // Absurdly long timeouts count as none.
    let deadline = Duration::try_from_secs_f64(timeout / 1000.0).ok().and_then(|d| Instant::now().checked_add(d));

    let s = t.ty.size();
    let mut all = lock(&WAITERS);
    let now = t.with_bytes(|b| b.get(i * s..(i + 1) * s).map(bits));
    let early = if now != Some(expected) {
        Some("not-equal")
    } else if is_async && timeout == 0.0 {
        Some("timed-out")
    } else {
        None
    };
    if let Some(r) = early {
        drop(all);
        return Ok(if is_async { async_result(ctx, false, r.into()) } else { r.into() });
    }
    let waiter = Arc::new(Waiter {
        mem: mem.clone(),
        at: t.offset + i * s,
        woken: Mutex::new(false),
        wake: Condvar::new(),
    });
    all.entry(waiter.at).or_default().push(waiter.clone());
    drop(all);

    if is_async {
        let promise = ctx.new_promise();
        ctx.async_waits.push(AsyncWait { waiter, deadline, promise: promise.clone() });
        return Ok(async_result(ctx, true, promise.into()));
    }
    loop {
        // Wake up now and then so that the embedder can interrupt.
        let slice = Duration::from_millis(20);
        let left = deadline.map(|d| d.saturating_duration_since(Instant::now()));
        let woken = lock(&waiter.woken);
        if *woken {
            return Ok("ok".into());
        }
        if left.is_some_and(|l| l.is_zero()) {
            drop(woken);
            return Ok(if leave(&waiter) { "timed-out" } else { "ok" }.into());
        }
        let nap = left.map_or(slice, |l| l.min(slice));
        let guard = waiter.wake.wait_timeout(woken, nap).unwrap_or_else(PoisonError::into_inner);
        drop(guard);
        if let Err(e) = ctx.poll_interrupt() {
            leave(&waiter);
            return Err(e);
        }
    }
}
/// `{ async, value }`
fn async_result(ctx: &mut Context, is_async: bool, value: Value) -> Value {
    let r = ctx.new_object();
    ctx.def(&r, K::async_, is_async, ALL);
    ctx.def(&r, K::value, value, ALL);
    r.into()
}

fn notify(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let (t, len) = integer_array(ctx, args.at(0), true, false)?;
    let i = access(ctx, len, args.at(1))?;
    let count = match args.at(2) {
        Value::Undefined => f64::INFINITY,
        v => ctx.to_integer(v)?.max(0.0),
    };
    let Some(mem) = t.buf().shared_mem() else { return Ok(Value::int(0)) };
    let at = t.offset + i * t.ty.size();
    let mut n = 0usize;
    let mut all = lock(&WAITERS);
    if let Some(list) = all.get_mut(&at) {
        list.retain(|w| {
            if n as f64 >= count || !w.is_on(mem, at) {
                return true;
            }
            n += 1;
            *lock(&w.woken) = true;
            w.wake.notify_all();
            false
        });
        if list.is_empty() {
            all.remove(&at);
        }
    }
    Ok(n.into())
}

pub(crate) fn init(ctx: &mut Context) {
    let a = ctx.new_object();
    ctx.methods(
        &a,
        &[
            ("add", 3, |ctx, _, args| rmw(ctx, args, u64::wrapping_add)),
            ("and", 3, |ctx, _, args| rmw(ctx, args, |a, b| a & b)),
            ("compareExchange", 4, compare_exchange),
            ("exchange", 3, |ctx, _, args| rmw(ctx, args, |_, b| b)),
            ("isLockFree", 1, is_lock_free),
            ("load", 2, load),
            ("notify", 3, notify),
            ("or", 3, |ctx, _, args| rmw(ctx, args, |a, b| a | b)),
            ("pause", 0, pause),
            ("store", 3, store),
            ("sub", 3, |ctx, _, args| rmw(ctx, args, u64::wrapping_sub)),
            ("wait", 4, |ctx, _, args| do_wait(ctx, args, false)),
            ("waitAsync", 4, |ctx, _, args| do_wait(ctx, args, true)),
            ("xor", 3, |ctx, _, args| rmw(ctx, args, |a, b| a ^ b)),
        ],
    );
    ctx.def(&a, Sym::ToStringTag, "Atomics", CONFIG);
    ctx.def(&ctx.global(), "Atomics", a, HIDDEN);
}
