//! Binding for `crypto`: hashes, HMAC, PBKDF2, random bytes (all from `ring`), MD5 and AES.

use crate::event_loop::EventLoop;
use crate::util::{bytes_arg, functions, string_arg, uint8_array, with_bytes, with_bytes_mut};
use aes::cipher::{Array, BlockCipherDecrypt, BlockCipherEncrypt, KeyInit};
use ghash::GHash;
use ghash::universal_hash::UniversalHash;
use nw_js::{Args, Context, Host, I, JsResult, Object, Value};
use ring::rand::{SecureRandom, SystemRandom};
use ring::{digest, hmac, pbkdf2};
use std::cell::RefCell;
use std::num::NonZeroU32;

pub fn random_fill(b: &mut [u8]) {
    // Fails only without any system entropy source; predictable output would be worse.
    SystemRandom::new().fill(b).unwrap_or_else(|_| panic!("no system random source"));
}

// ---------------------------------------------------------------- MD5

#[derive(Clone)]
pub struct Md5 {
    state: [u32; 4],
    buf: Vec<u8>,
    len: u64,
}
impl Default for Md5 {
    fn default() -> Md5 {
        Md5 { state: [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476], buf: Vec::new(), len: 0 }
    }
}
impl Md5 {
    pub fn update(&mut self, mut data: &[u8]) {
        self.len += data.len() as u64;
        if !self.buf.is_empty() {
            let n = (64 - self.buf.len()).min(data.len());
            self.buf.extend_from_slice(&data[..n]);
            data = &data[n..];
            if self.buf.len() < 64 {
                return;
            }
            let block = std::mem::take(&mut self.buf);
            block.as_chunks::<64>().0.iter().for_each(|b| self.block(b));
        }
        let (blocks, rest) = data.as_chunks::<64>();
        blocks.iter().for_each(|b| self.block(b));
        self.buf.extend_from_slice(rest);
    }
    fn block(&mut self, b: &[u8; 64]) {
        const S: [[u32; 4]; 4] = [[7, 12, 17, 22], [5, 9, 14, 20], [4, 11, 16, 23], [6, 10, 15, 21]];
        let mut m = [0u32; 16];
        for (m, c) in m.iter_mut().zip(b.as_chunks::<4>().0) {
            *m = u32::from_le_bytes(*c);
        }
        let [mut a, mut b, mut c, mut d] = self.state;
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let k = (((i + 1) as f64).sin().abs() * 4294967296.0) as u32;
            let x = a.wrapping_add(f).wrapping_add(k).wrapping_add(m[g]);
            (a, d, c) = (d, c, b);
            b = b.wrapping_add(x.rotate_left(S[i / 16][i % 4]));
        }
        for (s, v) in self.state.iter_mut().zip([a, b, c, d]) {
            *s = s.wrapping_add(v);
        }
    }
    pub fn finish(mut self) -> [u8; 16] {
        let bits = self.len * 8;
        let pad = 64 - (self.buf.len() + 9) % 64;
        let mut tail = vec![0x80];
        tail.resize(1 + pad % 64, 0);
        tail.extend_from_slice(&bits.to_le_bytes());
        self.update(&tail);
        let mut out = [0; 16];
        for (o, s) in out.as_chunks_mut::<4>().0.iter_mut().zip(self.state) {
            *o = s.to_le_bytes();
        }
        out
    }
}

// ---------------------------------------------------------------- hashes

