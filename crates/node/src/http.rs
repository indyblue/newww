//! Binding for `http`: an incremental parser for HTTP/1 messages, on `httparse`.

use crate::util::{functions, string_arg, uint8_array, with_bytes};
use nw_js::{Args, Context, Host, I, JsResult, JsStr, Object, Value};
use std::cell::RefCell;

/// Limit for all headers together, as in Node.
const MAX_HEAD: usize = 16 * 1024;
/// The methods a server knows. Anything else is no HTTP.
const METHODS: &[&str] = &[
    "ACL", "BIND", "CHECKOUT", "CONNECT", "COPY", "DELETE", "GET", "HEAD", "LINK", "LOCK", "M-SEARCH", "MERGE", "MKACTIVITY", "MKCALENDAR", "MKCOL", "MOVE", "NOTIFY",
    "OPTIONS", "PATCH", "POST", "PROPFIND", "PROPPATCH", "PURGE", "PUT", "QUERY", "REBIND", "REPORT", "SEARCH", "SOURCE", "SUBSCRIBE", "TRACE", "UNBIND", "UNLINK",
    "UNLOCK", "UNSUBSCRIBE",
];

#[derive(Clone, Copy, PartialEq)]
enum State {
    Head,
    /// Body with this many bytes left.
    Length(u64),
    ChunkSize,
    Chunk(u64),
    ChunkEnd,
    Trailers,
    /// Body that ends with the connection.
    UntilClose,
    /// No longer HTTP; bytes are handed back as they are.
    Raw,
}

type HeaderList = Vec<(Vec<u8>, Vec<u8>)>;
struct Head {
    /// Method and URL, or status text.
    method: String,
    url: String,
    status: u16,
    minor: u8,
    headers: HeaderList,
    keep_alive: bool,
    upgrade: bool,
}
enum Event {
    Head(Head),
    Body(Vec<u8>),
    /// The message is complete, with its trailers.
    End(HeaderList),
    Raw(Vec<u8>),
}
type Failure = (&'static str, &'static str);
/// What a response answers, as that decides whether it has a body.
#[derive(Clone, Copy, PartialEq)]
enum Answers {
    Head,
    Connect,
    Other,
}

struct Parser {
    requests: bool,
    max_head: usize,
    /// Accepts what other servers get wrong: `insecureHTTPParser`.
    lenient: bool,
    state: State,
    /// Input that is not a complete head or line yet.
    buf: Vec<u8>,
}

/// Splits `n` bytes off the front.
fn take<'a>(b: &mut &'a [u8], n: usize) -> &'a [u8] {
    let (a, rest) = b.split_at(n);
    *b = rest;
    a
}
/// Whether the input begins with a known method, or with a part of one if there is no more yet.
fn starts_with_method(b: &[u8]) -> bool {
    let line = &b[b.iter().take_while(|b| matches!(b, b'\r' | b'\n')).count()..];
    match line.iter().position(|b| *b == b' ') {
        Some(n) => METHODS.iter().any(|m| m.as_bytes() == &line[..n]),
        None => METHODS.iter().any(|m| m.as_bytes().starts_with(line)),
    }
}
/// Every line has to end in CR LF: servers that see different lines are how requests get smuggled.
fn check_lines(b: &[u8]) -> Result<(), Failure> {
    for (i, c) in b.iter().enumerate() {
        match c {
            b'\n' if i == 0 || b[i - 1] != b'\r' => return Err(("HPE_CR_EXPECTED", "Missing expected CR after header value")),
            b'\r' if b.get(i + 1).is_some_and(|c| *c != b'\n') => return Err(("HPE_LF_EXPECTED", "Missing expected LF after header value")),
            _ => {}
        }
    }
    Ok(())
}
fn has_token(v: &[u8], token: &str) -> bool {
    v.split(|b| *b == b',').any(|t| t.trim_ascii().eq_ignore_ascii_case(token.as_bytes()))
}

