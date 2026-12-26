//! Blocking HTTP/1.1 client for `fetch` and the WebSocket handshake. Runs on pool threads.

use crate::tls;
use crate::url::Url;
use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

pub type Headers = Vec<(String, String)>;

pub fn header<'a>(h: &'a Headers, name: &str) -> Option<&'a str> {
    h.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
}

/// Interrupts a request from another thread by closing its socket.
#[derive(Clone, Default)]
pub struct Cancel(Arc<Mutex<(bool, Option<TcpStream>)>>);
impl Cancel {
    pub fn cancel(&self) {
        let mut s = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        s.0 = true;
        if let Some(t) = s.1.take() {
            let _ = t.shutdown(Shutdown::Both);
        }
    }
    fn watch(&self, t: Option<&TcpStream>) -> io::Result<()> {
        let mut s = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if s.0 {
            return Err(io::Error::new(io::ErrorKind::ConnectionAborted, "aborted"));
        }
        s.1 = t.map(TcpStream::try_clone).transpose()?;
        Ok(())
    }
}

/// Addresses of a host, alternating between IPv6 and IPv4.
pub fn resolve(host: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    let all: Vec<SocketAddr> = (host, port)
        .to_socket_addrs()
        .map_err(|_| io::Error::new(io::ErrorKind::NotFound, format!("getaddrinfo ENOTFOUND {host}")))?
        .collect();
    let (v6, v4): (Vec<_>, Vec<_>) = all.into_iter().partition(SocketAddr::is_ipv6);
    let mut out = Vec::new();
    for i in 0..v6.len().max(v4.len()) {
        out.extend(v6.get(i).into_iter().chain(v4.get(i)));
    }
    Ok(out)
}
/// Connects to the first address that answers.
pub fn connect(host: &str, port: u16) -> io::Result<TcpStream> {
    let addrs = resolve(host, port)?;
    let mut last = io::Error::new(io::ErrorKind::NotFound, format!("no address for {host}"));
    for (i, a) in addrs.iter().enumerate() {
        // Move on quickly while there are alternatives, as unreachable IPv6 is common.
        let wait = if i + 1 < addrs.len() { 2 } else { 30 };
        match TcpStream::connect_timeout(a, Duration::from_secs(wait)) {
            Ok(s) => {
                let _ = s.set_nodelay(true);
                return Ok(s);
            }
            Err(e) => last = e,
        }
    }
    Err(last)
}

pub enum Stream {
    Plain(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
}
impl Stream {
    pub fn open(host: &str, port: u16, secure: bool, cancel: &Cancel) -> io::Result<Stream> {
        cancel.watch(None)?;
        let tcp = connect(host, port)?;
        cancel.watch(Some(&tcp))?;
        if !secure {
            return Ok(Stream::Plain(tcp));
        }
        let conn = rustls::ClientConnection::new(tls::default_client()?, tls::server_name(host)?).map_err(tls::invalid)?;
        Ok(Stream::Tls(Box::new(rustls::StreamOwned::new(conn, tcp))))
    }
    pub fn tcp(&self) -> &TcpStream {
        match self {
            Stream::Plain(t) => t,
            Stream::Tls(t) => &t.sock,
        }
    }
}
impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Stream::Plain(t) => t.read(buf),
            // Many servers close without a TLS goodbye; framing tells whether data is missing.
            Stream::Tls(t) => t.read(buf).or_else(|e| if e.kind() == io::ErrorKind::UnexpectedEof { Ok(0) } else { Err(e) }),
        }
    }
}
impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Stream::Plain(t) => t.write(buf),
            Stream::Tls(t) => t.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Stream::Plain(t) => t.flush(),
            Stream::Tls(t) => t.flush(),
        }
    }
}

type Conn = BufReader<Stream>;
type PoolKey = (bool, String, u16);
type Idle = HashMap<PoolKey, Vec<(Conn, Instant)>>;
static IDLE: Mutex<Option<Idle>> = Mutex::new(None);
const KEEP: Duration = Duration::from_secs(15);