#[derive(Clone)]
enum Hasher {
    Digest(digest::Context),
    Md5(Md5),
    Hmac(hmac::Context),
    /// Inner hash, and the key block for the outer one.
    HmacMd5(Md5, Vec<u8>),
}
fn normalize(alg: &str) -> String {
    alg.to_ascii_lowercase().trim_start_matches("rsa-").replace("sha-", "sha")
}
fn digest_alg(alg: &str) -> Option<&'static digest::Algorithm> {
    Some(match normalize(alg).as_str() {
        "sha1" => &digest::SHA1_FOR_LEGACY_USE_ONLY,
        "sha256" => &digest::SHA256,
        "sha384" => &digest::SHA384,
        "sha512" => &digest::SHA512,
        "sha512256" | "sha512/256" => &digest::SHA512_256,
        _ => return None,
    })
}
fn hmac_alg(alg: &str) -> Option<hmac::Algorithm> {
    Some(match normalize(alg).as_str() {
        "sha1" => hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY,
        "sha256" => hmac::HMAC_SHA256,
        "sha384" => hmac::HMAC_SHA384,
        "sha512" => hmac::HMAC_SHA512,
        _ => return None,
    })
}
impl Hasher {
    fn new(alg: &str, key: Option<&[u8]>) -> Option<Hasher> {
        let md5 = normalize(alg) == "md5";
        Some(match key {
            None if md5 => Hasher::Md5(Md5::default()),
            None => Hasher::Digest(digest::Context::new(digest_alg(alg)?)),
            Some(k) if md5 => {
                let mut block = if k.len() > 64 {
                    let mut h = Md5::default();
                    h.update(k);
                    h.finish().to_vec()
                } else {
                    k.to_vec()
                };
                block.resize(64, 0);
                let mut inner = Md5::default();
                inner.update(&block.iter().map(|b| b ^ 0x36).collect::<Vec<_>>());
                Hasher::HmacMd5(inner, block.iter().map(|b| b ^ 0x5C).collect())
            }
            Some(k) => Hasher::Hmac(hmac::Context::with_key(&hmac::Key::new(hmac_alg(alg)?, k))),
        })
    }
    fn update(&mut self, b: &[u8]) {
        match self {
            Hasher::Digest(c) => c.update(b),
            Hasher::Md5(c) | Hasher::HmacMd5(c, _) => c.update(b),
            Hasher::Hmac(c) => c.update(b),
        }
    }
    fn finish(self) -> Vec<u8> {
        match self {
            Hasher::Digest(c) => c.finish().as_ref().to_vec(),
            Hasher::Md5(c) => c.finish().to_vec(),
            Hasher::Hmac(c) => c.sign().as_ref().to_vec(),
            Hasher::HmacMd5(inner, outer) => {
                let mut h = Md5::default();
                h.update(&outer);
                h.update(&inner.finish());
                h.finish().to_vec()
            }
        }
    }
}
struct HashObject(RefCell<Option<Hasher>>);
impl Host for HashObject {
    fn class_name(&self) -> &'static str {
        "Hash"
    }
}

fn with_hash<R>(ctx: &mut Context, v: &Value, f: impl FnOnce(&mut Option<Hasher>) -> Option<R>) -> JsResult<R> {
    match v.as_object().and_then(|o| o.host::<HashObject>()).and_then(|h| f(&mut h.0.borrow_mut())) {
        Some(r) => Ok(r),
        None => Err(crate::util::coded_error(ctx, "ERR_CRYPTO_HASH_FINALIZED", "Digest already called")),
    }
}

// ---------------------------------------------------------------- AES

type Block = Array<u8, aes::cipher::typenum::U16>;
#[derive(Clone)]
enum Aes {
    A128(aes::Aes128),
    A192(aes::Aes192),
    A256(aes::Aes256),
}
impl Aes {
    fn new(key: &[u8]) -> Option<Aes> {
        Some(match key.len() {
            16 => Aes::A128(aes::Aes128::new_from_slice(key).ok()?),
            24 => Aes::A192(aes::Aes192::new_from_slice(key).ok()?),
            32 => Aes::A256(aes::Aes256::new_from_slice(key).ok()?),
            _ => return None,
        })
    }
    fn encrypt(&self, b: [u8; 16]) -> [u8; 16] {
        let mut b = Block::from(b);
        match self {
            Aes::A128(a) => a.encrypt_block(&mut b),
            Aes::A192(a) => a.encrypt_block(&mut b),
            Aes::A256(a) => a.encrypt_block(&mut b),
        }
        b.into()
    }
    fn decrypt(&self, b: [u8; 16]) -> [u8; 16] {
        let mut b = Block::from(b);
        match self {
            Aes::A128(a) => a.decrypt_block(&mut b),
            Aes::A192(a) => a.decrypt_block(&mut b),
            Aes::A256(a) => a.decrypt_block(&mut b),
        }
        b.into()
    }
}
fn xor(a: [u8; 16], b: &[u8]) -> [u8; 16] {
    let mut out = a;
    out.iter_mut().zip(b).for_each(|(o, b)| *o ^= b);
    out
}

