//! WebSocket client (RFC 6455): one thread reads, one writes. The JS class is in
//! `js/internal/websocket.js`.

use crate::event_loop::{EventLoop, Sender};
use crate::http_client::{self as http, Cancel, Request, Stream};
use crate::url::Url;
use crate::util::{functions, string_arg, with_bytes};
use ring::digest;
use ring::rand::{SecureRandom, SystemRandom};
use nw_js::{Args, Context, Host, JsResult, Object, Value};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::{Arc, Mutex, PoisonError, mpsc};

enum Event {
    /// Selected protocol.
    Open(String),
    Text(String),
    Binary(Vec<u8>),
    /// Bytes handed to the network.
    Sent(usize),
    /// Code, reason, clean, error message.
    Closed(u16, String, bool, Option<String>),
}
enum Out {
    Frame(u8, Vec<u8>),
    Stop,
}

struct Socket {
    out: mpsc::Sender<Out>,
    cancel: Cancel,
}
impl Host for Socket {
    fn class_name(&self) -> &'static str {
        "Socket"
    }
}

/// Reads and writes one connection from two threads. The TLS state is locked only while
/// converting, never while waiting for the network.
#[derive(Clone)]
struct Duplex {
    tcp: Arc<TcpStream>,
    tls: Option<Arc<Mutex<rustls::ClientConnection>>>,
}
impl Read for Duplex {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let Some(tls) = &self.tls else { return (&*self.tcp).read(buf) };
        let mut raw = [0; 16384];
        loop {
            match tls.lock().unwrap_or_else(PoisonError::into_inner).reader().read(buf) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                r => return r,
            }
            let n = (&*self.tcp).read(&mut raw)?;
            if n == 0 {
                return Ok(0);
            }
            let mut c = tls.lock().unwrap_or_else(PoisonError::into_inner);
            let mut data = &raw[..n];
            while !data.is_empty() {
                c.read_tls(&mut data)?;
                c.process_new_packets().map_err(crate::tls::invalid)?;
            }
        }
    }
}
impl Write for Duplex {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let Some(tls) = &self.tls else { return (&*self.tcp).write(buf) };
        let mut c = tls.lock().unwrap_or_else(PoisonError::into_inner);
        let n = c.writer().write(buf)?;
        while c.wants_write() {
            c.write_tls(&mut &*self.tcp)?;
        }
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn random<const N: usize>() -> [u8; N] {
    let mut b = [0; N];
    let _ = SystemRandom::new().fill(&mut b);
    b
}

/// Opens the connection. Returns it with anything the server sent early, and the protocol.
fn handshake(url: &Url, protocols: &str, cookies: Option<u32>, cancel: &Cancel) -> io::Result<(Duplex, Vec<u8>, String)> {
    let host = url.host.clone().unwrap_or_default();
    let mut s = Stream::open(&host, url.port_or_default(), url.scheme == "wss", cancel)?;
    let key = crate::encoding::base64_encode(&random::<16>(), false);
    let mut headers: http::Headers = vec![
        ("connection".into(), "Upgrade".into()),
        ("upgrade".into(), "websocket".into()),
        ("sec-websocket-version".into(), "13".into()),
        ("sec-websocket-key".into(), key.clone()),
    ];
    if !protocols.is_empty() {
        headers.push(("sec-websocket-protocol".into(), protocols.into()));
    }
    http::write_request(&mut s, &Request { method: "GET".into(), url: url.clone(), headers, body: None, cookies })?;
    let mut r = BufReader::new(s);
    let head = http::read_head(&mut r)?;
    if let Some(id) = cookies {
        crate::cookies::store(id, url, &head.headers);
    }
    let want = digest::digest(&digest::SHA1_FOR_LEGACY_USE_ONLY, format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes());
    let accept = http::header(&head.headers, "sec-websocket-accept");
    if head.status != 101 || accept != Some(crate::encoding::base64_encode(want.as_ref(), false).as_str()) {
        return Err(crate::tls::invalid(format!("Unexpected server response: {}", head.status)));
    }
    let protocol = http::header(&head.headers, "sec-websocket-protocol").unwrap_or("").to_string();
    let early = r.buffer().to_vec();
    let d = match r.into_inner() {
        Stream::Plain(t) => Duplex { tcp: Arc::new(t), tls: None },
        Stream::Tls(t) => Duplex { tcp: Arc::new(t.sock), tls: Some(Arc::new(Mutex::new(t.conn))) },
    };
    Ok((d, early, protocol))
}

fn write_frames(mut d: Duplex, rx: &mpsc::Receiver<Out>, tx: &Sender<Event>) {
    let mut closed = false;
    while let Ok(Out::Frame(op, data)) = rx.recv() {
        // Nothing follows a closing frame, not even an answer to the one it brings back.
        if closed {
            continue;
        }
        closed = op == 8;
        let mut f = vec![0x80 | op];
        match data.len() {
            n @ 0..=125 => f.push(0x80 | n as u8),
            n @ 126..=0xFFFF => {
                f.push(0x80 | 126);
                f.extend_from_slice(&(n as u16).to_be_bytes());
            }
            n => {
                f.push(0x80 | 127);
                f.extend_from_slice(&(n as u64).to_be_bytes());
            }
        }
        let mask = random::<4>();
        f.extend_from_slice(&mask);
        f.extend(data.iter().zip(mask.iter().cycle()).map(|(b, m)| b ^ m));
        if d.write_all(&f).is_err() {
            break;
        }
        if op < 8 {
            tx.send(Event::Sent(data.len()));
        }
    }
}

const MAX_MESSAGE: usize = 256 << 20;

/// Reads until the connection ends. Returns the close code and reason if there was one.
fn read_frames(mut r: impl BufRead, out: &mpsc::Sender<Out>, tx: &Sender<Event>) -> io::Result<(u16, String)> {
    let mut message = Vec::new();
    let mut kind = 0;
    loop {
        let mut h = [0; 2];
        r.read_exact(&mut h)?;
        let (fin, op) = (h[0] & 0x80 != 0, h[0] & 15);
        let mut len = (h[1] & 127) as u64;
        if len == 126 {
            let mut b = [0; 2];
            r.read_exact(&mut b)?;
            len = u16::from_be_bytes(b) as u64;
        } else if len == 127 {
            let mut b = [0; 8];
            r.read_exact(&mut b)?;
            len = u64::from_be_bytes(b);
        }
        // Servers never mask, and no extension was negotiated.
        if h[1] & 0x80 != 0 || h[0] & 0x70 != 0 || len as usize > MAX_MESSAGE - message.len().min(MAX_MESSAGE) {
            return Err(crate::tls::invalid("invalid frame"));
        }
        let mut data = vec![0; len as usize];
        r.read_exact(&mut data)?;
        match op {
            0..=2 => {
                if op != 0 {
                    kind = op;
                }
                message.append(&mut data);
                if fin {
                    let m = std::mem::take(&mut message);
                    tx.send(match kind {
                        1 => Event::Text(String::from_utf8(m).map_err(crate::tls::invalid)?),
                        _ => Event::Binary(m),
                    });
                }
            }
            8 => {
                let code = data.first_chunk::<2>().map_or(1005, |c| u16::from_be_bytes(*c));
                let reason = String::from_utf8_lossy(data.get(2..).unwrap_or(&[])).into_owned();
                let _ = out.send(Out::Frame(8, data.get(..2).unwrap_or(&[]).to_vec()));
                return Ok((code, reason));
            }
            9 => drop(out.send(Out::Frame(10, data))),
            _ => {}
        }
    }
}

/// Contexts with a [`crate::fetch::Policy`] use the cookies of the app.
/// `(url, protocols, callback(event, ...))` where event is open, text, binary, sent or close.
fn connect(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let (url, protocols) = (string_arg(ctx, args.at(0))?, string_arg(ctx, args.at(1))?);
    let Some(url) = Url::parse(&url, None) else { return Err(ctx.type_error("Invalid URL")) };
    let cb = args.at(2).clone();
    let l = EventLoop::of(ctx);
    l.add_ref();
    let id = std::rc::Rc::new(std::cell::Cell::new(0));
    let own_id = id.clone();
    let tx = l.channel(move |ctx, e| {
        let args: Vec<Value> = match e {
            Event::Open(p) => vec!["open".into(), p.into()],
            Event::Text(s) => vec!["text".into(), s.into()],
            Event::Binary(b) => vec!["binary".into(), ctx.new_array_buffer(b).into()],
            Event::Sent(n) => vec!["sent".into(), n.into()],
            Event::Closed(code, reason, clean, err) => {
                let l = EventLoop::of(ctx);
                l.drop_ref();
                l.close(own_id.get());
                vec!["close".into(), (code as i32).into(), reason.into(), clean.into(), err.into()]
            }
        };
        if let Err(e) = ctx.call(&cb, &Value::Undefined, &args) {
            crate::event_loop::report_uncaught(ctx, &e);
        }
    });
    id.set(tx.id());
    let (out, rx) = mpsc::channel();
    let cancel = Cancel::default();
    let cookies = ctx.data::<crate::fetch::Policy>().map(|_| crate::cookies::partition(ctx));
    let sock = Socket { out: out.clone(), cancel: cancel.clone() };
    std::thread::spawn(move || {
        let (d, early, protocol) = match handshake(&url, &protocols, cookies, &cancel) {
            Ok(r) => r,
            Err(e) => return tx.send(Event::Closed(1006, String::new(), false, Some(e.to_string()))),
        };
        tx.send(Event::Open(protocol));
        let (d2, tx2) = (d.clone(), tx.clone());
        let writer = std::thread::spawn(move || write_frames(d2, &rx, &tx2));
        let r = read_frames(BufReader::new(io::Cursor::new(early).chain(d.clone())), &out, &tx);
        let _ = out.send(Out::Stop);
        // Lets the closing frame out first, unless the peer has stopped reading.
        let _ = d.tcp.set_write_timeout(Some(std::time::Duration::from_secs(2)));
        let _ = writer.join();
        let _ = d.tcp.shutdown(Shutdown::Both);
        tx.send(match r {
            Ok((code, reason)) => Event::Closed(code, reason, true, None),
            Err(e) => Event::Closed(1006, String::new(), false, Some(e.to_string())),
        });
    });
    let proto = ctx.intr(nw_js::I::ObjectP);
    Ok(ctx.new_host(sock, proto).into())
}
fn socket<'a>(ctx: &mut Context, v: &'a Value) -> JsResult<&'a Socket> {
    match v.as_object().and_then(|o| o.host::<Socket>()) {
        Some(s) => Ok(s),
        None => Err(ctx.type_error("not a socket")),
    }
}

pub(crate) fn native(ctx: &mut Context) -> JsResult<Object> {
    Ok(functions(ctx, &[
        ("connect", 3, connect),
        // (socket, string | bytes); returns the number of bytes queued
        ("send", 2, |ctx, _, args| {
            let s = socket(ctx, args.at(0))?;
            let (op, data) = match args.at(1) {
                Value::String(t) => (1, crate::util::utf8(t)),
                v => (2, with_bytes(v, |b| b.to_vec()).unwrap_or_default()),
            };
            let n = data.len();
            let _ = s.out.send(Out::Frame(op, data));
            Ok(n.into())
        }),
        // (socket, code | undefined, reason)
        ("close", 3, |ctx, _, args| {
            let mut data = Vec::new();
            if let Some(c) = args.at(1).as_f64() {
                data.extend_from_slice(&(c as u16).to_be_bytes());
                data.extend(string_arg(ctx, args.at(2))?.into_bytes());
            }
            let _ = socket(ctx, args.at(0))?.out.send(Out::Frame(8, data));
            Ok(Value::Undefined)
        }),
        ("abort", 1, |ctx, _, args| {
            socket(ctx, args.at(0))?.cancel.cancel();
            Ok(Value::Undefined)
        }),
    ]))
}
