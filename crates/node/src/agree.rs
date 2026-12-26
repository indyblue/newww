//! Key agreement and RSA encryption for `crypto`: what `ring` offers only for keys it made itself,
//! or not at all. The curves of NIST are RustCrypto's.

use crate::crypto::random_fill;
use crate::util::{bytes_arg, string_arg, uint8_array};
use nw_js::{Args, Value};
use num_bigint::BigUint;
use p256::elliptic_curve::sec1::ToSec1Point;

// ---------------------------------------------------------------- X25519

/// Numbers modulo 2^255-19 in 16 limbs of 16 bits, as in TweetNaCl (public domain). Runs in the
/// same time whatever the key.
type Fe = [i64; 16];

fn carry(o: &mut Fe) {
    for i in 0..16 {
        o[i] += 1 << 16;
        let c = o[i] >> 16;
        if i < 15 {
            o[i + 1] += c - 1;
        } else {
            o[0] += 38 * (c - 1);
        }
        o[i] -= c << 16;
    }
}
/// Swaps when `b` is 1.
fn swap(p: &mut Fe, q: &mut Fe, b: i64) {
    for (p, q) in p.iter_mut().zip(q) {
        let t = -b & (*p ^ *q);
        *p ^= t;
        *q ^= t;
    }
}
fn add(a: &Fe, b: &Fe) -> Fe {
    std::array::from_fn(|i| a[i] + b[i])
}
fn sub(a: &Fe, b: &Fe) -> Fe {
    std::array::from_fn(|i| a[i] - b[i])
}
fn mul(a: &Fe, b: &Fe) -> Fe {
    let mut t = [0; 31];
    for i in 0..16 {
        for j in 0..16 {
            t[i + j] += a[i] * b[j];
        }
    }
    let mut o: Fe = std::array::from_fn(|i| t[i] + if i < 15 { 38 * t[i + 16] } else { 0 });
    carry(&mut o);
    carry(&mut o);
    o
}
fn invert(a: &Fe) -> Fe {
    let mut c = *a;
    for i in (0..254).rev() {
        c = mul(&c, &c);
        if i != 2 && i != 4 {
            c = mul(&c, a);
        }
    }
    c
}
fn pack(mut t: Fe) -> [u8; 32] {
    for _ in 0..3 {
        carry(&mut t);
    }
    for _ in 0..2 {
        let mut m = [0; 16];
        m[0] = t[0] - 0xFFED;
        for i in 1..15 {
            m[i] = t[i] - 0xFFFF - ((m[i - 1] >> 16) & 1);
            m[i - 1] &= 0xFFFF;
        }
        m[15] = t[15] - 0x7FFF - ((m[14] >> 16) & 1);
        let b = (m[15] >> 16) & 1;
        m[14] &= 0xFFFF;
        swap(&mut t, &mut m, 1 - b);
    }
    std::array::from_fn(|i| (t[i / 2] >> (8 * (i % 2))) as u8)
}
fn x25519(scalar: &[u8; 32], point: &[u8; 32]) -> [u8; 32] {
    let mut z = *scalar;
    z[31] = (z[31] & 127) | 64;
    z[0] &= 248;
    let mut x: Fe = std::array::from_fn(|i| point[2 * i] as i64 + ((point[2 * i + 1] as i64) << 8));
    x[15] &= 0x7FFF;
    let small = |n| {
        let mut f = [0; 16];
        f[0] = n;
        f
    };
    let a24 = [0xDB41, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let (mut a, mut b, mut c, mut d) = (small(1), x, small(0), small(1));
    for i in (0..255).rev() {
        let r = ((z[i >> 3] >> (i & 7)) & 1) as i64;
        swap(&mut a, &mut b, r);
        swap(&mut c, &mut d, r);
        let mut e = add(&a, &c);
        a = sub(&a, &c);
        c = add(&b, &d);
        b = sub(&b, &d);
        d = mul(&e, &e);
        let f = mul(&a, &a);
        a = mul(&c, &a);
        c = mul(&b, &e);
        e = add(&a, &c);
        a = sub(&a, &c);
        b = mul(&a, &a);
        c = sub(&d, &f);
        a = mul(&c, &a24);
        a = add(&a, &d);
        c = mul(&c, &a);
        a = mul(&d, &f);
        d = mul(&b, &x);
        b = mul(&e, &e);
        swap(&mut a, &mut b, r);
        swap(&mut c, &mut d, r);
    }
    pack(mul(&a, &invert(&c)))
}
const BASE: [u8; 32] = {
    let mut b = [0; 32];
    b[0] = 9;
    b
};

/// Public key of a private one; None if that is not valid. EC points are uncompressed.
fn public(curve: &str, private: &[u8]) -> Option<Vec<u8>> {
    Some(match curve {
        "X25519" => x25519(private.try_into().ok()?, &BASE).to_vec(),
        "P-256" => p256::SecretKey::from_slice(private).ok()?.public_key().to_sec1_point(false).as_bytes().to_vec(),
        "P-384" => p384::SecretKey::from_slice(private).ok()?.public_key().to_sec1_point(false).as_bytes().to_vec(),
        _ => return None,
    })
}
/// The point uncompressed, if it is on the curve.
fn point(curve: &str, public: &[u8]) -> Option<Vec<u8>> {
    Some(match curve {
        "P-256" => p256::PublicKey::from_sec1_bytes(public).ok()?.to_sec1_point(false).as_bytes().to_vec(),
        "P-384" => p384::PublicKey::from_sec1_bytes(public).ok()?.to_sec1_point(false).as_bytes().to_vec(),
        _ => return None,
    })
}
/// The shared secret; None for keys that are not valid.
fn agree(curve: &str, private: &[u8], public: &[u8]) -> Option<Vec<u8>> {
    Some(match curve {
        "X25519" => {
            let s = x25519(private.try_into().ok()?, public.try_into().ok()?);
            // The other side sent a point of small order.
            if s == [0; 32] {
                return None;
            }
            s.to_vec()
        }
        "P-256" => {
            let (k, p) = (p256::SecretKey::from_slice(private).ok()?, p256::PublicKey::from_sec1_bytes(public).ok()?);
            p256::ecdh::diffie_hellman(k.to_nonzero_scalar(), p.as_affine()).raw_secret_bytes().to_vec()
        }
        "P-384" => {
            let (k, p) = (p384::SecretKey::from_slice(private).ok()?, p384::PublicKey::from_sec1_bytes(public).ok()?);
            p384::ecdh::diffie_hellman(k.to_nonzero_scalar(), p.as_affine()).raw_secret_bytes().to_vec()
        }
        _ => return None,
    })
}

// ---------------------------------------------------------------- RSA

fn fixed(n: &BigUint, size: usize) -> Vec<u8> {
    let b = n.to_bytes_be();
    let mut out = vec![0; size.saturating_sub(b.len())];
    out.extend(b);
    out
}
fn random_below(n: &BigUint) -> BigUint {
    let mut b = vec![0; n.bits().div_ceil(8) as usize + 8];
    random_fill(&mut b);
    BigUint::from_bytes_be(&b) % n
}
/// `c^d mod n`. The number is multiplied by a random one before and divided after, so that the time
/// says nothing about it.
fn private_power(c: &BigUint, n: &BigUint, e: &BigUint, d: &BigUint) -> Option<BigUint> {
    let (r, inverse) = loop {
        let r = random_below(n);
        if let Some(i) = r.modinv(n) {
            break (r, i);
        }
    };
    let m = (c * r.modpow(e, n) % n).modpow(d, n);
    // A fault in the calculation must not get out.
    let m = m * inverse % n;
    (m.modpow(e, n) == *c).then_some(m)
}

pub const FUNCTIONS: &[(&str, u32, nw_js::function::NativeFn)] = &[
    // (curve, private key) -> public key, or null
    ("ecPublic", 2, |ctx, _, args| {
        let (curve, k) = (string_arg(ctx, args.at(0))?, bytes_arg(ctx, args.at(1))?);
        Ok(public(&curve, &k).map_or(Value::Null, |b| uint8_array(ctx, b)))
    }),
    // (curve, point) -> uncompressed point, or null
    ("ecPoint", 2, |ctx, _, args| {
        let (curve, k) = (string_arg(ctx, args.at(0))?, bytes_arg(ctx, args.at(1))?);
        Ok(point(&curve, &k).map_or(Value::Null, |b| uint8_array(ctx, b)))
    }),
    // (curve, private key, public key) -> secret, or null
    ("agree", 3, |ctx, _, args| {
        let curve = string_arg(ctx, args.at(0))?;
        let (k, p) = (bytes_arg(ctx, args.at(1))?, bytes_arg(ctx, args.at(2))?);
        Ok(agree(&curve, &k, &p).map_or(Value::Null, |b| uint8_array(ctx, b)))
    }),
    // (number, n, e, d | undefined): `number^e`, or `number^d` with a private key. Null if it is too large.
    ("rsaPower", 4, |ctx, _, args| {
        let mut numbers = Vec::new();
        for a in args {
            if !a.is_nullish() {
                numbers.push(BigUint::from_bytes_be(&bytes_arg(ctx, a)?));
            }
        }
        let [x, n, e, d @ ..] = numbers.as_slice() else { return Ok(Value::Null) };
        if x >= n || n.bits() < 512 {
            return Ok(Value::Null);
        }
        let out = match d.first() {
            None => Some(x.modpow(e, n)),
            Some(d) => private_power(x, n, e, d),
        };
        Ok(out.map_or(Value::Null, |m| uint8_array(ctx, fixed(&m, n.bits().div_ceil(8) as usize))))
    }),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> [u8; 32] {
        std::array::from_fn(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap())
    }
    /// From RFC 7748, the public key from OpenSSL.
    #[test]
    fn x25519_vectors() {
        let k = hex("a546e36bf0527c9d3b16154b82465edd62144c0ac1fc5a18506a2244ba449ac4");
        let u = hex("e6db6867583030db3594c1a424b15f7c726624ec26b3353b10a903a6d0ab1c4c");
        assert_eq!(x25519(&k, &u), hex("c3da55379de9c6908e94ea4df28d084f32eccf03491c71f754b4075577a28552"));
        let a = hex("77076d0a7318a57d3c16c17251b26645df4c2f92ebc0992ac177fba51db92c2a");
        assert_eq!(x25519(&a, &BASE), hex("f8a9535a2d2ff605e8e144d54f4ef5c62313a2055dbb21fddd3fd9c299eb015d"));
    }
}
