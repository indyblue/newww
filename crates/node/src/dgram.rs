//! UDP sockets for `node:dgram`. Each has a thread that receives; sending happens right away.

use crate::event_loop::{EventLoop, Pending, enter};
use crate::util::{functions, io_error, string_arg, uint8_array, with_bytes};
use mio::{Events, Interest, Poll, Token, Waker};
use nw_js::{Args, Context, Host, I, JsResult, Object, Value};
use socket2::{Domain, Protocol, SockRef, Socket, Type};
use std::cell::RefCell;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

/// Packets beyond this many bytes are dropped while the event loop is busy, as the system does.
const MAX_WAITING: usize = 16 << 20;

struct Udp {
    socket: UdpSocket,
    receiver: RefCell<Option<Receiver>>,
}
struct Receiver {
    stop: Arc<AtomicBool>,
    waker: Waker,
    channel: u64,
    pending: Pending,
    thread: Option<JoinHandle<()>>,
}
impl Host for Udp {
    fn class_name(&self) -> &'static str {
        "Udp"
    }
}
impl Drop for Receiver {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Its end frees the port, so that the next one can have it right away.
        if self.waker.wake().is_ok()
            && let Some(t) = self.thread.take()
        {
            let _ = t.join();
        }
    }
}

type Packet = io::Result<(Vec<u8>, SocketAddr)>;

fn receive(mut poll: Poll, socket: &mio::net::UdpSocket, stop: &AtomicBool, mut give: impl FnMut(Packet) -> bool) -> io::Result<()> {
    let mut events = Events::with_capacity(4);
    let mut buf = vec![0; 1 << 16];
    loop {
        match poll.poll(&mut events, None) {
            Err(e) if e.kind() != io::ErrorKind::Interrupted => return Err(e),
            _ => {}
        }
        loop {
            if stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            match socket.recv_from(&mut buf) {
                Ok((n, from)) => give(Ok((buf[..n].to_vec(), from))),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                // Such as an unreachable port of a connected socket. The next packet may be fine.
                Err(e) => give(Err(e)),
            };
        }
    }
}

fn udp<'a>(ctx: &mut Context, v: &'a Value) -> JsResult<&'a Udp> {
    v.as_object().and_then(|o| o.host::<Udp>()).ok_or_else(|| ctx.type_error("not a UDP socket"))
}
fn address(ctx: &mut Context, args: &[Value], at: usize) -> JsResult<SocketAddr> {
    let (ip, port) = (string_arg(ctx, args.at(at))?, ctx.to_u32(args.at(at + 1))? as u16);
    let found = match ip.parse::<IpAddr>() {
        Ok(ip) => Some(SocketAddr::new(ip, port)),
        // With a scope, such as `fe80::1%eth0`.
        Err(_) => crate::http_client::resolve(&ip, port).ok().and_then(|l| l.first().copied()),
    };
    found.ok_or_else(|| ctx.type_error(&format!("Invalid IP address: {ip}")))
}
fn address_value(ctx: &mut Context, a: SocketAddr) -> Value {
    let list = vec![a.ip().to_string().into(), if a.is_ipv4() { "IPv4" } else { "IPv6" }.into(), a.port().into()];
    ctx.new_array(list).into()
}
fn check<T>(ctx: &mut Context, call: &str, r: io::Result<T>) -> JsResult<T> {
    r.map_err(|e| io_error(ctx, &e, call, None))
}

fn open(v6: bool, reuse_address: bool, reuse_port: bool, only_v6: bool) -> io::Result<UdpSocket> {
    let s = Socket::new(if v6 { Domain::IPV6 } else { Domain::IPV4 }, Type::DGRAM, Some(Protocol::UDP))?;
    if v6 {
        s.set_only_v6(only_v6)?;
    }
    if reuse_address {
        s.set_reuse_address(true)?;
    }
    #[cfg(all(unix, not(any(target_os = "solaris", target_os = "illumos"))))]
    if reuse_port {
        s.set_reuse_port(true)?;
    }
    #[cfg(not(unix))]
    let _ = reuse_port;
    s.set_nonblocking(true)?;
    Ok(s.into())
}