enum Mode {
    Cbc { last: [u8; 16] },
    Ecb,
    /// CTR, also inside GCM. `wide` counts in all 16 bytes rather than the last 4.
    Ctr { counter: [u8; 16], pad: [u8; 16], used: usize, wide: bool },
}
struct Gcm {
    hash: GHash,
    /// Encrypted first counter block, which masks the tag.
    mask: [u8; 16],
    /// Input not yet hashed, for whole blocks only.
    pending: Vec<u8>,
    aad_len: u64,
    len: u64,
    tag: Option<Vec<u8>>,
}
struct Cipher {
    aes: Aes,
    encrypt: bool,
    mode: Mode,
    gcm: Option<Gcm>,
    padding: bool,
    buf: Vec<u8>,
}
impl Gcm {
    fn absorb(&mut self, data: &[u8], flush: bool) {
        self.pending.extend_from_slice(data);
        let whole = if flush { self.pending.len() } else { self.pending.len() / 16 * 16 };
        let head: Vec<u8> = self.pending.drain(..whole).collect();
        self.hash.update_padded(&head);
    }
    fn finish(mut self) -> [u8; 16] {
        self.absorb(&[], true);
        let mut lens = [0; 16];
        lens[..8].copy_from_slice(&(self.aad_len * 8).to_be_bytes());
        lens[8..].copy_from_slice(&(self.len * 8).to_be_bytes());
        self.hash.update(&[lens.into()]);
        let s: [u8; 16] = self.hash.finalize().into();
        xor(s, &self.mask)
    }
}
impl Cipher {
    /// `name` like `aes-256-cbc`. Err explains what is wrong.
    fn new(name: &str, key: &[u8], iv: &[u8], encrypt: bool) -> Result<Cipher, &'static str> {
        let name = name.to_ascii_lowercase();
        let mut parts = name.trim_start_matches("id-").splitn(3, '-');
        let (alg, bits, mode) = (parts.next(), parts.next(), parts.next().unwrap_or("cbc"));
        // `id-aes256-GCM` is an alias OpenSSL knows.
        let (bits, mode) = match alg {
            Some("aes") => (bits, mode),
            Some(a) if a.starts_with("aes") => (a.get(3..), bits.unwrap_or("cbc")),
            _ => return Err("Unknown cipher"),
        };
        let size: usize = bits.and_then(|b| b.parse().ok()).ok_or("Unknown cipher")?;
        if key.len() * 8 != size {
            return Err("Invalid key length");
        }
        let aes = Aes::new(key).ok_or("Unknown cipher")?;
        let block = || <[u8; 16]>::try_from(iv).map_err(|_| "Invalid initialization vector");
        let mut gcm = None;
        let mode = match mode {
            "cbc" => Mode::Cbc { last: block()? },
            "ecb" if iv.is_empty() => Mode::Ecb,
            "ecb" => return Err("Invalid initialization vector"),
            "ctr" => Mode::Ctr { counter: block()?, pad: [0; 16], used: 16, wide: true },
            "gcm" if iv.is_empty() => return Err("Invalid initialization vector"),
            "gcm" => {
                let h = aes.encrypt([0; 16]);
                let hash = GHash::new(&h.into());
                let mut counter = [0; 16];
                if iv.len() == 12 {
                    counter[..12].copy_from_slice(iv);
                    counter[15] = 1;
                } else {
                    let mut g = hash.clone();
                    g.update_padded(iv);
                    let mut len = [0; 16];
                    len[8..].copy_from_slice(&(iv.len() as u64 * 8).to_be_bytes());
                    g.update(&[len.into()]);
                    counter = g.finalize().into();
                }
                let mask = aes.encrypt(counter);
                gcm = Some(Gcm { hash, mask, pending: Vec::new(), aad_len: 0, len: 0, tag: None });
                increment(&mut counter, false);
                Mode::Ctr { counter, pad: [0; 16], used: 16, wide: false }
            }
            _ => return Err("Unknown cipher"),
        };
        Ok(Cipher { aes, encrypt, mode, gcm, padding: true, buf: Vec::new() })
    }
    fn update(&mut self, data: &[u8]) -> Vec<u8> {
        let mut out;
        if let Mode::Ctr { counter, pad, used, wide } = &mut self.mode {
            if let Some(g) = self.gcm.as_mut().filter(|_| !self.encrypt) {
                g.absorb(data, false);
            }
            out = data.to_vec();
            for b in &mut out {
                if *used == 16 {
                    *pad = self.aes.encrypt(*counter);
                    increment(counter, *wide);
                    *used = 0;
                }
                *b ^= pad[*used];
                *used += 1;
            }
            if let Some(g) = &mut self.gcm {
                g.len += data.len() as u64;
                if self.encrypt {
                    g.absorb(&out, false);
                }
            }
            return out;
        }
        self.buf.extend_from_slice(data);
        let mut n = self.buf.len() / 16 * 16;
        // Decryption holds back the last block, which has the padding.
        if !self.encrypt && self.padding && n == self.buf.len() {
            n = n.saturating_sub(16);
        }
        out = Vec::with_capacity(n);
        let input: Vec<u8> = self.buf.drain(..n).collect();
        for b in input.as_chunks::<16>().0 {
            out.extend_from_slice(&self.block(*b));
        }
        out
    }
    fn block(&mut self, b: [u8; 16]) -> [u8; 16] {
        match (&mut self.mode, self.encrypt) {
            (Mode::Cbc { last }, true) => {
                *last = self.aes.encrypt(xor(b, last));
                *last
            }
            (Mode::Cbc { last }, false) => {
                let out = xor(self.aes.decrypt(b), last);
                *last = b;
                out
            }
            (_, true) => self.aes.encrypt(b),
            (_, false) => self.aes.decrypt(b),
        }
    }
    /// The remaining output, and the tag when encrypting with GCM.
    fn finish(mut self) -> Result<(Vec<u8>, Option<Vec<u8>>), &'static str> {
        if let Some(mut g) = self.gcm.take() {
            let given = g.tag.take();
            let tag = g.finish();
            if self.encrypt {
                return Ok((Vec::new(), Some(tag.to_vec())));
            }
            let ok = given.is_some_and(|t| t.len() >= 4 && t.len() <= 16 && equal(&t, &tag[..t.len()]));
            return if ok { Ok((Vec::new(), None)) } else { Err("Unsupported state or unable to authenticate data") };
        }
        if let Mode::Ctr { .. } = self.mode {
            return Ok((Vec::new(), None));
        }
        let rest = std::mem::take(&mut self.buf);
        if !self.padding {
            return if rest.is_empty() { Ok((rest, None)) } else { Err("wrong final block length") };
        }
        if self.encrypt {
            let mut b = [(16 - rest.len()) as u8; 16];
            b[..rest.len()].copy_from_slice(&rest);
            return Ok((self.block(b).to_vec(), None));
        }
        let b = <[u8; 16]>::try_from(rest).map_err(|_| "wrong final block length")?;
        let b = self.block(b);
        let n = b[15] as usize;
        if n == 0 || n > 16 || b[16 - n..].iter().any(|x| *x as usize != n) {
            return Err("bad decrypt");
        }
        Ok((b[..16 - n].to_vec(), None))
    }
}
fn increment(counter: &mut [u8; 16], wide: bool) {
    let from = if wide { 0 } else { 12 };
    for b in counter[from..].iter_mut().rev() {
        *b = b.wrapping_add(1);
        if *b != 0 {
            break;
        }
    }
}
/// Compares in constant time.
fn equal(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && std::hint::black_box(a.iter().zip(b).fold(0, |d, (a, b)| d | (a ^ b))) == 0
}

