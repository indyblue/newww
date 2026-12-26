//! Sockets. One thread serves all of them with `mio` and reports to the event loops; TLS runs
//! there too. The JS side is `js/net.js` and `js/tls.js`.

use crate::event_loop::{EventLoop, Pending, Sender, enter};
use crate::tls::{self, Check};
use crate::util::{bytes_arg, errno_name, functions, io_error, string_arg, uint8_array, with_bytes};
use mio::net::{TcpListener, TcpStream, UnixListener, UnixStream};
use mio::{Events, Interest, Poll, Token, Waker};
use nw_js::{ALL, Args, Context, Host, I, JsResult, Object, Value};
use rustls::Connection;
use rustls::pki_types::ServerName;
use socket2::{Domain, SockRef, TcpKeepalive, Type};
use std::collections::{HashMap, VecDeque};
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;

/// A connected socket's stream.
enum Stream {
    Tcp(TcpStream),
    Unix(UnixStream),
}
macro_rules! each {
    ($s:expr, $x:ident => $e:expr) => {
        match $s {
            Stream::Tcp($x) => $e,
            Stream::Unix($x) => $e,
        }
    };
}
impl Read for Stream {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        each!(self, s => s.read(b))
    }
}
impl Write for Stream {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        each!(self, s => s.write(b))
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl Stream {
    fn source(&mut self) -> &mut dyn mio::event::Source {
        each!(self, s => s)
    }
    /// Local and remote address, once connected.
    fn ends(&self) -> io::Result<Option<(SocketAddr, SocketAddr)>> {
        match self {
            Stream::Tcp(s) => Ok(Some((s.local_addr()?, s.peer_addr()?))),
            Stream::Unix(_) => Ok(None),
        }
    }
}
enum Listener {
    Tcp(TcpListener),
    Unix(UnixListener, PathBuf),
}
impl Listener {
    fn source(&mut self) -> &mut dyn mio::event::Source {
        match self {
            Listener::Tcp(l) => l,
            Listener::Unix(l, _) => l,
        }
    }
    fn accept(&self) -> io::Result<Stream> {
        match self {
            Listener::Tcp(l) => l.accept().map(|(s, _)| Stream::Tcp(s)),
            Listener::Unix(l, _) => l.accept().map(|(s, _)| Stream::Unix(s)),
        }
    }
}
impl Drop for Listener {
    fn drop(&mut self) {
        if let Listener::Unix(_, path) = self {
            let _ = std::fs::remove_file(path);
        }
    }
}

type Ends = Option<(SocketAddr, SocketAddr)>;
/// What JS hears about a socket or listener.
enum Event {
    Connect(Ends),
    Accept(Stream, Ends),
    /// The TLS handshake is done.
    Secure(Secure),
    Data(Vec<u8>),
    End,
    /// This many more writes have been handed to the system.
    Wrote(u32),
    /// The socket is gone. With the operation that failed, and a code of our own for TLS.
    Error(io::Error, &'static str, Option<&'static str>),
}
struct Secure {
    alpn: Option<Vec<u8>>,
    protocol: &'static str,
    cipher: String,
    server_name: Option<String>,
    /// The chain of the other side, its own certificate first.
    certificates: Vec<Vec<u8>>,
    /// What is wrong with it: a code and a text.
    problem: Option<(&'static str, String)>,
}
/// Settings of a server, or of the client side of one connection.
#[derive(Clone)]
enum TlsConfig {
    Server(Arc<rustls::ServerConfig>, Option<Check>),
    Client(Arc<rustls::ClientConfig>, Check, ServerName<'static>),
}
impl Host for TlsConfig {}

enum Command {
    Connect(Stream, Sender<Event>),
    Adopt(Stream, Sender<Event>),
    Listen(Listener, Sender<Event>),
    Write(Vec<u8>),
    Shutdown,
    Read(bool),
    Tls(Box<Connection>, Option<Check>),
    /// The certificate of the server is fine.
    Proceed,
    NoDelay(bool),
    /// On or off, with the seconds of silence before the first probe (0: as the system has it).
    KeepAlive(bool, u32),
    /// Closing is to tell the other side that something went wrong.
    Reset,
    /// Answers when it is done.
    Close(SyncSender<()>),
}

struct Socket {
    io: Stream,
    tx: Sender<Event>,
    tls: Option<Box<Connection>>,
    check: Option<Check>,
    /// Nothing is sent, not even the end of the handshake, until JS has looked at the certificate.
    held: bool,
    out: VecDeque<Vec<u8>>,
    /// How much of the first chunk in `out` is written.
    written: usize,
    /// Writes that TLS has taken but not sent.
    in_tls: u32,
    connecting: bool,
    reading: bool,
    readable: bool,
    writable: bool,
    secure: bool,
    ended: bool,
    shutdown: Option<bool>,
}
type Failure = (io::Error, &'static str, Option<&'static str>);

fn would_block(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::WouldBlock)
}

impl Socket {
    fn new(io: Stream, tx: Sender<Event>, connecting: bool) -> Socket {
        Socket {
            io,
            tx,
            tls: None,
            check: None,
            held: false,
            out: VecDeque::new(),
            written: 0,
            in_tls: 0,
            connecting,
            reading: false,
            readable: false,
            writable: false,
            secure: false,
            ended: false,
            shutdown: None,
        }
    }
    /// Does whatever is possible now. True if there may be more to read right away.
    fn step(&mut self, buf: &mut [u8]) -> Result<bool, Failure> {
        if self.connecting {
            if !self.writable {
                return Ok(false);
            }
            let error = each!(&self.io, s => s.take_error());
            if let Some(e) = error.unwrap_or_else(Some) {
                return Err((e, "connect", None));
            }
            match self.io.ends() {
                Ok(ends) => {
                    self.connecting = false;
                    self.tx.send(Event::Connect(ends));
                }
                Err(e) if e.kind() == io::ErrorKind::NotConnected => return Ok(false),
                Err(e) => return Err((e, "connect", None)),
            }
        }
        self.write().map_err(|e| (e, "write", None))?;
        let more = self.read(buf)?;
        // Reading may have produced TLS records to send.
        if self.tls.is_some() {
            self.write().map_err(|e| (e, "write", None))?;
        }
        Ok(more)
    }