fn take_idle(key: &PoolKey) -> Option<Conn> {
    let mut idle = IDLE.lock().unwrap_or_else(PoisonError::into_inner);
    let map = idle.get_or_insert_default();
    map.retain(|_, l| {
        l.retain(|(_, t)| t.elapsed() < KEEP);
        !l.is_empty()
    });
    map.get_mut(key)?.pop().map(|c| c.0)
}
fn put_idle(key: PoolKey, c: Conn) {
    let mut idle = IDLE.lock().unwrap_or_else(PoisonError::into_inner);
    idle.get_or_insert_default().entry(key).or_default().push((c, Instant::now()));
}

#[derive(Clone)]
pub struct Head {
    pub status: u16,
    pub reason: String,
    pub headers: Headers,
    /// Whether the server speaks at least HTTP/1.1.
    pub http11: bool,
}

/// Reads a response head, up to and including the blank line.
pub fn read_head(r: &mut impl BufRead) -> io::Result<Head> {
    let mut buf = Vec::new();
    loop {
        let n = r.read_until(b'\n', &mut buf)?;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "other side closed"));
        }
        if buf.ends_with(b"\r\n\r\n") || buf.ends_with(b"\n\n") {
            break;
        }
        if buf.len() > 1 << 18 {
            return Err(tls::invalid("response headers too large"));
        }
    }
    let mut fields = [httparse::EMPTY_HEADER; 256];
    let mut res = httparse::Response::new(&mut fields);
    httparse::ParserConfig::default()
        .allow_spaces_after_header_name_in_responses(true)
        .parse_response(&mut res, &buf)
        .map_err(tls::invalid)?;
    let latin1 = |b: &[u8]| b.iter().map(|b| *b as char).collect::<String>();
    Ok(Head {
        status: res.code.unwrap_or(0),
        reason: res.reason.unwrap_or("").into(),
        headers: res.headers.iter().map(|h| (h.name.to_string(), latin1(h.value))).collect(),
        http11: res.version == Some(1),
    })
}

enum Framing {
    Length(u64),
    /// Bytes left in the current chunk; None before a chunk's size line.
    Chunked(Option<u64>),
    UntilClose,
    Done,
}

/// Response body, as sent, without transfer coding.
struct RawBody {
    conn: Option<Conn>,
    framing: Framing,
    /// Where to return the connection when the body ends.
    reuse: Option<PoolKey>,
    cancel: Cancel,
}
impl RawBody {
    fn finish(&mut self) {
        self.framing = Framing::Done;
        let _ = self.cancel.watch(None);
        if let (Some(c), Some(k)) = (self.conn.take(), self.reuse.take())
            && c.buffer().is_empty()
        {
            put_idle(k, c);
        }
    }
}
impl Read for RawBody {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let Some(c) = &mut self.conn else { return Ok(0) };
        let cut = || io::Error::new(io::ErrorKind::UnexpectedEof, "terminated: other side closed");
        match &mut self.framing {
            Framing::Done => Ok(0),
            Framing::UntilClose => {
                let n = c.read(buf)?;
                if n == 0 {
                    self.finish();
                }
                Ok(n)
            }
            Framing::Length(left) => {
                let max = buf.len().min(usize::try_from(*left).unwrap_or(usize::MAX));
                let n = c.read(&mut buf[..max])?;
                if n == 0 && *left > 0 {
                    return Err(cut());
                }
                *left -= n as u64;
                if *left == 0 {
                    self.finish();
                }
                Ok(n)
            }
            Framing::Chunked(left) => {
                let size = match left {
                    Some(n) => *n,
                    None => {
                        let mut line = String::new();
                        c.read_line(&mut line)?;
                        let hex = line.split(';').next().unwrap_or("").trim();
                        let n = u64::from_str_radix(hex, 16).map_err(|_| if line.is_empty() { cut() } else { tls::invalid("bad chunk size") })?;
                        if n == 0 {
                            // Trailers, up to a blank line.
                            while line.trim_end() != "" {
                                line.clear();
                                c.read_line(&mut line)?;
                            }
                            self.finish();
                            return Ok(0);
                        }
                        n
                    }
                };
                let max = buf.len().min(usize::try_from(size).unwrap_or(usize::MAX));
                let n = c.read(&mut buf[..max])?;
                if n == 0 {
                    return Err(cut());
                }
                *left = Some(size - n as u64);
                if size == n as u64 {
                    let mut crlf = String::new();
                    c.read_line(&mut crlf)?;
                    *left = None;
                }
                Ok(n)
            }
        }
    }
}