struct CipherObject(RefCell<Option<Cipher>>);
impl Host for CipherObject {
    fn class_name(&self) -> &'static str {
        "Cipher"
    }
}
fn with_cipher<R>(ctx: &mut Context, v: &Value, f: impl FnOnce(&mut Option<Cipher>) -> Option<R>) -> JsResult<R> {
    match v.as_object().and_then(|o| o.host::<CipherObject>()).and_then(|h| f(&mut h.0.borrow_mut())) {
        Some(r) => Ok(r),
        None => Err(crate::util::coded_error(ctx, "ERR_CRYPTO_INVALID_STATE", "Unsupported state")),
    }
}

// ---------------------------------------------------------------- key derivation

fn derive(alg: &str, password: &[u8], salt: &[u8], rounds: u32, len: usize) -> Option<Vec<u8>> {
    let alg = match normalize(alg).as_str() {
        "sha1" => pbkdf2::PBKDF2_HMAC_SHA1,
        "sha256" => pbkdf2::PBKDF2_HMAC_SHA256,
        "sha384" => pbkdf2::PBKDF2_HMAC_SHA384,
        "sha512" => pbkdf2::PBKDF2_HMAC_SHA512,
        _ => return None,
    };
    let mut out = vec![0; len];
    pbkdf2::derive(alg, NonZeroU32::new(rounds)?, salt, password, &mut out);
    Some(out)
}