    fn write(&mut self) -> io::Result<()> {
        if self.held {
            return Ok(());
        }
        let mut done = 0;
        if let Some(tls) = &mut self.tls {
            for b in self.out.drain(..) {
                tls.writer().write_all(&b)?;
                self.in_tls += 1;
            }
            if self.shutdown == Some(false) && !tls.is_handshaking() {
                tls.send_close_notify();
            }
            while self.writable && tls.wants_write() {
                match tls.write_tls(&mut self.io) {
                    Ok(_) => {}
                    Err(e) if would_block(&e) => self.writable = false,
                    Err(e) => return Err(e),
                }
            }
            if !tls.wants_write() && !tls.is_handshaking() {
                done = std::mem::take(&mut self.in_tls);
            }
        } else {
            while let Some(b) = self.out.front().filter(|_| self.writable) {
                match self.io.write(&b[self.written..]) {
                    Ok(n) => {
                        self.written += n;
                        if self.written == b.len() {
                            self.out.pop_front();
                            self.written = 0;
                            done += 1;
                        }
                    }
                    Err(e) if would_block(&e) => self.writable = false,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(e) => return Err(e),
                }
            }
        }
        if done > 0 {
            self.tx.send(Event::Wrote(done));
        }
        let idle = self.out.is_empty() && self.tls.as_ref().is_none_or(|t| !t.wants_write() && !t.is_handshaking());
        if self.shutdown == Some(false) && idle {
            self.shutdown = Some(true);
            // Fails when the other side is gone already, which reading will tell.
            let _ = each!(&self.io, s => s.shutdown(Shutdown::Write));
        }
        Ok(())
    }

