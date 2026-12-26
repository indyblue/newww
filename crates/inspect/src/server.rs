//! HTTP for the list of targets, and one WebSocket (RFC 6455) per client.

use crate::Registry;
use ring::digest;
use serde_json::{Value as Json, json};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Shutdown, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

/// For the client of a target.
pub(crate) enum Out {
    Text(String),
    Pong(Vec<u8>),
    Close,
}

/// Takes what a target sends. Does nothing once the client is gone.
pub(crate) type Send = Arc<dyn Fn(Out) + std::marker::Send + Sync>;

/// From the client of a target. The number tells clients apart.
pub(crate) enum In {
    Connect(u64, Send),
    Message(u64, String),
    Disconnect(u64),
}

const MAX_HEAD: u64 = 16 << 10;
const MAX_MESSAGE: usize = 256 << 20;

pub(crate) fn run(listener: &TcpListener, registry: &Arc<Registry>) {
    for s in listener.incoming().flatten() {
        let r = registry.clone();
        // A client that breaks the protocol just loses its connection.
        std::thread::spawn(move || serve(s, &r));
    }
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

/// Web pages may reach this port under a name of their own, but cannot fake the header.
fn is_local(host: &str) -> bool {
    let name = host.rsplit_once(':').filter(|(_, port)| port.bytes().all(|b| b.is_ascii_digit())).map_or(host, |h| h.0);
    let ip = name.trim_start_matches('[').trim_end_matches(']').parse::<IpAddr>();
    name.eq_ignore_ascii_case("localhost") || ip.is_ok()
}

fn serve(mut s: TcpStream, registry: &Registry) -> io::Result<()> {
    s.set_nodelay(true)?;
    s.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut r = BufReader::new(s.try_clone()?);
    let mut head = r.by_ref().take(MAX_HEAD).lines();
    let request = head.next().ok_or_else(invalid)??;
    let (mut host, mut key) = (String::new(), None);
    for line in head {
        let line = line?;
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else { return Err(invalid()) };
        match name.to_ascii_lowercase().as_str() {
            "host" => host = value.trim().into(),
            "sec-websocket-key" => key = Some(value.trim().to_string()),
            _ => {}
        }
    }
    if !is_local(&host) {
        return s.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    }
    let path = request.split(' ').nth(1).ok_or_else(invalid)?;
    let path = path.split('?').next().unwrap_or(path);
    if let Some(key) = key {
        return websocket(s, r, &key, path.rsplit('/').next().unwrap_or(""), registry);
    }
    let body = match path.trim_end_matches('/') {
        "/json" | "/json/list" => Some(Json::from(registry.list(&host))),
        "/json/version" => Some(json!({ "Browser": concat!("newww/", env!("CARGO_PKG_VERSION")), "Protocol-Version": "1.3" })),
        _ => None,
    };
    let (status, body) = body.map_or(("404 Not Found", String::new()), |b| ("200 OK", format!("{b:#}")));
    write!(s, "HTTP/1.1 {status}\r\nContent-Type: application/json; charset=UTF-8\r\nCache-Control: no-cache\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
}

fn websocket(mut s: TcpStream, mut r: BufReader<TcpStream>, key: &str, id: &str, registry: &Registry) -> io::Result<()> {
    let Some(target) = registry.find(id) else {
        return s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    };
    let accept = digest::digest(&digest::SHA1_FOR_LEGACY_USE_ONLY, format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes());
    let accept = nw_node::encoding::base64_encode(accept.as_ref(), false);
    write!(s, "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n")?;
    s.set_read_timeout(None)?;
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let _ = write_frames(&s, &rx);
        let _ = s.shutdown(Shutdown::Both);
    });
    let (client, out) = (registry.next_client(), tx.clone());
    eprintln!("Debugger attached.");
    target.push(In::Connect(client, Arc::new(move |o| drop(out.send(o)))));
    while let Ok(Some(text)) = read_message(&mut r, &tx) {
        target.push(In::Message(client, text));
    }
    target.push(In::Disconnect(client));
    let _ = tx.send(Out::Close);
    Ok(())
}

fn write_frames(mut s: &TcpStream, rx: &Receiver<Out>) -> io::Result<()> {
    for out in rx {
        let (op, data) = match out {
            Out::Text(t) => (1, t.into_bytes()),
            Out::Pong(d) => (10, d),
            Out::Close => (8, Vec::new()),
        };
        let mut f = vec![0x80 | op];
        match data.len() {
            n @ 0..=125 => f.push(n as u8),
            n @ 126..=0xFFFF => {
                f.push(126);
                f.extend_from_slice(&(n as u16).to_be_bytes());
            }
            n => {
                f.push(127);
                f.extend_from_slice(&(n as u64).to_be_bytes());
            }
        }
        f.extend_from_slice(&data);
        s.write_all(&f)?;
        if op == 8 {
            break;
        }
    }
    Ok(())
}

/// None at the end of the connection.
fn read_message(r: &mut impl Read, tx: &Sender<Out>) -> io::Result<Option<String>> {
    let mut message = Vec::new();
    loop {
        let mut h = [0; 2];
        r.read_exact(&mut h)?;
        let (last, op) = (h[0] & 0x80 != 0, h[0] & 15);
        let len = match h[1] & 127 {
            126 => {
                let mut b = [0; 2];
                r.read_exact(&mut b)?;
                u16::from_be_bytes(b) as usize
            }
            127 => {
                let mut b = [0; 8];
                r.read_exact(&mut b)?;
                u64::from_be_bytes(b) as usize
            }
            n => n as usize,
        };
        // Clients always mask, and no extension was negotiated.
        if h[1] & 0x80 == 0 || h[0] & 0x70 != 0 || len > MAX_MESSAGE - message.len() {
            return Err(invalid());
        }
        let mut mask = [0; 4];
        r.read_exact(&mut mask)?;
        let mut data = vec![0; len];
        r.read_exact(&mut data)?;
        data.iter_mut().zip(mask.iter().cycle()).for_each(|(b, m)| *b ^= m);
        match op {
            0..=2 => {
                message.append(&mut data);
                if last {
                    return String::from_utf8(message).map(Some).map_err(|_| invalid());
                }
            }
            8 => return Ok(None),
            9 => drop(tx.send(Out::Pong(data))),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::is_local;

    #[test]
    fn hosts() {
        for h in ["localhost:9229", "127.0.0.1:9229", "127.0.0.1", "[::1]:9229", "LocalHost"] {
            assert!(is_local(h), "{h}");
        }
        for h in ["", "evil.example:9229", "localhost.evil.example", "127.0.0.1.evil.example:9229"] {
            assert!(!is_local(h), "{h}");
        }
    }
}