impl Parser {
    /// A failure comes with the number of bytes before it.
    fn feed(&mut self, input: &[u8], to: Answers, out: &mut Vec<Event>) -> Result<(), (Failure, usize)> {
        self.buf.extend_from_slice(input);
        let data = std::mem::take(&mut self.buf);
        let mut b = &data[..];
        let r = loop {
            if b.is_empty() {
                break Ok(());
            }
            match self.step(&mut b, to, out) {
                Ok(true) => {}
                Ok(false) => break Ok(()),
                Err(e) => {
                    let at = match e.0 {
                        "HPE_HEADER_OVERFLOW" => data.len(),
                        "HPE_INVALID_METHOD" => 1,
                        _ => data.len() - b.len(),
                    };
                    break Err((e, at));
                }
            }
        };
        self.buf = b.to_vec();
        r
    }
    /// Takes one element off the input. False if it is not complete yet.
    fn step(&mut self, b: &mut &[u8], to: Answers, out: &mut Vec<Event>) -> Result<bool, Failure> {
        match self.state {
            State::Head => return self.head(b, to, out),
            State::Length(left) | State::Chunk(left) => {
                let all = left.min(usize::MAX as u64) as usize;
                let part = take(b, all.min(b.len())).to_vec();
                let left = left - part.len() as u64;
                out.push(Event::Body(part));
                self.state = match self.state {
                    State::Chunk(_) if left == 0 => State::ChunkEnd,
                    State::Chunk(_) => State::Chunk(left),
                    _ if left == 0 => {
                        out.push(Event::End(Vec::new()));
                        State::Head
                    }
                    _ => State::Length(left),
                };
            }
            State::UntilClose => {
                let n = b.len();
                out.push(Event::Body(take(b, n).to_vec()));
            }
            State::Raw => {
                let n = b.len();
                out.push(Event::Raw(take(b, n).to_vec()));
            }
            State::ChunkEnd => {
                if b.len() < 2 {
                    return Ok(false);
                }
                if take(b, 2) != b"\r\n" {
                    return Err(("HPE_STRICT", "Expected LF after chunk data"));
                }
                self.state = State::ChunkSize;
            }
            State::ChunkSize => match httparse::parse_chunk_size(b) {
                Ok(httparse::Status::Partial) if b.len() > MAX_HEAD => {
                    return Err(("HPE_CHUNK_EXTENSIONS_OVERFLOW", "Chunk extensions overflow"));
                }
                Ok(httparse::Status::Partial) => return Ok(false),
                Ok(httparse::Status::Complete((n, _))) if n > MAX_HEAD => return Err(("HPE_CHUNK_EXTENSIONS_OVERFLOW", "Chunk extensions overflow")),
                Ok(httparse::Status::Complete((n, size))) => {
                    check_lines(take(b, n))?;
                    self.state = if size == 0 { State::Trailers } else { State::Chunk(size) };
                }
                Err(_) => return Err(("HPE_INVALID_CHUNK_SIZE", "Invalid character in chunk size")),
            },
            State::Trailers => {
                let mut headers = [httparse::EMPTY_HEADER; 64];
                match httparse::parse_headers(b, &mut headers) {
                    Ok(httparse::Status::Partial) if b.len() > MAX_HEAD => {
                        return Err(("HPE_HEADER_OVERFLOW", "Header overflow"));
                    }
                    Ok(httparse::Status::Partial) => return Ok(false),
                    Ok(httparse::Status::Complete((n, h))) => {
                        let list = h.iter().map(|h| (h.name.as_bytes().to_vec(), h.value.to_vec())).collect();
                        check_lines(take(b, n))?;
                        out.push(Event::End(list));
                        self.state = State::Head;
                    }
                    Err(_) => return Err(("HPE_INVALID_HEADER_TOKEN", "Invalid header token")),
                }
            }
        }
        Ok(true)
    }
    fn head(&mut self, b: &mut &[u8], to: Answers, out: &mut Vec<Event>) -> Result<bool, Failure> {
        if self.requests && !starts_with_method(b) {
            return Err(("HPE_INVALID_METHOD", "Invalid method encountered"));
        }
        let mut headers = vec![httparse::EMPTY_HEADER; 1024];
        let mut config = httparse::ParserConfig::default();
        config.allow_obsolete_multiline_headers_in_responses(self.lenient).allow_spaces_after_header_name_in_responses(self.lenient);
        let (parsed, method, url, status, minor, list) = if self.requests {
            let mut r = httparse::Request::new(&mut headers);
            let p = r.parse(b);
            (p, r.method.unwrap_or("").to_string(), r.path.unwrap_or("").to_string(), 0, r.version.unwrap_or(1), &*r.headers)
        } else {
            let mut r = httparse::Response::new(&mut headers);
            let p = config.parse_response(&mut r, b);
            (p, String::new(), r.reason.unwrap_or("").to_string(), r.code.unwrap_or(0), r.version.unwrap_or(1), &*r.headers)
        };
        let n = match parsed {
            Ok(httparse::Status::Complete(n)) if n <= self.max_head => n,
            Ok(httparse::Status::Partial) if b.len() <= self.max_head => return Ok(false),
            Ok(_) | Err(httparse::Error::TooManyHeaders) => return Err(("HPE_HEADER_OVERFLOW", "Header overflow")),
            Err(httparse::Error::HeaderValue | httparse::Error::NewLine) if check_lines(b).is_err() => return check_lines(b).map(|()| false),
            Err(httparse::Error::HeaderName) => return Err(("HPE_INVALID_HEADER_TOKEN", "Invalid header token")),
            Err(httparse::Error::HeaderValue) => return Err(("HPE_INVALID_HEADER_TOKEN", "Invalid header value char")),
            Err(httparse::Error::Status) => return Err(("HPE_INVALID_STATUS", "Invalid status code")),
            Err(_) if self.requests => return Err(("HPE_INVALID_METHOD", "Invalid method encountered")),
            Err(_) => return Err(("HPE_INVALID_CONSTANT", "Expected HTTP/, RTSP/ or ICE/")),
        };
        // A value that goes on in the next line keeps the space it is indented with.
        let headers: HeaderList = list.iter().map(|h| (h.name.as_bytes().to_vec(), h.value.iter().filter(|c| !matches!(c, b'\r' | b'\n')).copied().collect())).collect();
        let head = take(b, n);
        if !self.lenient {
            check_lines(head)?;
        }

        let all = |name: &'static str| headers.iter().filter(move |h| h.0.eq_ignore_ascii_case(name.as_bytes())).map(|h| &h.1[..]);
        let mut length = None;
        for v in all("content-length") {
            let digits = !v.is_empty() && v.iter().all(u8::is_ascii_digit);
            let v = std::str::from_utf8(v).ok().and_then(|v| v.parse::<u64>().ok()).filter(|_| digits);
            // Two lengths, like a length next to chunks, is how requests get smuggled.
            if length.is_some() {
                return Err(("HPE_UNEXPECTED_CONTENT_LENGTH", "Content-Length already present"));
            }
            if v.is_none() {
                return Err(("HPE_INVALID_CONTENT_LENGTH", "Invalid character in Content-Length"));
            }
            length = v;
        }
        let codings: Vec<&[u8]> = all("transfer-encoding").flat_map(|v| v.split(|b| *b == b',')).map(<[u8]>::trim_ascii).collect();
        let chunked = codings.last().is_some_and(|c| c.eq_ignore_ascii_case(b"chunked"));
        if !codings.is_empty() && length.is_some() {
            return Err(("HPE_INVALID_TRANSFER_ENCODING", "Transfer-Encoding can't be present with Content-Length"));
        }
        if !codings.is_empty() && self.requests && !chunked {
            return Err(("HPE_INVALID_TRANSFER_ENCODING", "Request has invalid `Transfer-Encoding`"));
        }
        let connection = |t: &str| all("connection").any(|v| has_token(v, t));
        let upgrade = if self.requests {
            method == "CONNECT" || (connection("upgrade") && all("upgrade").next().is_some())
        } else {
            status == 101 || (to == Answers::Connect && status / 100 == 2)
        };
        let mut keep_alive = if minor == 0 { connection("keep-alive") } else { !connection("close") };
        let empty = upgrade || to == Answers::Head || status == 204 || status == 304 || (100..200).contains(&status);
        let next = if !self.requests && empty {
            State::Head
        } else if chunked {
            State::ChunkSize
        } else {
            match length {
                Some(0) => State::Head,
                Some(n) => State::Length(n),
                None if self.requests => State::Head,
                None => State::UntilClose,
            }
        };
        keep_alive &= next != State::UntilClose;
        out.push(Event::Head(Head { method, url, status, minor, headers, keep_alive, upgrade }));
        if next == State::Head {
            out.push(Event::End(Vec::new()));
        }
        self.state = next;
        // Whether to go on as HTTP is up to JS, which asks for the rest.
        Ok(!upgrade)
    }
    /// The connection has ended.
    fn finish(&mut self, out: &mut Vec<Event>) -> Result<(), (Failure, usize)> {
        match self.state {
            State::UntilClose => {
                self.state = State::Head;
                out.push(Event::End(Vec::new()));
                Ok(())
            }
            State::Head if self.buf.is_empty() => Ok(()),
            State::Raw => Ok(()),
            _ => Err((("HPE_INVALID_EOF_STATE", "Invalid EOF state"), 0)),
        }
    }
}