    fn read(&mut self, buf: &mut [u8]) -> Result<bool, Failure> {
        // A few rounds, so that one busy socket cannot hold up the others.
        for _ in 0..8 {
            let wanted = self.reading || self.tls.as_ref().is_some_and(|t| t.is_handshaking());
            if !wanted || !self.readable || self.ended {
                return Ok(false);
            }
            if self.tls.is_some() {
                self.read_tls(buf)?;
                continue;
            }
            match self.io.read(buf) {
                Ok(0) => {
                    self.ended = true;
                    self.tx.send(Event::End);
                }
                Ok(n) => self.tx.send(Event::Data(buf[..n].to_vec())),
                Err(e) if would_block(&e) => self.readable = false,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err((e, "read", None)),
            }
        }
        Ok(true)
    }
    fn read_tls(&mut self, buf: &mut [u8]) -> Result<(), Failure> {
        let Some(tls) = &mut self.tls else { return Ok(()) };
        let mut eof = false;
        match tls.read_tls(&mut self.io) {
            Ok(0) => eof = true,
            Ok(_) => {}
            Err(e) if would_block(&e) => {
                self.readable = false;
                return Ok(());
            }
            Err(e) => return Err((e, "read", None)),
        }
        let state = match tls.process_new_packets() {
            Ok(s) => s,
            Err(e) => {
                // Tell the other side why.
                let _ = tls.write_tls(&mut self.io);
                let code = tls_code(&e);
                return Err((tls::invalid(e), "tls", Some(code)));
            }
        };
        if !self.secure && !tls.is_handshaking() {
            self.secure = true;
            self.held = matches!(**tls, Connection::Client(_));
            self.tx.send(Event::Secure(secure(tls, self.check.as_ref())));
        }
        let mut left = state.plaintext_bytes_to_read();
        while left > 0 {
            let n = tls.reader().read(buf).unwrap_or(0);
            if n == 0 {
                break;
            }
            left -= n;
            self.tx.send(Event::Data(buf[..n].to_vec()));
        }
        if eof && !self.secure {
            let e = io::Error::new(io::ErrorKind::ConnectionReset, "Client network socket disconnected before secure TLS connection was established");
            return Err((e, "read", None));
        }
        if eof || state.peer_has_closed() {
            self.ended = true;
            self.tx.send(Event::End);
        }
        Ok(())
    }
}
fn secure(c: &Connection, check: Option<&Check>) -> Secure {
    let chain = c.peer_certificates().unwrap_or_default();
    Secure {
        alpn: c.alpn_protocol().map(<[u8]>::to_vec),
        protocol: match c.protocol_version() {
            Some(rustls::ProtocolVersion::TLSv1_3) => "TLSv1.3",
            _ => "TLSv1.2",
        },
        cipher: c.negotiated_cipher_suite().and_then(|s| s.suite().as_str()).unwrap_or_default().replace("TLS13_", "TLS_"),
        server_name: match c {
            Connection::Server(s) => s.server_name().map(ToString::to_string),
            Connection::Client(_) => None,
        },
        certificates: chain.iter().map(|c| c.to_vec()).collect(),
        problem: check.and_then(|c| c.run(chain).err()).map(|e| (tls_code(&e), e.to_string())),
    }
}
/// Node's (that is, OpenSSL's) names for what can be wrong with a certificate.
fn tls_code(e: &rustls::Error) -> &'static str {
    use rustls::CertificateError as C;
    match e {
        rustls::Error::InvalidCertificate(c) => match c {
            C::Expired | C::ExpiredContext { .. } => "CERT_HAS_EXPIRED",
            C::NotValidYet | C::NotValidYetContext { .. } => "CERT_NOT_YET_VALID",
            C::UnknownIssuer => "UNABLE_TO_VERIFY_LEAF_SIGNATURE",
            C::InvalidPurpose | C::InvalidPurposeContext { .. } => "INVALID_PURPOSE",
            _ => "CERT_REJECTED",
        },
        rustls::Error::AlertReceived(_) => "ERR_SSL_ALERT",
        _ => "EPROTO",
    }
}

// ---------------------------------------------------------------- the thread

enum Entry {
    Socket(Box<Socket>),
    Listener(Listener, Sender<Event>),
}
struct Shared {
    commands: Mutex<Vec<(usize, Command)>>,
    waker: Waker,
}
const WAKE: Token = Token(0);
static NEXT: AtomicUsize = AtomicUsize::new(1);
static SHARED: LazyLock<io::Result<Shared>> = LazyLock::new(|| {
    let poll = Poll::new()?;
    let shared = Shared { commands: Mutex::default(), waker: Waker::new(poll.registry(), WAKE)? };
    std::thread::Builder::new().name("nw-net".into()).spawn(move || serve(poll))?;
    Ok(shared)
});
fn send(id: usize, c: Command) {
    if let Ok(s) = &*SHARED {
        s.commands.lock().unwrap_or_else(PoisonError::into_inner).push((id, c));
        let _ = s.waker.wake();
    }
}
/// Fails if there is no thread to serve sockets.
fn start(ctx: &mut Context) -> JsResult<usize> {
    match &*SHARED {
        Ok(_) => Ok(NEXT.fetch_add(1, Ordering::Relaxed)),
        Err(e) => {
            let e = io::Error::from(e.kind());
            Err(io_error(ctx, &e, "socket", None))
        }
    }
}

fn serve(mut poll: Poll) {
    let Ok(shared) = &*SHARED else { return };
    let mut events = Events::with_capacity(1024);
    let mut entries: HashMap<usize, Entry> = HashMap::new();
    let mut buf = vec![0; 65536];
    // Sockets to look at, whether or not the system has news about them.
    let mut busy: Vec<usize> = Vec::new();
    loop {
        let timeout = (!busy.is_empty()).then_some(Duration::ZERO);
        match poll.poll(&mut events, timeout) {
            Err(e) if e.kind() != io::ErrorKind::Interrupted => return,
            _ => {}
        }
        for e in &events {
            let id = e.token().0;
            if let Some(Entry::Socket(s)) = entries.get_mut(&id) {
                s.readable |= e.is_readable() || e.is_read_closed() || e.is_error();
                s.writable |= e.is_writable() || e.is_write_closed() || e.is_error();
            }
            busy.push(id);
        }
        let commands = std::mem::take(&mut *shared.commands.lock().unwrap_or_else(PoisonError::into_inner));
        for (id, c) in commands {
            command(&poll, &mut entries, id, c);
            busy.push(id);
        }
        busy.sort_unstable();
        busy.dedup();
        for id in std::mem::take(&mut busy) {
            let failed = match entries.get_mut(&id) {
                Some(Entry::Socket(s)) => match s.step(&mut buf) {
                    Ok(more) => {
                        if more {
                            busy.push(id);
                        }
                        None
                    }
                    Err(f) => Some((s.tx.clone(), f)),
                },
                Some(Entry::Listener(l, tx)) => {
                    loop {
                        match l.accept() {
                            Ok(s) => {
                                let ends = s.ends().unwrap_or(None);
                                tx.send(Event::Accept(s, ends));
                            }
                            Err(e) if matches!(e.kind(), io::ErrorKind::ConnectionAborted | io::ErrorKind::Interrupted) => {}
                            // Out of descriptors: the next connection brings another try.
                            Err(_) => break,
                        }
                    }
                    None
                }
                None => None,
            };
            if let Some((tx, (e, what, code))) = failed {
                entries.remove(&id);
                tx.send(Event::Error(e, what, code));
            }
        }
    }
}
fn command(poll: &Poll, entries: &mut HashMap<usize, Entry>, id: usize, c: Command) {
    let both = Interest::READABLE | Interest::WRITABLE;
    let registered = match c {
        Command::Connect(mut s, tx) => {
            let r = poll.registry().register(s.source(), Token(id), both);
            entries.insert(id, Entry::Socket(Box::new(Socket::new(s, tx.clone(), true))));
            r.map_err(|e| (e, tx))
        }
        Command::Adopt(mut s, tx) => {
            let r = poll.registry().register(s.source(), Token(id), both);
            entries.insert(id, Entry::Socket(Box::new(Socket::new(s, tx.clone(), false))));
            r.map_err(|e| (e, tx))
        }
        Command::Listen(mut l, tx) => {
            let r = poll.registry().register(l.source(), Token(id), Interest::READABLE);
            entries.insert(id, Entry::Listener(l, tx.clone()));
            r.map_err(|e| (e, tx))
        }
        Command::Close(done) => {
            // What was written before closing is sent, as far as the system takes it now.
            if let Some(Entry::Socket(s)) = entries.get_mut(&id)
                && !s.connecting
            {
                let _ = s.write();
            }
            // Dropping closes the descriptor, which also ends its registration.
            entries.remove(&id);
            let _ = done.send(());
            Ok(())
        }
        c => {
            if let Some(Entry::Socket(s)) = entries.get_mut(&id) {
                match c {
                    Command::Write(b) => s.out.push_back(b),
                    Command::Shutdown => s.shutdown = s.shutdown.or(Some(false)),
                    Command::Read(on) => s.reading = on,
                    Command::Tls(mut t, check) => {
                        t.set_buffer_limit(None);
                        s.tls = Some(t);
                        s.check = check;
                    }
                    Command::Proceed => s.held = false,
                    Command::NoDelay(on) => {
                        if let Stream::Tcp(t) = &s.io {
                            let _ = t.set_nodelay(on);
                        }
                    }
                    Command::KeepAlive(on, secs) => {
                        if let Stream::Tcp(t) = &s.io {
                            let sock = SockRef::from(t);
                            let _ = if on && secs > 0 {
                                sock.set_tcp_keepalive(&TcpKeepalive::new().with_time(Duration::from_secs(secs.into())))
                            } else {
                                sock.set_keepalive(on)
                            };
                        }
                    }
                    Command::Reset => {
                        if let Stream::Tcp(t) = &s.io {
                            let _ = SockRef::from(t).set_linger(Some(Duration::ZERO));
                        }
                    }
                    _ => {}
                }
            }
            Ok(())
        }
    };
    if let Err((e, tx)) = registered {
        entries.remove(&id);
        tx.send(Event::Error(e, "socket", None));
    }
}

// ---------------------------------------------------------------- binding

/// A socket or listener as JS holds it.
struct Handle {
    id: usize,
    listener: bool,
    channel: u64,
    pending: Pending,
}
impl Host for Handle {}

/// Makes the JS handle whose events go to `cb(event, ...)`, and tells the thread about it.
fn open(ctx: &mut Context, id: usize, cb: Value, c: impl FnOnce(Sender<Event>) -> Command) -> Value {
    let l = EventLoop::of(ctx);
    let own = cb.clone();
    let tx = l.channel(move |ctx: &mut Context, e: Event| {
        enter(ctx, |ctx| {
            let args = event(ctx, &own, e)?;
            ctx.call(&own, &Value::Undefined, &args)
        });
    });
    let pending = Pending::default();
    pending.set_ref(&l, true);
    let c = c(tx.clone());
    let h = Handle { id, listener: matches!(c, Command::Listen(..)), channel: tx.id(), pending };
    send(id, c);
    ctx.new_host(h, ctx.intr(I::ObjectP)).into()
}
fn ends_value(ctx: &mut Context, e: Ends) -> Value {
    let Some((local, remote)) = e else { return Value::Undefined };
    let list = [local, remote].into_iter().flat_map(|a| [Value::from(a.ip().to_canonical().to_string()), a.port().into()]);
    // An IPv4 peer of a dual-stack listener shows as `::ffff:1.2.3.4` in Node.
    let mapped = matches!(remote, SocketAddr::V6(a) if a.ip().to_ipv4_mapped().is_some());
    let mut list: Vec<Value> = list.collect();
    if mapped {
        list[0] = format!("::ffff:{}", local.ip().to_canonical()).into();
        list[2] = format!("::ffff:{}", remote.ip().to_canonical()).into();
    }
    list.push(if remote.is_ipv4() { "IPv4" } else { "IPv6" }.into());
    ctx.new_array(list).into()
}
fn event(ctx: &mut Context, cb: &Value, e: Event) -> JsResult<Vec<Value>> {
    Ok(match e {
        Event::Connect(ends) => vec!["connect".into(), ends_value(ctx, ends)],
        // The handler of the new socket is what the listener's handler returns for "accept".
        Event::Accept(s, ends) => {
            let ends = ends_value(ctx, ends);
            let handler = ctx.call(cb, &Value::Undefined, &["accept".into(), ends])?;
            if handler.is_nullish() {
                return Ok(vec!["dropped".into()]);
            }
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let h = open(ctx, id, handler, |tx| Command::Adopt(s, tx));
            vec!["accepted".into(), h]
        }
        Event::Secure(s) => {
            let o = ctx.new_object();
            let alpn = s.alpn.map_or(Value::FALSE, |a| String::from_utf8_lossy(&a).into_owned().into());
            ctx.def(&o, "alpn", alpn, ALL);
            ctx.def(&o, "protocol", s.protocol, ALL);
            ctx.def(&o, "cipher", s.cipher, ALL);
            ctx.def(&o, "servername", s.server_name, ALL);
            let chain = s.certificates.into_iter().map(|c| uint8_array(ctx, c)).collect();
            let chain = ctx.new_array(chain);
            ctx.def(&o, "certificates", chain, ALL);
            if let Some((code, text)) = s.problem {
                let e = crate::util::coded_error(ctx, code, &text);
                ctx.def(&o, "problem", e, ALL);
            }
            vec!["secure".into(), o.into()]
        }
        Event::Data(b) => vec!["data".into(), uint8_array(ctx, b)],
        Event::End => vec!["end".into()],
        Event::Wrote(n) => vec!["wrote".into(), n.into()],
        Event::Error(e, what, code) => {
            let err = match code {
                Some(c) => crate::util::coded_error(ctx, c, &e.to_string()),
                // The text of our own errors, but the code of their kind.
                None if e.raw_os_error().is_none() => {
                    let (code, text) = errno_name(&e);
                    let text = if e.get_ref().is_some() { e.to_string() } else { text.to_string() };
                    crate::util::coded_error(ctx, code, &text)
                }
                None => io_error(ctx, &e, what, None),
            };
            vec!["error".into(), err]
        }
    })
}
fn handle<'a>(ctx: &mut Context, v: &'a Value) -> JsResult<&'a Handle> {
    match v.as_object().and_then(|o| o.host::<Handle>()) {
        Some(h) => Ok(h),
        None => Err(ctx.type_error("not a socket handle")),
    }
}