/// Interface for multicast: an address for IPv4, a number for IPv6, where it may come as `::%2`.
fn interface(v6: bool, name: &str) -> io::Result<(Ipv4Addr, u32)> {
    let bad = || io::Error::from(io::ErrorKind::InvalidInput);
    if !v6 {
        return Ok((if name.is_empty() { Ipv4Addr::UNSPECIFIED } else { name.parse().map_err(|_| bad())? }, 0));
    }
    let scope = name.rsplit_once('%').map_or("0", |s| s.1);
    #[cfg(unix)]
    let named = || nix::net::if_::if_nametoindex(scope).ok();
    #[cfg(not(unix))]
    let named = || None;
    Ok((Ipv4Addr::UNSPECIFIED, scope.parse().ok().or_else(named).ok_or_else(bad)?))
}
fn membership(s: &UdpSocket, group: &str, name: &str, join: bool) -> io::Result<()> {
    let group: IpAddr = group.parse().map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let (v4, index) = interface(group.is_ipv6(), name)?;
    match (group, join) {
        (IpAddr::V4(g), true) => s.join_multicast_v4(&g, &v4),
        (IpAddr::V4(g), false) => s.leave_multicast_v4(&g, &v4),
        (IpAddr::V6(g), true) => s.join_multicast_v6(&g, index),
        (IpAddr::V6(g), false) => s.leave_multicast_v6(&g, index),
    }
}
/// Sets one option, or reads it when `v` is `None`.
fn option(s: &UdpSocket, name: &str, v: Option<u32>) -> io::Result<u32> {
    let r = SockRef::from(s);
    let v6 = s.local_addr().is_ok_and(|a| a.is_ipv6());
    let n = v.unwrap_or(0);
    match (name, v.is_some()) {
        ("broadcast", _) => r.set_broadcast(n != 0)?,
        ("ttl", _) if v6 => r.set_unicast_hops_v6(n)?,
        ("ttl", _) => r.set_ttl_v4(n)?,
        ("multicastTtl", _) if v6 => r.set_multicast_hops_v6(n)?,
        ("multicastTtl", _) => r.set_multicast_ttl_v4(n)?,
        ("multicastLoop", _) if v6 => r.set_multicast_loop_v6(n != 0)?,
        ("multicastLoop", _) => r.set_multicast_loop_v4(n != 0)?,
        ("recvBuffer", true) => r.set_recv_buffer_size(n as usize)?,
        ("recvBuffer", false) => return r.recv_buffer_size().map(|n| n as u32),
        ("sendBuffer", true) => r.set_send_buffer_size(n as usize)?,
        ("sendBuffer", false) => return r.send_buffer_size().map(|n| n as u32),
        _ => return Err(io::ErrorKind::InvalidInput.into()),
    }
    Ok(n)
}

fn send(s: &UdpSocket, data: &[u8], to: Option<SocketAddr>) -> io::Result<usize> {
    let mut tries = 0;
    loop {
        let r = match to {
            Some(a) => s.send_to(data, a),
            None => s.send(data),
        };
        match r {
            // The buffer of the system is full for a moment.
            Err(e) if e.kind() == io::ErrorKind::WouldBlock && tries < 100 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            r => return r,
        }
    }
}

/// Starts to receive: `cb(null, bytes, [ip, family, port])` or `cb(error)`.
fn listen(ctx: &mut Context, u: &Udp, cb: Value) -> io::Result<()> {
    let poll = Poll::new()?;
    let waker = Waker::new(poll.registry(), Token(1))?;
    let mut socket = mio::net::UdpSocket::from_std(u.socket.try_clone()?);
    poll.registry().register(&mut socket, Token(0), Interest::READABLE)?;
    let l = EventLoop::of(ctx);
    let waiting = Arc::new(AtomicUsize::new(0));
    let given = waiting.clone();
    let tx = l.channel(move |ctx: &mut Context, p: Packet| {
        enter(ctx, |ctx| {
            let args = match p {
                Ok((b, from)) => {
                    given.fetch_sub(b.len(), Ordering::Relaxed);
                    vec![Value::Null, uint8_array(ctx, b), address_value(ctx, from)]
                }
                Err(e) => vec![io_error(ctx, &e, "recvmsg", None)],
            };
            ctx.call(&cb, &Value::Undefined, &args)
        });
    });
    let pending = Pending::default();
    pending.set_ref(&l, true);
    let stop = Arc::new(AtomicBool::new(false));
    let (channel, stopped) = (tx.id(), stop.clone());
    let thread = std::thread::Builder::new().name("udp".into()).spawn(move || {
        let end = receive(poll, &socket, &stopped, |p| {
            let size = p.as_ref().map_or(0, |p| p.0.len());
            let fits = waiting.load(Ordering::Relaxed) + size <= MAX_WAITING;
            if fits {
                waiting.fetch_add(size, Ordering::Relaxed);
                tx.send(p);
            }
            fits
        });
        if let Err(e) = end {
            tx.send(Err(e));
        }
    })?;
    *u.receiver.borrow_mut() = Some(Receiver { stop, waker, channel, pending, thread: Some(thread) });
    Ok(())
}

