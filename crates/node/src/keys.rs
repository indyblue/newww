//! Signatures and new keys for `crypto`, by `ring`. `js/internal/keys.js` does the encodings.
//! `ring` makes no RSA keys, so the primes are found here.

use crate::crypto::random_fill;
use crate::event_loop::{EventLoop, enter};
use crate::util::{bytes_arg, coded_error, string_arg, uint8_array};
use nw_js::{Args, Context, Value};
use num_bigint::BigUint;
use ring::rand::SystemRandom;
use ring::signature::{self as sig, EcdsaKeyPair, Ed25519KeyPair, KeyPair, RsaKeyPair};

fn ed25519(seed: &[u8]) -> Result<Ed25519KeyPair, String> {
    Ed25519KeyPair::from_seed_unchecked(seed).map_err(|e| e.to_string())
}

/// None for methods we do not have.
fn sign(method: &str, private: &[u8], public: &[u8], data: &[u8]) -> Result<Option<Vec<u8>>, String> {
    let rng = SystemRandom::new();
    let ecdsa = |alg| {
        let key = EcdsaKeyPair::from_private_key_and_public_key(alg, private, public, &rng).map_err(|e| e.to_string())?;
        key.sign(&rng, data).map(|s| Some(s.as_ref().to_vec())).map_err(|e| e.to_string())
    };
    let padding: &dyn sig::RsaEncoding = match method {
        "ed25519" => return Ok(Some(ed25519(private)?.sign(data).as_ref().to_vec())),
        "ecdsa-P-256-sha256" => return ecdsa(&sig::ECDSA_P256_SHA256_ASN1_SIGNING),
        "ecdsa-P-384-sha384" => return ecdsa(&sig::ECDSA_P384_SHA384_ASN1_SIGNING),
        "rsa-pkcs1-sha256" => &sig::RSA_PKCS1_SHA256,
        "rsa-pkcs1-sha384" => &sig::RSA_PKCS1_SHA384,
        "rsa-pkcs1-sha512" => &sig::RSA_PKCS1_SHA512,
        "rsa-pss-sha256" => &sig::RSA_PSS_SHA256,
        "rsa-pss-sha384" => &sig::RSA_PSS_SHA384,
        "rsa-pss-sha512" => &sig::RSA_PSS_SHA512,
        _ => return Ok(None),
    };
    let key = RsaKeyPair::from_der(private).map_err(|e| e.to_string())?;
    let mut out = vec![0; key.public().modulus_len()];
    key.sign(padding, &rng, data, &mut out).map_err(|e| e.to_string())?;
    Ok(Some(out))
}

fn verify(method: &str, public: &[u8], data: &[u8], signature: &[u8]) -> Option<bool> {
    let alg: &dyn sig::VerificationAlgorithm = match method {
        "ed25519" => &sig::ED25519,
        "ecdsa-P-256-sha256" => &sig::ECDSA_P256_SHA256_ASN1,
        "ecdsa-P-256-sha384" => &sig::ECDSA_P256_SHA384_ASN1,
        "ecdsa-P-384-sha256" => &sig::ECDSA_P384_SHA256_ASN1,
        "ecdsa-P-384-sha384" => &sig::ECDSA_P384_SHA384_ASN1,
        "rsa-pkcs1-sha1" => &sig::RSA_PKCS1_1024_8192_SHA1_FOR_LEGACY_USE_ONLY,
        "rsa-pkcs1-sha256" => &sig::RSA_PKCS1_1024_8192_SHA256_FOR_LEGACY_USE_ONLY,
        "rsa-pkcs1-sha384" => &sig::RSA_PKCS1_2048_8192_SHA384,
        "rsa-pkcs1-sha512" => &sig::RSA_PKCS1_1024_8192_SHA512_FOR_LEGACY_USE_ONLY,
        "rsa-pss-sha256" => &sig::RSA_PSS_2048_8192_SHA256,
        "rsa-pss-sha384" => &sig::RSA_PSS_2048_8192_SHA384,
        "rsa-pss-sha512" => &sig::RSA_PSS_2048_8192_SHA512,
        _ => return None,
    };
    Some(sig::UnparsedPublicKey::new(alg, public).verify(data, signature).is_ok())
}

// ---------------------------------------------------------------- RSA keys