/// Bytes of an optional property holding PEM text: a string, a buffer, or an array of them.
fn pem(ctx: &mut Context, o: &Object, name: &str) -> JsResult<Option<Vec<u8>>> {
    let v = ctx.get(o, name)?;
    if v.is_nullish() {
        return Ok(None);
    }
    let parts = match &v {
        Value::Object(a) if a.is_array() => ctx.list_from_array_like(&v)?,
        _ => vec![v],
    };
    let mut out = Vec::new();
    for p in parts {
        out.extend(bytes_arg(ctx, &p)?);
        out.push(b'\n');
    }
    Ok(Some(out))
}
fn alpn(ctx: &mut Context, o: &Object) -> JsResult<Vec<Vec<u8>>> {
    let v = ctx.get(o, "ALPNProtocols")?;
    if v.is_nullish() {
        return Ok(Vec::new());
    }
    ctx.list_from_array_like(&v)?.iter().map(|p| bytes_arg(ctx, p)).collect()
}
fn tls_error(ctx: &mut Context, e: &io::Error) -> Value {
    crate::util::coded_error(ctx, "ERR_TLS_INVALID_CONTEXT", &e.to_string())
}

pub(crate) fn native(ctx: &mut Context) -> JsResult<Object> {
    Ok(functions(ctx, &[
        // (address, port, callback, own address?, own port?)
        ("connect", 3, |ctx, _, args| {
            let (ip, port) = (string_arg(ctx, args.at(0))?, ctx.to_u32(args.at(1))? as u16);
            let addr = address(ctx, &ip, port)?;
            let own = if args.at(3).is_nullish() {
                None
            } else {
                let (ip, port) = (string_arg(ctx, args.at(3))?, ctx.to_u32(args.at(4))? as u16);
                Some(address(ctx, &ip, port)?)
            };
            let id = start(ctx)?;
            let s = match own {
                Some(own) => connect_from(own, addr),
                None => TcpStream::connect(addr),
            };
            let s = s.map_err(|e| io_error(ctx, &e, "connect", None))?;
            Ok(open(ctx, id, args.at(2).clone(), |tx| Command::Connect(Stream::Tcp(s), tx)))
        }),
        ("connectPath", 2, |ctx, _, args| {
            let path = string_arg(ctx, args.at(0))?;
            let id = start(ctx)?;
            let s = unix_connect(&path).map_err(|e| io_error(ctx, &e, "connect", Some(&path)))?;
            Ok(open(ctx, id, args.at(1).clone(), |tx| Command::Connect(Stream::Unix(s), tx)))
        }),
        // (address, port, callback, whether others may listen there too, whether to refuse IPv4 on ::)
        // -> [handle, address, port, family]
        ("listen", 5, |ctx, _, args| {
            let (ip, port) = (string_arg(ctx, args.at(0))?, ctx.to_u32(args.at(1))? as u16);
            let addr = address(ctx, &ip, port)?;
            let id = start(ctx)?;
            let bound = listen(addr, args.at(3).truthy(), args.at(4).truthy()).and_then(|l| Ok((l.local_addr()?, l)));
            let (own, l) = bound.map_err(|e| io_error(ctx, &e, "listen", None))?;
            let h = open(ctx, id, args.at(2).clone(), |tx| Command::Listen(Listener::Tcp(l), tx));
            let family = if own.is_ipv4() { "IPv4" } else { "IPv6" };
            Ok(ctx.new_array(vec![h, own.ip().to_string().into(), own.port().into(), family.into()]).into())
        }),
        ("listenPath", 2, |ctx, _, args| {
            let path = string_arg(ctx, args.at(0))?;
            let id = start(ctx)?;
            let l = UnixListener::bind(&path).map_err(|e| io_error(ctx, &e, "listen", Some(&path)))?;
            Ok(open(ctx, id, args.at(1).clone(), |tx| Command::Listen(Listener::Unix(l, path.into()), tx)))
        }),
        ("write", 2, |ctx, _, args| {
            let id = handle(ctx, args.at(0))?.id;
            send(id, Command::Write(with_bytes(args.at(1), <[u8]>::to_vec).unwrap_or_default()));
            Ok(Value::Undefined)
        }),
        // Ends the writing side after what has been written.
        ("shutdown", 1, |ctx, _, args| {
            send(handle(ctx, args.at(0))?.id, Command::Shutdown);
            Ok(Value::Undefined)
        }),
        ("read", 2, |ctx, _, args| {
            send(handle(ctx, args.at(0))?.id, Command::Read(args.at(1).truthy()));
            Ok(Value::Undefined)
        }),
        ("setNoDelay", 2, |ctx, _, args| {
            send(handle(ctx, args.at(0))?.id, Command::NoDelay(args.at(1).truthy()));
            Ok(Value::Undefined)
        }),
        ("setKeepAlive", 3, |ctx, _, args| {
            let secs = ctx.to_u32(args.at(2))?;
            send(handle(ctx, args.at(0))?.id, Command::KeepAlive(args.at(1).truthy(), secs));
            Ok(Value::Undefined)
        }),
        // To be followed by `close`.
        ("reset", 1, |ctx, _, args| {
            send(handle(ctx, args.at(0))?.id, Command::Reset);
            Ok(Value::Undefined)
        }),
        ("setRef", 2, |ctx, _, args| {
            let l = EventLoop::of(ctx);
            handle(ctx, args.at(0))?.pending.set_ref(&l, args.at(1).truthy());
            Ok(Value::Undefined)
        }),
        ("close", 1, |ctx, _, args| {
            let l = EventLoop::of(ctx);
            let h = handle(ctx, args.at(0))?;
            let (tx, rx) = sync_channel(1);
            send(h.id, Command::Close(tx));
            // The address of a listener must be free when this returns.
            if h.listener {
                let _ = rx.recv();
            }
            h.pending.finish(&l);
            l.close(h.channel);
            Ok(Value::Undefined)
        }),
        // ({ ca, cert, key, ALPNProtocols, only: the only TLS version, requestCert }, name of the server (for a client))
        // -> settings for `startTls`
        ("tlsConfig", 2, |ctx, _, args| {
            let Value::Object(o) = args.at(0) else { return Err(ctx.type_error("options expected")) };
            let only = match ctx.get(o, "only")? {
                Value::Undefined => None,
                v if &*string_arg(ctx, &v)? == "TLSv1.2" => Some(&rustls::version::TLS12),
                _ => Some(&rustls::version::TLS13),
            };
            let options = tls::Options {
                ca: pem(ctx, o, "ca")?,
                identity: pem(ctx, o, "cert")?.zip(pem(ctx, o, "key")?),
                alpn: alpn(ctx, o)?,
                request_cert: ctx.get(o, "requestCert")?.truthy(),
                only,
            };
            let config = if args.at(1).is_nullish() {
                tls::server(&options).map(|(c, check)| TlsConfig::Server(c, check))
            } else {
                let name = string_arg(ctx, args.at(1))?;
                tls::client(&options, &name).and_then(|(c, check)| Ok(TlsConfig::Client(c, check, tls::server_name(&name)?)))
            };
            match config {
                Ok(c) => Ok(ctx.new_host(c, ctx.intr(I::ObjectP)).into()),
                Err(e) => Err(tls_error(ctx, &e)),
            }
        }),
        // (handle, settings)
        ("startTls", 2, |ctx, _, args| {
            let id = handle(ctx, args.at(0))?.id;
            let conn = match args.at(1).as_object().and_then(|o| o.host::<TlsConfig>()).cloned() {
                Some(TlsConfig::Server(c, check)) => rustls::ServerConnection::new(c).map(|c| (c.into(), check)),
                Some(TlsConfig::Client(c, check, name)) => rustls::ClientConnection::new(c, name).map(|c| (c.into(), Some(check))),
                None => return Err(ctx.type_error("not TLS settings")),
            };
            match conn {
                Ok((c, check)) => send(id, Command::Tls(Box::new(c), check)),
                Err(e) => return Err(tls_error(ctx, &tls::invalid(e))),
            }
            Ok(Value::Undefined)
        }),
        ("proceed", 1, |ctx, _, args| {
            send(handle(ctx, args.at(0))?.id, Command::Proceed);
            Ok(Value::Undefined)
        }),
        // The certificate authorities trusted by default.
        ("rootCertificates", 0, |ctx, _, _| {
            let list = webpki_root_certs::TLS_SERVER_ROOT_CERTS.iter().map(|c| uint8_array(ctx, c.to_vec())).collect();
            Ok(ctx.new_array(list).into())
        }),
        // Two connected sockets: (callback of the first, callback of the second) -> [handle, handle]
        ("pair", 2, |ctx, _, args| {
            let (a, b) = UnixStream::pair().map_err(|e| io_error(ctx, &e, "socketpair", None))?;
            let mut ends = Vec::new();
            for (s, cb) in [(a, args.at(0)), (b, args.at(1))] {
                let id = start(ctx)?;
                ends.push(open(ctx, id, cb.clone(), |tx| Command::Adopt(Stream::Unix(s), tx)));
            }
            Ok(ctx.new_array(ends).into())
        }),
        // (host, callback(error, [address, ...])) with IPv6 and IPv4 alternating
        ("lookup", 2, |ctx, _, args| {
            let host = string_arg(ctx, args.at(0))?;
            let cb = args.at(1).clone();
            let name = host.clone();
            EventLoop::of(ctx).spawn_blocking(move || crate::http_client::resolve(&host, 0), move |ctx: &mut Context, r| {
                let args = match r {
                    Ok(l) => {
                        let mut l: Vec<String> = l.iter().map(|a| a.ip().to_string()).collect();
                        let mut seen = std::collections::HashSet::new();
                        l.retain(|a| seen.insert(a.clone()));
                        [Value::Null, ctx.new_array(l.into_iter().map(Into::into).collect()).into()]
                    }
                    Err(_) => {
                        let e = crate::util::coded_error(ctx, "ENOTFOUND", &format!("getaddrinfo ENOTFOUND {name}"));
                        if let Value::Object(o) = &e {
                            ctx.def(o, "errno", -3008, ALL);
                            ctx.def(o, "syscall", "getaddrinfo", ALL);
                            ctx.def(o, "hostname", name, ALL);
                        }
                        [e, Value::Undefined]
                    }
                };
                enter(ctx, |ctx| ctx.call(&cb, &Value::Undefined, &args));
            });
            Ok(Value::Undefined)
        }),
        // 4, 6 or 0
        ("isIP", 1, |ctx, _, args| {
            let s = string_arg(ctx, args.at(0))?;
            // Only IPv6 addresses may name an interface.
            let is_name = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':'));
            let s = s.split_once('%').filter(|x| x.0.contains(':') && is_name(x.1)).map_or(s.as_str(), |x| x.0);
            Ok(match s.parse::<std::net::IpAddr>() {
                Ok(std::net::IpAddr::V4(_)) => 4,
                Ok(_) => 6,
                Err(_) => 0,
            }
            .into())
        }),
    ]))
}
fn listen(at: SocketAddr, reuse_port: bool, only_v6: bool) -> io::Result<TcpListener> {
    if !reuse_port && !only_v6 {
        return TcpListener::bind(at);
    }
    let s = socket2::Socket::new(Domain::for_address(at), Type::STREAM, None)?;
    s.set_nonblocking(true)?;
    s.set_reuse_address(true)?;
    s.set_reuse_port(reuse_port)?;
    if at.is_ipv6() {
        s.set_only_v6(only_v6)?;
    }
    s.bind(&at.into())?;
    s.listen(1024)?;
    Ok(TcpListener::from_std(s.into()))
}
fn connect_from(own: SocketAddr, to: SocketAddr) -> io::Result<TcpStream> {
    let s = socket2::Socket::new(Domain::for_address(to), Type::STREAM, None)?;
    s.set_nonblocking(true)?;
    s.bind(&own.into())?;
    match s.connect(&to.into()) {
        Err(e) if e.raw_os_error() != Some(nix::errno::Errno::EINPROGRESS as i32) => Err(e),
        _ => Ok(TcpStream::from_std(s.into())),
    }
}
/// A leading zero byte means a name outside of the file system, which only Linux has.
fn unix_connect(path: &str) -> io::Result<UnixStream> {
    #[cfg(target_os = "linux")]
    if let Some(name) = path.strip_prefix('\0') {
        use std::os::linux::net::SocketAddrExt;
        return UnixStream::connect_addr(&std::os::unix::net::SocketAddr::from_abstract_name(name)?);
    }
    UnixStream::connect(path)
}
fn address(ctx: &mut Context, ip: &str, port: u16) -> JsResult<SocketAddr> {
    match crate::http_client::resolve(ip, port).ok().and_then(|l| l.first().copied()) {
        Some(a) => Ok(a),
        None => Err(io_error(ctx, &io::ErrorKind::AddrNotAvailable.into(), "connect", None)),
    }
}