pub(crate) fn native(ctx: &mut Context) -> JsResult<Object> {
    Ok(functions(ctx, &[
        // (IPv6, reuse address, reuse port, only IPv6)
        ("create", 4, |ctx, _, args| {
            let r = open(args.at(0).truthy(), args.at(1).truthy(), args.at(2).truthy(), args.at(3).truthy());
            let socket = check(ctx, "socket", r)?;
            let proto = ctx.intr(I::ObjectP);
            Ok(ctx.new_host(Udp { socket, receiver: RefCell::default() }, proto).into())
        }),
        // (socket, ip, port, callback)
        ("bind", 4, |ctx, _, args| {
            let (u, to) = (udp(ctx, args.at(0))?, address(ctx, args, 1)?);
            let r = SockRef::from(&u.socket).bind(&to.into());
            check(ctx, "bind", r)?;
            let r = listen(ctx, u, args.at(3).clone());
            check(ctx, "bind", r)?;
            Ok(Value::Undefined)
        }),
        ("connect", 3, |ctx, _, args| {
            let (u, to) = (udp(ctx, args.at(0))?, address(ctx, args, 1)?);
            check(ctx, "connect", u.socket.connect(to))?;
            Ok(Value::Undefined)
        }),
        // (socket, bytes, ip | undefined, port)
        ("send", 4, |ctx, _, args| {
            let u = udp(ctx, args.at(0))?;
            let to = if args.at(2).is_nullish() { None } else { Some(address(ctx, args, 2)?) };
            let r = with_bytes(args.at(1), |b| send(&u.socket, b, to)).unwrap_or_else(|| Err(io::ErrorKind::InvalidInput.into()));
            Ok(check(ctx, "send", r)?.into())
        }),
        ("address", 1, |ctx, _, args| {
            let r = udp(ctx, args.at(0))?.socket.local_addr();
            let a = check(ctx, "getsockname", r)?;
            Ok(address_value(ctx, a))
        }),
        ("remote", 1, |ctx, _, args| {
            let r = udp(ctx, args.at(0))?.socket.peer_addr();
            let a = check(ctx, "getpeername", r)?;
            Ok(address_value(ctx, a))
        }),
        // (socket, name, value | undefined)
        ("option", 3, |ctx, _, args| {
            let u = udp(ctx, args.at(0))?;
            let name = string_arg(ctx, args.at(1))?;
            let v = if args.at(2).is_nullish() { None } else { Some(ctx.to_u32(args.at(2))?) };
            Ok((check(ctx, "setsockopt", option(&u.socket, &name, v))? as f64).into())
        }),
        // (socket, group, interface, join)
        ("membership", 4, |ctx, _, args| {
            let u = udp(ctx, args.at(0))?;
            let (group, name) = (string_arg(ctx, args.at(1))?, string_arg(ctx, args.at(2))?);
            check(ctx, "setsockopt", membership(&u.socket, &group, &name, args.at(3).truthy()))?;
            Ok(Value::Undefined)
        }),
        ("multicastInterface", 2, |ctx, _, args| {
            let u = udp(ctx, args.at(0))?;
            let name = string_arg(ctx, args.at(1))?;
            let v6 = u.socket.local_addr().is_ok_and(|a| a.is_ipv6());
            let r = interface(v6, &name).and_then(|(v4, index)| {
                let s = SockRef::from(&u.socket);
                if v6 { s.set_multicast_if_v6(index) } else { s.set_multicast_if_v4(&v4) }
            });
            check(ctx, "setsockopt", r)?;
            Ok(Value::Undefined)
        }),
        ("setRef", 2, |ctx, _, args| {
            let u = udp(ctx, args.at(0))?;
            if let Some(r) = &*u.receiver.borrow() {
                r.pending.set_ref(&EventLoop::of(ctx), args.at(1).truthy());
            }
            Ok(Value::Undefined)
        }),
        ("close", 1, |ctx, _, args| {
            let r = udp(ctx, args.at(0))?.receiver.borrow_mut().take();
            if let Some(r) = r {
                let l = EventLoop::of(ctx);
                r.pending.set_ref(&l, false);
                l.close(r.channel);
            }
            Ok(Value::Undefined)
        }),
    ]))
}