fn random(bytes: usize) -> Vec<u8> {
    let mut b = vec![0; bytes];
    random_fill(&mut b);
    b
}
/// Miller-Rabin with random bases, after division by small primes.
fn is_prime(n: &BigUint, small: &[u32]) -> bool {
    let (zero, one) = (BigUint::ZERO, BigUint::from(1u32));
    if small.iter().any(|p| n % *p == zero) {
        return false;
    }
    let last = n - &one;
    let twos = last.trailing_zeros().unwrap_or(0);
    let odd = &last >> twos;
    let bytes = n.bits().div_ceil(8) as usize;
    // Random candidates of this size need far fewer rounds than this.
    (0..16).all(|_| {
        let base = BigUint::from_bytes_be(&random(bytes)) % (&last - 2u32) + 2u32;
        let mut x = base.modpow(&odd, n);
        if x == one || x == last {
            return true;
        }
        for _ in 1..twos {
            x = &x * &x % n;
            if x == last {
                return true;
            }
        }
        false
    })
}
fn prime(bits: usize, small: &[u32]) -> BigUint {
    loop {
        let mut b = random(bits / 8);
        // Both top bits, so that the product of two has its full length.
        b[0] |= 0xC0;
        *b.last_mut().expect("not empty") |= 1;
        let n = BigUint::from_bytes_be(&b);
        if is_prime(&n, small) {
            return n;
        }
    }
}
/// n, e, d, p, q, d mod p-1, d mod q-1, 1/q mod p. `bits` is a multiple of 16.
fn generate_rsa(bits: usize, e: u32) -> [Vec<u8>; 8] {
    let mut small: Vec<u32> = Vec::new();
    for i in (3..2000).step_by(2) {
        if small.iter().all(|p| i % p != 0) {
            small.push(i);
        }
    }
    let (e, one) = (BigUint::from(e), BigUint::from(1u32));
    loop {
        let (mut p, mut q) = (prime(bits / 2, &small), prime(bits / 2, &small));
        if p < q {
            std::mem::swap(&mut p, &mut q);
        }
        let (p1, q1) = (&p - &one, &q - &one);
        // None when a factor of `e` divides p-1 or q-1, or when p = q.
        if let (Some(d), Some(qi)) = (e.modinv(&(&p1 * &q1)), q.modinv(&p)) {
            let (dp, dq) = (&d % p1, &d % q1);
            return [&p * &q, e, d, p, q, dp, dq, qi].map(|n| n.to_bytes_be());
        }
    }
}

type Function = (&'static str, u32, nw_js::function::NativeFn);

fn failure(ctx: &mut Context, why: &str) -> Value {
    coded_error(ctx, "ERR_CRYPTO_OPERATION_FAILED", &format!("The key cannot be used: {why}"))
}

pub const FUNCTIONS: &[Function] = &[
    // (method, private key, public key, data): null for methods that are not supported
    ("sign", 4, |ctx, _, args| {
        let (method, private) = (string_arg(ctx, args.at(0))?, bytes_arg(ctx, args.at(1))?);
        let (public, data) = (bytes_arg(ctx, args.at(2))?, bytes_arg(ctx, args.at(3))?);
        match sign(&method, &private, &public, &data) {
            Ok(s) => Ok(s.map_or(Value::Null, |s| uint8_array(ctx, s))),
            Err(e) => Err(failure(ctx, &e)),
        }
    }),
    // (method, public key, data, signature): null like above
    ("verify", 4, |ctx, _, args| {
        let (method, public) = (string_arg(ctx, args.at(0))?, bytes_arg(ctx, args.at(1))?);
        let (data, signature) = (bytes_arg(ctx, args.at(2))?, bytes_arg(ctx, args.at(3))?);
        Ok(verify(&method, &public, &data, &signature).map_or(Value::Null, Into::into))
    }),
    ("ed25519Public", 1, |ctx, _, args| {
        let seed = bytes_arg(ctx, args.at(0))?;
        match ed25519(&seed) {
            Ok(k) => Ok(uint8_array(ctx, k.public_key().as_ref().to_vec())),
            Err(e) => Err(failure(ctx, &e)),
        }
    }),
    // (curve) -> PKCS#8
    ("generateEc", 1, |ctx, _, args| {
        let alg = match string_arg(ctx, args.at(0))?.as_str() {
            "P-256" => &sig::ECDSA_P256_SHA256_ASN1_SIGNING,
            _ => &sig::ECDSA_P384_SHA384_ASN1_SIGNING,
        };
        match EcdsaKeyPair::generate_pkcs8(alg, &SystemRandom::new()) {
            Ok(k) => Ok(uint8_array(ctx, k.as_ref().to_vec())),
            Err(e) => Err(failure(ctx, &e.to_string())),
        }
    }),
    // (bits, exponent, callback | undefined) -> the numbers of a private key
    ("generateRsa", 3, |ctx, _, args| {
        let (bits, e) = (ctx.to_u32(args.at(0))? as usize, ctx.to_u32(args.at(1))?);
        let give = |ctx: &mut Context, k: [Vec<u8>; 8]| {
            let parts = k.into_iter().map(|b| uint8_array(ctx, b)).collect();
            Value::from(ctx.new_array(parts))
        };
        let cb = args.at(2).clone();
        if cb.is_undefined() {
            let k = generate_rsa(bits, e);
            return Ok(give(ctx, k));
        }
        EventLoop::of(ctx).spawn_blocking(move || generate_rsa(bits, e), move |ctx, k| {
            let k = give(ctx, k);
            enter(ctx, |ctx| ctx.call(&cb, &Value::Undefined, &[k]));
        });
        Ok(Value::Undefined)
    }),
];