struct Handle(RefCell<Parser>);
impl Host for Handle {}

fn latin1(b: &[u8]) -> Value {
    JsStr::from(b.iter().map(|b| char::from(*b)).collect::<String>().as_str()).into()
}
fn header_array(ctx: &Context, l: &HeaderList) -> Value {
    ctx.new_array(l.iter().flat_map(|(k, v)| [latin1(k), latin1(v)]).collect()).into()
}
/// Flat list: 0, [method or "", url or text, status, minor version, headers, keep alive, upgrade];
/// 1, bytes; 2, trailers; 3, raw bytes; 4, [code, message, bytes before it].
fn to_js(ctx: &mut Context, events: Vec<Event>, r: Result<(), (Failure, usize)>) -> Value {
    let mut out: Vec<Value> = Vec::with_capacity(events.len() * 2);
    for e in events {
        let (n, v): (i32, Value) = match e {
            Event::Head(h) => {
                let headers = header_array(ctx, &h.headers);
                let l = vec![h.method.into(), h.url.into(), h.status.into(), h.minor.into(), headers, h.keep_alive.into(), h.upgrade.into()];
                (0, ctx.new_array(l).into())
            }
            Event::Body(b) => (1, uint8_array(ctx, b)),
            Event::End(t) => (2, header_array(ctx, &t)),
            Event::Raw(b) => (3, uint8_array(ctx, b)),
        };
        out.extend([n.into(), v]);
    }
    if let Err(((code, text), at)) = r {
        out.extend([4.into(), ctx.new_array(vec![code.into(), text.into(), (at as f64).into()]).into()]);
    }
    ctx.new_array(out).into()
}
fn parser(ctx: &mut Context, v: &Value, f: impl FnOnce(&mut Parser, &mut Vec<Event>) -> Result<(), (Failure, usize)>) -> JsResult<Value> {
    let Some(h) = v.as_object().and_then(|o| o.host::<Handle>()) else { return Err(ctx.type_error("not a parser")) };
    let mut events = Vec::new();
    let r = f(&mut h.0.borrow_mut(), &mut events);
    Ok(to_js(ctx, events, r))
}

