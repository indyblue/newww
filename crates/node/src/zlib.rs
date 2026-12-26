//! Binding for `zlib`, on `flate2` in pure Rust.

use crate::event_loop::{EventLoop, enter};
use crate::util::{functions, string_arg, uint8_array, with_bytes};
use flate2::Compression;
use flate2::write::{DeflateDecoder, DeflateEncoder, GzDecoder, GzEncoder, ZlibDecoder, ZlibEncoder};
use nw_js::{Args, Context, Host, I, JsResult, Object, Value};
use std::io::{self, Write};
use std::sync::{Arc, Mutex, PoisonError};

/// Turns input into output that collects in a `Vec`.
enum Coder {
    Deflate(ZlibEncoder<Vec<u8>>),
    DeflateRaw(DeflateEncoder<Vec<u8>>),
    Gzip(GzEncoder<Vec<u8>>),
    Inflate(ZlibDecoder<Vec<u8>>),
    InflateRaw(DeflateDecoder<Vec<u8>>),
    Gunzip(GzDecoder<Vec<u8>>),
    Brotli(Box<brotli_decompressor::DecompressorWriter<Vec<u8>>>),
    /// `unzip`: the first bytes tell gzip from zlib.
    Detect(Vec<u8>),
}

macro_rules! each {
    ($coder:expr, $c:ident => $e:expr, $buffered:pat => $other:expr) => {
        match $coder {
            Coder::Deflate($c) => $e,
            Coder::DeflateRaw($c) => $e,
            Coder::Gzip($c) => $e,
            Coder::Inflate($c) => $e,
            Coder::InflateRaw($c) => $e,
            Coder::Gunzip($c) => $e,
            Coder::Brotli($c) => $e,
            $buffered => $other,
        }
    };
}

/// What to do after the input of a call.
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    More,
    Flush,
    Finish,
}

struct State {
    coder: Coder,
    /// Whether anything was fed, as an empty compressed input is an error only then or at the end.
    decodes: bool,
    fed: bool,
}

impl State {
    fn new(kind: &str, level: u32) -> Option<State> {
        let level = Compression::new(level.min(9));
        let out = Vec::new();
        let coder = match kind {
            "deflate" => Coder::Deflate(ZlibEncoder::new(out, level)),
            "deflateRaw" => Coder::DeflateRaw(DeflateEncoder::new(out, level)),
            "gzip" => Coder::Gzip(GzEncoder::new(out, level)),
            "inflate" => Coder::Inflate(ZlibDecoder::new(out)),
            "inflateRaw" => Coder::InflateRaw(DeflateDecoder::new(out)),
            "gunzip" => Coder::Gunzip(GzDecoder::new(out)),
            "brotliDecompress" => Coder::Brotli(Box::new(brotli_decompressor::DecompressorWriter::new(out, 4096))),
            "unzip" => Coder::Detect(Vec::new()),
            _ => return None,
        };
        let decodes = !matches!(coder, Coder::Deflate(_) | Coder::DeflateRaw(_) | Coder::Gzip(_));
        Some(State { coder, decodes, fed: false })
    }
    fn run(&mut self, input: &[u8], mode: Mode) -> io::Result<Vec<u8>> {
        if let Coder::Detect(head) = &mut self.coder {
            head.extend_from_slice(input);
            if head.len() < 2 && mode != Mode::Finish {
                return Ok(Vec::new());
            }
            let head = std::mem::take(head);
            self.coder = if head.starts_with(&[0x1F, 0x8B]) {
                Coder::Gunzip(GzDecoder::new(Vec::new()))
            } else {
                Coder::Inflate(ZlibDecoder::new(Vec::new()))
            };
            return self.run(&head, mode);
        }
        self.fed |= !input.is_empty();
        let mut rest = input;
        while !rest.is_empty() {
            // Decoders take nothing more once their stream has ended; what follows is ignored.
            let n = each!(&mut self.coder, c => c.write(rest)?, _ => 0);
            rest = &rest[n..];
            if n == 0 {
                match &mut self.coder {
                    // Another member follows, unless this is padding.
                    Coder::Gunzip(c) if rest[0] != 0 => {
                        c.try_finish()?;
                        *c = GzDecoder::new(std::mem::take(c.get_mut()));
                    }
                    _ => break,
                }
            }
        }
        match mode {
            Mode::More => {}
            Mode::Flush => each!(&mut self.coder, c => c.flush()?, _ => {}),
            Mode::Finish if self.decodes && !self.fed => return Err(io::ErrorKind::UnexpectedEof.into()),
            Mode::Finish => match &mut self.coder {
                Coder::Deflate(c) => c.try_finish()?,
                Coder::DeflateRaw(c) => c.try_finish()?,
                Coder::Gzip(c) => c.try_finish()?,
                Coder::Inflate(c) => c.try_finish()?,
                Coder::InflateRaw(c) => c.try_finish()?,
                Coder::Gunzip(c) => c.try_finish()?,
                Coder::Brotli(c) => c.close()?,
                Coder::Detect(_) => {}
            },
        }
        Ok(each!(&mut self.coder, c => std::mem::take(c.get_mut()), _ => Vec::new()))
    }
}