/// scrypt, RFC 7914.
fn scrypt(password: &[u8], salt: &[u8], n: usize, r: usize, p: usize, len: usize) -> Option<Vec<u8>> {
    let mut blocks = derive("sha256", password, salt, 1, p * 128 * r)?;
    for b in blocks.chunks_exact_mut(128 * r) {
        let mut x: Vec<u32> = b.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)).collect();
        let mut memory = Vec::with_capacity(n * x.len());
        for _ in 0..n {
            memory.extend_from_slice(&x);
            x = block_mix(&x);
        }
        for _ in 0..n {
            let j = x[x.len() - 16] as usize & (n - 1);
            let row = &memory[j * x.len()..][..x.len()];
            x.iter_mut().zip(row).for_each(|(a, b)| *a ^= b);
            x = block_mix(&x);
        }
        b.as_chunks_mut::<4>().0.iter_mut().zip(x).for_each(|(b, x)| *b = x.to_le_bytes());
    }
    derive("sha256", password, &blocks, 1, len)
}
fn block_mix(b: &[u32]) -> Vec<u32> {
    let (blocks, _) = b.as_chunks::<16>();
    let mut x = blocks[blocks.len() - 1];
    let mut out = vec![0; b.len()];
    for (i, block) in blocks.iter().enumerate() {
        x.iter_mut().zip(block).for_each(|(a, b)| *a ^= b);
        salsa20_8(&mut x);
        // Even blocks go to the first half, odd ones to the second.
        let at = (i / 2 + (i & 1) * blocks.len() / 2) * 16;
        out[at..at + 16].copy_from_slice(&x);
    }
    out
}
fn salsa20_8(b: &mut [u32; 16]) {
    const COLUMNS: [[usize; 4]; 4] = [[0, 4, 8, 12], [5, 9, 13, 1], [10, 14, 2, 6], [15, 3, 7, 11]];
    const ROWS: [[usize; 4]; 4] = [[0, 1, 2, 3], [5, 6, 7, 4], [10, 11, 8, 9], [15, 12, 13, 14]];
    let mut x = *b;
    for _ in 0..4 {
        for [p, q, r, s] in COLUMNS.into_iter().chain(ROWS) {
            x[q] ^= x[p].wrapping_add(x[s]).rotate_left(7);
            x[r] ^= x[q].wrapping_add(x[p]).rotate_left(9);
            x[s] ^= x[r].wrapping_add(x[q]).rotate_left(13);
            x[p] ^= x[s].wrapping_add(x[r]).rotate_left(18);
        }
    }
    b.iter_mut().zip(x).for_each(|(b, x)| *b = b.wrapping_add(x));
}

