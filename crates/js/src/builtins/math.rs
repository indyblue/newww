//! Math.

use crate::typed::{f16_to_f64, f64_to_f16};
use crate::*;
use std::cell::Cell;
use std::hash::{BuildHasher, Hasher};

pub(crate) fn init(ctx: &mut Context) {
    use std::f64::consts as c;
    let math = ctx.new_object();
    ctx.def(&ctx.global(), "Math", &math, HIDDEN);
    ctx.def(&math, Sym::ToStringTag, "Math", CONFIG);
    for (name, v) in [
        ("E", c::E),
        ("LN10", c::LN_10),
        ("LN2", c::LN_2),
        ("LOG10E", c::LOG10_E),
        ("LOG2E", c::LOG2_E),
        ("PI", c::PI),
        ("SQRT1_2", c::FRAC_1_SQRT_2),
        ("SQRT2", c::SQRT_2),
    ] {
        ctx.def(&math, name, v, 0);
    }
    macro_rules! unary {
        ($($name:literal => $f:expr),* $(,)?) => {
            $(ctx.method(&math, $name, 1, |ctx, _, args| {
                let f: fn(f64) -> f64 = $f;
                Ok(Value::num(f(ctx.to_number(args.at(0))?)))
            });)*
        };
    }
    unary! {
        "acos" => f64::acos,
        "acosh" => f64::acosh,
        "asin" => f64::asin,
        "asinh" => asinh,
        "atan" => f64::atan,
        "atanh" => atanh,
        "cbrt" => f64::cbrt,
        "cos" => f64::cos,
        "cosh" => f64::cosh,
        "exp" => f64::exp,
        "expm1" => f64::exp_m1,
        "fround" => |n| n as f32 as f64,
        "f16round" => |n| f16_to_f64(f64_to_f16(n)),
        "log" => f64::ln,
        "log10" => f64::log10,
        "log1p" => f64::ln_1p,
        "log2" => f64::log2,
        "round" => round,
        "sign" => |n| if n == 0.0 || n.is_nan() { n } else { n.signum() },
        "sin" => f64::sin,
        "sinh" => f64::sinh,
        "sqrt" => f64::sqrt,
        "tan" => f64::tan,
        "tanh" => f64::tanh,
        "trunc" => f64::trunc,
    }
    ctx.methods(
        &math,
        &[
            ("abs", 1, |c, _, a| match a.at(0) {
                Value::Int(i) if *i > i32::MIN as i64 => Ok(Value::Int(i.abs())),
                v => Ok(Value::num(c.to_number(v)?.abs())),
            }),
            ("ceil", 1, |c, _, a| match a.at(0) {
                v @ Value::Int(_) => Ok(v.clone()),
                v => Ok(Value::num(c.to_number(v)?.ceil())),
            }),
            ("floor", 1, |c, _, a| match a.at(0) {
                v @ Value::Int(_) => Ok(v.clone()),
                v => Ok(Value::num(c.to_number(v)?.floor())),
            }),
            ("atan2", 2, |c, _, a| Ok(Value::num(c.to_number(a.at(0))?.atan2(c.to_number(a.at(1))?)))),
            ("clz32", 1, |c, _, a| Ok(c.to_u32(a.at(0))?.leading_zeros().into())),
            ("hypot", 2, hypot),
            ("imul", 2, |c, _, a| Ok(c.to_i32(a.at(0))?.wrapping_mul(c.to_i32(a.at(1))?).into())),
            ("max", 2, |c, _, a| extreme(c, a, f64::NEG_INFINITY, |x, y| x > y || (x == 0.0 && y == 0.0 && y.is_sign_negative()))),
            ("min", 2, |c, _, a| extreme(c, a, f64::INFINITY, |x, y| x < y || (x == 0.0 && y == 0.0 && x.is_sign_negative()))),
            ("pow", 2, |c, _, a| Ok(Value::num(pow(c.to_number(a.at(0))?, c.to_number(a.at(1))?)))),
            ("random", 0, |_, _, _| Ok(Value::float(random()))),
            ("sumPrecise", 1, sum_precise),
        ],
    );
}

/// Number::exponentiate. Unlike C, `(±1) ** ±Infinity` and `1 ** NaN` are NaN.
pub(crate) fn pow(a: f64, b: f64) -> f64 {
    if b.is_nan() || (a.abs() == 1.0 && b.is_infinite()) { f64::NAN } else { a.powf(b) }
}

fn round(n: f64) -> f64 {
    if n.fract() == 0.0 || !n.is_finite() {
        return n;
    }
    let f = n.floor();
    let r = if n - f >= 0.5 { f + 1.0 } else { f };
    r.copysign(n)
}

/// The standard library's version loses precision for small arguments and drops the sign of
/// negative zero on some platforms.
fn atanh(n: f64) -> f64 {
    // `f64::atanh` loses digits near -1.
    n.abs().atanh().copysign(n)
}
fn asinh(n: f64) -> f64 {
    if n == 0.0 || !n.is_finite() {
        return n;
    }
    let a = n.abs();
    let r = if a > 268435456.0 {
        a.ln() + std::f64::consts::LN_2
    } else {
        (a + a * a / (1.0 + (a * a + 1.0).sqrt())).ln_1p()
    };
    r.copysign(n)
}