/// Error code and text in zlib's words.
fn describe(e: &io::Error) -> (&'static str, &'static str) {
    if e.kind() == io::ErrorKind::UnexpectedEof {
        return ("Z_BUF_ERROR", "unexpected end of file");
    }
    let text = e.to_string();
    if text.contains("header") {
        ("Z_DATA_ERROR", "incorrect header check")
    } else if text.contains("checksum") {
        ("Z_DATA_ERROR", "incorrect data check")
    } else {
        ("Z_DATA_ERROR", "invalid compressed data")
    }
}

struct Handle(Arc<Mutex<State>>);
impl Host for Handle {}

/// (handle, bytes, mode)
fn prepare(ctx: &mut Context, args: &[Value]) -> JsResult<impl FnOnce() -> io::Result<Vec<u8>> + Send + 'static> {
    let Some(state) = args.at(0).as_object().and_then(|o| o.host::<Handle>()).map(|h| h.0.clone()) else {
        return Err(ctx.type_error("not a zlib handle"));
    };
    let input = with_bytes(args.at(1), <[u8]>::to_vec).unwrap_or_default();
    let mode = [Mode::More, Mode::Flush, Mode::Finish][(ctx.to_u32(args.at(2))? as usize).min(2)];
    Ok(move || state.lock().unwrap_or_else(PoisonError::into_inner).run(&input, mode))
}
/// [error | null, output]
fn outcome(ctx: &mut Context, r: io::Result<Vec<u8>>) -> [Value; 2] {
    match r {
        Ok(out) => [Value::Null, uint8_array(ctx, out)],
        Err(e) => {
            let (code, text) = describe(&e);
            [ctx.new_array(vec![code.into(), text.into()]).into(), Value::Undefined]
        }
    }
}

pub(crate) fn native(ctx: &mut Context) -> JsResult<Object> {
    Ok(functions(ctx, &[
        // (format, level)
        ("create", 2, |ctx, _, args| {
            let (kind, level) = (string_arg(ctx, args.at(0))?, ctx.to_u32(args.at(1))?);
            match State::new(&kind, level) {
                Some(s) => Ok(ctx.new_host(Handle(Arc::new(Mutex::new(s))), ctx.intr(I::ObjectP)).into()),
                None => Err(ctx.type_error("unknown format")),
            }
        }),
        ("runSync", 3, |ctx, _, args| {
            let r = prepare(ctx, args)?();
            let pair = outcome(ctx, r).to_vec();
            Ok(ctx.new_array(pair).into())
        }),
        // (handle, bytes, mode, callback(error, output))
        ("run", 4, |ctx, _, args| {
            let work = prepare(ctx, args)?;
            let cb = args.at(3).clone();
            EventLoop::of(ctx).spawn_blocking(work, move |ctx, r| {
                let pair = outcome(ctx, r);
                enter(ctx, |ctx| ctx.call(&cb, &Value::Undefined, &pair));
            });
            Ok(Value::Undefined)
        }),
        ("crc32", 2, |ctx, _, args| {
            let start = ctx.to_u32(args.at(1))?;
            let r = with_bytes(args.at(0), |b| {
                let mut table = [0u32; 256];
                for (i, t) in (0u32..).zip(&mut table) {
                    *t = (0..8).fold(i, |c, _| if c & 1 == 1 { c >> 1 ^ 0xEDB8_8320 } else { c >> 1 });
                }
                !b.iter().fold(!start, |c, x| c >> 8 ^ table[(c as u8 ^ x) as usize])
            });
            Ok(r.unwrap_or(start).into())
        }),
    ]))
}