pub(crate) fn native(ctx: &mut Context) -> JsResult<Object> {
    let o = functions(ctx, &[
        // (algorithm, key | undefined); null for unknown algorithms
        ("hash", 2, |ctx, _, args| {
            let alg = string_arg(ctx, args.at(0))?;
            let key = if args.at(1).is_undefined() { None } else { Some(bytes_arg(ctx, args.at(1))?) };
            let Some(h) = Hasher::new(&alg, key.as_deref()) else { return Ok(Value::Null) };
            Ok(ctx.new_host(HashObject(RefCell::new(Some(h))), ctx.intr(I::ObjectP)).into())
        }),
        ("update", 2, |ctx, _, args| {
            if let Value::String(s) = args.at(1) {
                let b = crate::util::utf8(s);
                return with_hash(ctx, args.at(0), |h| h.as_mut().map(|h| h.update(&b))).map(Into::into);
            }
            with_hash(ctx, args.at(0), |h| {
                let h = h.as_mut()?;
                with_bytes(args.at(1), |b| h.update(b))
            })
            .map(Into::into)
        }),
        ("digest", 1, |ctx, _, args| {
            let d = with_hash(ctx, args.at(0), |h| h.take().map(Hasher::finish))?;
            Ok(uint8_array(ctx, d))
        }),
        ("copyHash", 1, |ctx, _, args| {
            let h = with_hash(ctx, args.at(0), |h| h.clone())?;
            Ok(ctx.new_host(HashObject(RefCell::new(Some(h))), ctx.intr(I::ObjectP)).into())
        }),
        ("randomFill", 1, |_, _, args| {
            with_bytes_mut(args.at(0), random_fill);
            Ok(args.at(0).clone())
        }),
        ("randomUUID", 0, |_, _, _| {
            let mut b = [0u8; 16];
            random_fill(&mut b);
            b[6] = b[6] & 0x0F | 0x40;
            b[8] = b[8] & 0x3F | 0x80;
            let h = crate::encoding::hex_encode(&b);
            Ok(format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..]).into())
        }),
        ("timingSafeEqual", 2, |ctx, _, args| {
            let b = bytes_arg(ctx, args.at(1))?;
            Ok(with_bytes(args.at(0), |a| equal(a, &b)).unwrap_or(false).into())
        }),
        // (algorithm, password, salt, iterations, length, callback | undefined)
        ("pbkdf2", 6, |ctx, _, args| {
            let alg = string_arg(ctx, args.at(0))?;
            let (pass, salt) = (bytes_arg(ctx, args.at(1))?, bytes_arg(ctx, args.at(2))?);
            let (rounds, len) = (ctx.to_u32(args.at(3))?, ctx.to_u32(args.at(4))? as usize);
            let cb = args.at(5).clone();
            let finish = |ctx: &mut Context, r: Option<Vec<u8>>| r.map_or(Value::Null, |b| uint8_array(ctx, b));
            if cb.is_undefined() {
                return Ok(finish(ctx, derive(&alg, &pass, &salt, rounds, len)));
            }
            EventLoop::of(ctx).spawn_blocking(move || derive(&alg, &pass, &salt, rounds, len), move |ctx, r| {
                let v = finish(ctx, r);
                if let Err(e) = ctx.call(&cb, &Value::Undefined, &[v]) {
                    crate::event_loop::report_uncaught(ctx, &e);
                }
            });
            Ok(Value::Undefined)
        }),
        // (password, salt, N, r, p, length, callback | undefined)
        ("scrypt", 7, |ctx, _, args| {
            let (pass, salt) = (bytes_arg(ctx, args.at(0))?, bytes_arg(ctx, args.at(1))?);
            let mut nums = [0; 4];
            for (i, n) in nums.iter_mut().enumerate() {
                *n = ctx.to_u32(args.at(2 + i))? as usize;
            }
            let [n, r, p, len] = nums;
            let cb = args.at(6).clone();
            let finish = |ctx: &mut Context, r: Option<Vec<u8>>| r.map_or(Value::Null, |b| uint8_array(ctx, b));
            if cb.is_undefined() {
                return Ok(finish(ctx, scrypt(&pass, &salt, n, r, p, len)));
            }
            EventLoop::of(ctx).spawn_blocking(move || scrypt(&pass, &salt, n, r, p, len), move |ctx, r| {
                let v = finish(ctx, r);
                if let Err(e) = ctx.call(&cb, &Value::Undefined, &[v]) {
                    crate::event_loop::report_uncaught(ctx, &e);
                }
            });
            Ok(Value::Undefined)
        }),
        // (name, key, iv, encrypt)
        ("cipher", 4, |ctx, _, args| {
            let name = string_arg(ctx, args.at(0))?;
            let (key, iv) = (bytes_arg(ctx, args.at(1))?, bytes_arg(ctx, args.at(2))?);
            match Cipher::new(&name, &key, &iv, args.at(3).truthy()) {
                Ok(c) => Ok(ctx.new_host(CipherObject(RefCell::new(Some(c))), ctx.intr(I::ObjectP)).into()),
                Err(e) => Err(match e {
                    "Unknown cipher" => crate::util::coded_error(ctx, "ERR_CRYPTO_UNKNOWN_CIPHER", e),
                    "Invalid key length" => ctx.range_error(e),
                    _ => ctx.type_error(e),
                }),
            }
        }),
        ("cipherUpdate", 2, |ctx, _, args| {
            let data = bytes_arg(ctx, args.at(1))?;
            let out = with_cipher(ctx, args.at(0), |c| c.as_mut().map(|c| c.update(&data)))?;
            Ok(uint8_array(ctx, out))
        }),
        // [output, tag | undefined]
        ("cipherFinal", 1, |ctx, _, args| match with_cipher(ctx, args.at(0), |c| c.take().map(Cipher::finish))? {
            Ok((out, tag)) => {
                let list = vec![uint8_array(ctx, out), tag.map_or(Value::Undefined, |t| uint8_array(ctx, t))];
                Ok(ctx.new_array(list).into())
            }
            Err(e) => Err(ctx.error(e)),
        }),
        ("cipherAad", 2, |ctx, _, args| {
            let data = bytes_arg(ctx, args.at(1))?;
            with_cipher(ctx, args.at(0), |c| {
                let g = c.as_mut()?.gcm.as_mut()?;
                g.aad_len += data.len() as u64;
                g.absorb(&data, true);
                Some(())
            })
            .map(Into::into)
        }),
        ("cipherTag", 2, |ctx, _, args| {
            let data = bytes_arg(ctx, args.at(1))?;
            with_cipher(ctx, args.at(0), |c| {
                c.as_mut()?.gcm.as_mut()?.tag = Some(data);
                Some(())
            })
            .map(Into::into)
        }),
        ("cipherPadding", 2, |ctx, _, args| {
            let on = args.at(1).truthy();
            with_cipher(ctx, args.at(0), |c| c.as_mut().map(|c| c.padding = on)).map(Into::into)
        }),
    ]);
    ctx.methods(&o, crate::keys::FUNCTIONS);
    ctx.methods(&o, crate::agree::FUNCTIONS);
    Ok(o)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoding::{hex_decode, hex_encode};

    #[test]
    fn md5() {
        for (s, want) in [
            ("", "d41d8cd98f00b204e9800998ecf8427e"),
            ("abc", "900150983cd24fb0d6963f7d28e17f72"),
            ("12345678901234567890123456789012345678901234567890123456789012345678901234567890", "57edf4a22be3c955ac49da2e2107b67a"),
        ] {
            let mut h = Md5::default();
            s.as_bytes().chunks(7).for_each(|c| h.update(c));
            assert_eq!(hex_encode(&h.finish()), want);
        }
    }

    /// Test cases from the GCM specification, NIST SP 800-38A and RFC 4231-style HMAC-MD5.
    #[test]
    fn known_answers() {
        let hex = |s: &str| hex_decode(s.as_bytes());
        let key = hex("feffe9928665731c6d6a8f9467308308");
        let text = hex("d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a721c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b39");
        let mut c = Cipher::new("aes-128-gcm", &key, &hex("cafebabefacedbaddecaf888"), true).expect("cipher");
        if let Some(g) = &mut c.gcm {
            g.aad_len = 20;
            g.absorb(&hex("feedfacedeadbeeffeedfacedeadbeefabaddad2"), true);
        }
        let mut out = c.update(&text[..21]);
        out.extend(c.update(&text[21..]));
        assert_eq!(hex_encode(&out[..16]), "42831ec2217774244b7221b784d0d49c");
        assert_eq!(hex_encode(&c.finish().expect("tag").1.expect("tag")), "5bc94fbc3221a5db94fae95ae7121a47");

        let (key, iv) = (hex("2b7e151628aed2a6abf7158809cf4f3c"), hex("000102030405060708090a0b0c0d0e0f"));
        let mut c = Cipher::new("aes-128-cbc", &key, &iv, true).expect("cipher");
        let mut out = c.update(&hex("6bc1bee22e409f96e93d7e117393172a"));
        out.extend(c.finish().expect("padding").0);
        assert_eq!(hex_encode(&out[..16]), "7649abac8119b246cee98e9b12e9197d");
        let mut d = Cipher::new("aes-128-cbc", &key, &iv, false).expect("cipher");
        let mut back = d.update(&out[..20]);
        back.extend(d.update(&out[20..]));
        back.extend(d.finish().expect("padding").0);
        assert_eq!(hex_encode(&back), "6bc1bee22e409f96e93d7e117393172a");

        // From this implementation, after it had passed the (slow) vector with N = 1024 of RFC 7914.
        let k = scrypt(b"password", b"NaCl", 16, 8, 2, 16).expect("scrypt");
        assert_eq!(hex_encode(&k), "d8d4867127a6369b5f4ff8bb96fffc9d");

        let mut h = Hasher::new("md5", Some(b"Jefe")).expect("hash");
        h.update(b"what do ya want for nothing?");
        assert_eq!(hex_encode(&h.finish()), "750c783e6ab0b503eaa86e310a5db738");
    }
}