/// Decoded response body. Dropping it early closes the connection.
pub struct Body(Box<dyn Read + Send>);
impl Read for Body {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

pub struct Request {
    pub method: String,
    pub url: Url,
    pub headers: Headers,
    pub body: Option<Vec<u8>>,
    /// Cookie partition, if credentials are enabled. A `cookie` among the headers goes first.
    pub cookies: Option<u32>,
}
pub struct Response {
    pub head: Head,
    pub url: Url,
    pub redirected: bool,
    pub body: Body,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Redirect {
    Follow,
    Error,
    Manual,
}

pub fn write_request(out: &mut impl Write, r: &Request) -> io::Result<()> {
    let mut s = format!("{} {} HTTP/1.1\r\n", r.method, r.url.request_target());
    let mut add = |k: &str, v: &str| {
        s.push_str(k);
        s.push_str(": ");
        s.push_str(v);
        s.push_str("\r\n");
    };
    if header(&r.headers, "host").is_none() {
        add("host", &r.url.host_port());
    }
    for (k, v) in &r.headers {
        add(k, v);
    }
    if let Some(id) = r.cookies
        && header(&r.headers, "cookie").is_none()
        && let Some(v) = crate::cookies::header(id, &r.url)
    {
        add("cookie", &v);
    }
    for (k, v) in [("accept", "*/*"), ("user-agent", "node"), ("accept-encoding", "gzip, deflate, br"), ("connection", "keep-alive")] {
        if header(&r.headers, k).is_none() {
            add(k, v);
        }
    }
    if r.url.host.is_some() && !r.url.username.is_empty() && header(&r.headers, "authorization").is_none() {
        let mut cred = crate::url::percent_decode(r.url.username.as_bytes());
        cred.push(b':');
        cred.extend(crate::url::percent_decode(r.url.password.as_bytes()));
        add("authorization", &format!("Basic {}", crate::encoding::base64_encode(&cred, false)));
    }
    match &r.body {
        Some(b) => add("content-length", &b.len().to_string()),
        None if matches!(r.method.as_str(), "POST" | "PUT" | "PATCH") => add("content-length", "0"),
        None => {}
    }
    s.push_str("\r\n");
    // Header values are Latin-1 on the wire.
    let mut bytes: Vec<u8> = s.chars().map(|c| u8::try_from(c as u32).unwrap_or(b'?')).collect();
    // One write for the usual small request; the rest follows in place.
    let body = r.body.as_deref().unwrap_or(&[]);
    if body.len() < 1 << 16 {
        bytes.extend_from_slice(body);
        out.write_all(&bytes)?;
    } else {
        out.write_all(&bytes)?;
        out.write_all(body)?;
    }
    out.flush()
}

/// One request and its response head, without following redirects.
fn exchange(r: &Request, cancel: &Cancel) -> io::Result<(Head, Conn)> {
    let secure = r.url.scheme == "https";
    let host = r.url.host.clone().unwrap_or_default();
    let key = (secure, host.clone(), r.url.port_or_default());
    let attempt = |mut c: Conn| -> io::Result<(Head, Conn)> {
        write_request(c.get_mut(), r)?;
        loop {
            let head = read_head(&mut c)?;
            // Skip informational responses.
            if head.status >= 200 || head.status == 101 {
                return Ok((head, c));
            }
        }
    };
    // The server may have closed an idle connection; then try once more with a fresh one.
    if let Some(c) = take_idle(&key) {
        cancel.watch(Some(c.get_ref().tcp()))?;
        if let Ok(r) = attempt(c) {
            return Ok(r);
        }
    }
    attempt(BufReader::with_capacity(1 << 14, Stream::open(&host, key.2, secure, cancel)?))
}

/// Performs a request. Blocks until the response head has arrived.
pub fn send(mut r: Request, redirect: Redirect, cancel: &Cancel) -> io::Result<Response> {
    let mut hops = 0;
    loop {
        if r.url.scheme != "http" && r.url.scheme != "https" {
            return Err(tls::invalid(format!("unknown scheme '{}:'", r.url.scheme)));
        }
        let (head, conn) = exchange(&r, cancel)?;
        if let Some(id) = r.cookies {
            crate::cookies::store(id, &r.url, &head.headers);
        }
        let mut body = raw_body(&r, &head, conn, cancel.clone());
        let to = header(&head.headers, "location").filter(|_| matches!(head.status, 301 | 302 | 303 | 307 | 308));
        let Some(to) = to.filter(|_| redirect != Redirect::Manual) else {
            let body = decode(&r, &head, body);
            return Ok(Response { head, url: r.url, redirected: hops > 0, body });
        };
        if redirect == Redirect::Error {
            return Err(tls::invalid("unexpected redirect"));
        }
        hops += 1;
        if hops > 20 {
            return Err(tls::invalid("redirect count exceeded"));
        }
        let mut next = Url::parse(to, Some(&r.url)).ok_or_else(|| tls::invalid(format!("invalid redirect URL '{to}'")))?;
        next.fragment = next.fragment.or_else(|| r.url.fragment.clone());
        // Drain a short body, so that the connection can be reused.
        let _ = io::copy(&mut (&mut body).take(1 << 16), &mut io::sink());
        if (head.status == 303 && r.method != "HEAD") || (matches!(head.status, 301 | 302) && r.method == "POST") {
            r.method = "GET".into();
            r.body = None;
            r.headers.retain(|(k, _)| !k.to_ascii_lowercase().starts_with("content-"));
        }
        if next.origin() != r.url.origin() {
            let private = ["authorization", "cookie", "proxy-authorization", "host"];
            r.headers.retain(|(k, _)| !private.contains(&k.to_ascii_lowercase().as_str()));
        }
        r.url = next;
    }
}

fn raw_body(r: &Request, head: &Head, conn: Conn, cancel: Cancel) -> RawBody {
    let h = |n| header(&head.headers, n);
    let framing = if r.method == "HEAD" || matches!(head.status, 204 | 304) {
        Framing::Done
    } else if h("transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked")) {
        Framing::Chunked(None)
    } else {
        match h("content-length").and_then(|v| v.trim().parse().ok()) {
            Some(0) => Framing::Done,
            Some(n) => Framing::Length(n),
            None => Framing::UntilClose,
        }
    };
    let close = h("connection").map_or(!head.http11, |v| v.to_ascii_lowercase().contains("close"));
    let reuse = (!close && !matches!(framing, Framing::UntilClose))
        .then(|| (r.url.scheme == "https", r.url.host.clone().unwrap_or_default(), r.url.port_or_default()));
    let mut b = RawBody { conn: Some(conn), framing, reuse, cancel };
    if let Framing::Done = b.framing {
        b.finish();
    }
    b
}
fn decode(r: &Request, head: &Head, body: RawBody) -> Body {
    let coding = header(&head.headers, "content-encoding").unwrap_or("").trim().to_ascii_lowercase();
    if r.method == "HEAD" || matches!(body.framing, Framing::Done) {
        return Body(Box::new(body));
    }
    match coding.as_str() {
        "br" => Body(Box::new(brotli_decompressor::Decompressor::new(body, 1 << 12))),
        "gzip" | "x-gzip" => Body(Box::new(flate2::read::MultiGzDecoder::new(body))),
        "deflate" => {
            // Meant to be zlib, but some servers send raw deflate.
            let mut b = BufReader::new(body);
            match b.fill_buf() {
                Ok([first, ..]) if first & 0x0F != 8 => Body(Box::new(flate2::read::DeflateDecoder::new(b))),
                _ => Body(Box::new(flate2::read::ZlibDecoder::new(b))),
            }
        }
        _ => Body(Box::new(body)),
    }
}