/// max and min: every argument is converted, even after a NaN.
fn extreme(ctx: &mut Context, args: &[Value], start: f64, better: fn(f64, f64) -> bool) -> JsResult<Value> {
    if let [Value::Int(a), Value::Int(b)] = args {
        return Ok(Value::Int(if better(*a as f64, *b as f64) { *a } else { *b }));
    }
    let mut r = start;
    for v in args {
        let n = ctx.to_number(v)?;
        if n.is_nan() || better(n, r) {
            // Comparisons with NaN are false, so it sticks.
            r = n;
        }
    }
    Ok(Value::num(r))
}

fn hypot(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let mut ns = Vec::with_capacity(args.len());
    for v in args {
        ns.push(ctx.to_number(v)?.abs());
    }
    if ns.contains(&f64::INFINITY) {
        return Ok(f64::INFINITY.into());
    }
    if let [a, b] = ns[..] {
        return Ok(a.hypot(b).into());
    }
    let max = ns.iter().copied().fold(0.0, |a: f64, b| if b.is_nan() || a.is_nan() { f64::NAN } else { a.max(b) });
    if max == 0.0 || max.is_nan() {
        return Ok(max.into());
    }
    // Kahan summation of scaled squares.
    let (mut sum, mut carry) = (0.0, 0.0);
    for n in ns {
        let r = n / max;
        let y = r * r - carry;
        let t = sum + y;
        carry = (t - sum) - y;
        sum = t;
    }
    Ok((sum.sqrt() * max).into())
}

fn random() -> f64 {
    thread_local! {
        static STATE: Cell<u64> = Cell::new({
            // The standard library seeds its hasher from the operating system.
            let mut h = std::hash::RandomState::new().build_hasher();
            h.write_u8(0);
            h.finish() | 1
        });
    }
    // xorshift64*
    let mut x = STATE.get();
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    STATE.set(x);
    (x.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 / (1u64 << 53) as f64
}

/// Exact sum of doubles: a fixed-point number in units of 2^-1074, in 32-bit limbs that are
/// normalized only now and then.
struct ExactSum {
    limbs: [i64; 70],
    pending: u32,
}

impl ExactSum {
    fn add(&mut self, n: f64) {
        let bits = n.to_bits();
        let e = ((bits >> 52) & 0x7FF) as usize;
        let frac = bits & ((1 << 52) - 1);
        let (m, shift) = if e == 0 { (frac, 0) } else { (frac | 1 << 52, e - 1) };
        let wide = (m as u128) << (shift % 32);
        for i in 0..3 {
            let part = (wide >> (32 * i)) as u32 as i64;
            self.limbs[shift / 32 + i] += if n < 0.0 { -part } else { part };
        }
        self.pending += 1;
        if self.pending == 1 << 30 {
            self.carry();
        }
    }
    /// Brings every limb but the last into 0..2^32.
    fn carry(&mut self) {
        self.pending = 0;
        for i in 0..self.limbs.len() - 1 {
            let c = self.limbs[i] >> 32;
            self.limbs[i] -= c << 32;
            self.limbs[i + 1] += c;
        }
    }
    fn finish(mut self) -> f64 {
        self.carry();
        let negative = self.limbs[self.limbs.len() - 1] < 0;
        if negative {
            self.limbs.iter_mut().for_each(|l| *l = -*l);
            self.carry();
        }
        let bit = |i: usize| self.limbs[i / 32] >> (i % 32) & 1 == 1;
        let Some(top) = (0..self.limbs.len()).rev().find(|&i| self.limbs[i] != 0) else { return 0.0 };
        let high = top * 32 + self.limbs[top].ilog2() as usize;
        // Keep 53 bits, or fewer for subnormals; round to even.
        let low = high.saturating_sub(52);
        let mut m = (low..=high).rev().fold(0u64, |m, i| m << 1 | bit(i) as u64);
        if low > 0 && bit(low - 1) && (m & 1 == 1 || (0..low - 1).any(bit)) {
            m += 1;
        }
        // Adding the mantissa to the exponent field carries correctly, up to infinity.
        let r = if low > 2045 {
            f64::INFINITY
        } else {
            f64::from_bits(((low as u64) << 52) + m)
        };
        if negative { -r } else { r }
    }
}

fn sum_precise(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let items = args.at(0);
    if items.is_nullish() {
        return Err(ctx.type_error("Math.sumPrecise requires an iterable"));
    }
    let mut sum = ExactSum { limbs: [0; 70], pending: 0 };
    // Sum of the non-finite values, if any; and whether everything was -0.
    let mut special = 0.0;
    let mut minus_zero = true;
    ctx.for_each_of(items, |ctx, v| {
        let Some(n) = v.as_f64() else {
            return Err(ctx.type_error("Math.sumPrecise requires numbers"));
        };
        if !n.is_finite() {
            special += n;
        } else {
            sum.add(n);
        }
        minus_zero &= n == 0.0 && n.is_sign_negative();
        Ok(())
    })?;
    Ok(if special != 0.0 {
        special
    } else if minus_zero {
        -0.0
    } else {
        sum.finish()
    }
    .into())
}