pub(crate) fn native(ctx: &mut Context) -> JsResult<Object> {
    Ok(functions(ctx, &[
        ("methods", 0, |ctx, _, _| Ok(ctx.new_array(METHODS.iter().map(|m| (*m).into()).collect()).into())),
        // (whether to parse requests rather than responses, limit for the head or 0, whether to be lenient)
        ("parser", 3, |ctx, _, args| {
            let max_head = Some(ctx.to_u32(args.at(1))? as usize).filter(|n| *n > 0).unwrap_or(MAX_HEAD);
            let p = Parser { requests: args.at(0).truthy(), max_head, lenient: args.at(2).truthy(), state: State::Head, buf: Vec::new() };
            Ok(ctx.new_host(Handle(RefCell::new(p)), ctx.intr(I::ObjectP)).into())
        }),
        // (parser, bytes, method the responses are to)
        ("feed", 3, |ctx, _, args| {
            let b = with_bytes(args.at(1), <[u8]>::to_vec).unwrap_or_default();
            let to = match string_arg(ctx, args.at(2))?.as_str() {
                "HEAD" => Answers::Head,
                "CONNECT" => Answers::Connect,
                _ => Answers::Other,
            };
            parser(ctx, args.at(0), |p, out| p.feed(&b, to, out))
        }),
        ("finish", 1, |ctx, _, args| parser(ctx, args.at(0), Parser::finish)),
        // Stops parsing; gives back input not used yet.
        ("detach", 1, |ctx, _, args| {
            parser(ctx, args.at(0), |p, out| {
                p.state = State::Raw;
                p.feed(&[], Answers::Other, out)
            })
        }),
    ]))
}
