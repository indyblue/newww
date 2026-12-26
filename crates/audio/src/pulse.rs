//! A client for PulseAudio's native protocol, which PipeWire speaks as well: one stream that plays.
//!
//! Every packet has a head of five numbers: length, channel, offset (two) and flags. On channel
//! `!0` go commands, whose values each have a letter for their type in front; on the channel of a
//! stream goes its sound.

use crate::sink::Sink;
use crate::{Frame, RATE};
use std::io::{self, Error, ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

/// The oldest version that takes properties, so that mixers can show a name.
const VERSION: u32 = 13;
const CONTROL: u32 = !0;
/// Commands
const ERROR: u32 = 0;
const REPLY: u32 = 2;
const CREATE_PLAYBACK_STREAM: u32 = 3;
const AUTH: u32 = 8;
const SET_CLIENT_NAME: u32 = 9;
const REQUEST: u32 = 61;
const PLAYBACK_STREAM_KILLED: u32 = 64;

const FLOAT32LE: u8 = 5;
const FRAME: usize = size_of::<Frame>();
/// How much sound the server holds: 40 ms.
const BUFFER: u32 = RATE / 25 * FRAME as u32;
/// A server that says nothing for so long is taken for gone.
const PATIENCE: Duration = Duration::from_secs(3);

pub struct Pulse {
    socket: UnixStream,
    channel: u32,
    /// Bytes the server wants.
    wanted: usize,
}

fn env(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}
fn socket() -> Option<PathBuf> {
    if let Some(server) = env("PULSE_SERVER") {
        // Only this computer: `/path`, `unix:/path` or `{machine}unix:/path`.
        let server = server.to_str()?.rsplit('}').next()?.to_owned();
        return Some(server.strip_prefix("unix:").unwrap_or(&server).into());
    }
    env("PULSE_RUNTIME_PATH").or_else(|| env("XDG_RUNTIME_DIR").map(|d| d.join("pulse"))).map(|d| d.join("native"))
}
/// The secret by which PulseAudio knows its user. PipeWire does not ask.
fn cookie() -> Vec<u8> {
    let home = |file: &str| env("HOME").map(|h| h.join(file));
    let places = [env("PULSE_COOKIE"), home(".config/pulse/cookie"), home(".pulse-cookie")];
    places.into_iter().flatten().find_map(|p| std::fs::read(p).ok()).filter(|c| c.len() == 256).unwrap_or_else(|| vec![0; 256])
}

/// The values of a command.
struct Message(Vec<u8>);
impl Message {
    fn new(command: u32, tag: u32) -> Message {
        Message(Vec::new()).number(command).number(tag)
    }
    fn raw(mut self, tag: u8, bytes: &[u8]) -> Message {
        self.0.push(tag);
        self.0.extend(bytes);
        self
    }
    fn number(self, n: u32) -> Message {
        self.raw(b'L', &n.to_be_bytes())
    }
    fn flags(self, list: &[bool]) -> Message {
        list.iter().fold(self, |m, on| m.raw(if *on { b'1' } else { b'0' }, &[]))
    }
    fn text(self, s: &str) -> Message {
        self.raw(b't', s.as_bytes()).zero()
    }
    fn zero(mut self) -> Message {
        self.0.push(0);
        self
    }
    fn bytes(self, b: &[u8]) -> Message {
        self.raw(b'x', &(b.len() as u32).to_be_bytes()).append(b)
    }
    fn append(mut self, b: &[u8]) -> Message {
        self.0.extend(b);
        self
    }
    fn properties(self, list: &[(&str, &str)]) -> Message {
        let all = list.iter().fold(self.raw(b'P', &[]), |m, (name, value)| {
            let value = [value.as_bytes(), &[0]].concat();
            m.text(name).number(value.len() as u32).bytes(&value)
        });
        all.raw(b'N', &[])
    }
}
/// The numbers at the start of a command. Those with other values in between are not needed.
fn numbers(message: &[u8]) -> Vec<u32> {
    let (values, _) = message.as_chunks();
    values.iter().map_while(|&[tag, a, b, c, d]| (tag == b'L').then(|| u32::from_be_bytes([a, b, c, d]))).collect()
}
fn protocol() -> Error {
    Error::new(ErrorKind::InvalidData, "not the protocol of PulseAudio")
}

impl Pulse {
    pub fn connect(app: &str) -> io::Result<Pulse> {
        let path = socket().ok_or(ErrorKind::NotFound)?;
        Pulse::open(UnixStream::connect(path)?, app)
    }
    fn open(socket: UnixStream, app: &str) -> io::Result<Pulse> {
        socket.set_read_timeout(Some(PATIENCE))?;
        socket.set_write_timeout(Some(PATIENCE))?;
        let mut p = Pulse { socket, channel: CONTROL, wanted: 0 };
        p.ask(Message::new(AUTH, 0).number(VERSION).bytes(&cookie()))?;
        p.ask(Message::new(SET_CLIENT_NAME, 1).properties(&[("application.name", app)]))?;
        let spec = [&[FLOAT32LE, 2][..], &RATE.to_be_bytes()].concat();
        let full = 0x10000u32.to_be_bytes();
        let stream = Message::new(CREATE_PLAYBACK_STREAM, 2)
            .raw(b'a', &spec)
            // Two channels: front left and front right.
            .raw(b'm', &[2, 1, 2])
            // Any output.
            .number(!0)
            .raw(b'N', &[])
            // The buffer: at most, whether to wait, as a rule, before playing, at least per request.
            .number(!0)
            .flags(&[false])
            .number(BUFFER)
            .number(0)
            .number(!0)
            // With no other stream in step, at full volume.
            .number(0)
            .raw(b'v', &[&[2], &full[..], &full].concat())
            // Seven wishes about conversion and moving; muted; latency as asked for.
            .flags(&[false; 8])
            .flags(&[true])
            .properties(&[("media.name", "Audio")]);
        let reply = p.ask(stream)?;
        let [channel, _, wanted, ..] = reply[..] else { return Err(protocol()) };
        (p.channel, p.wanted) = (channel, wanted as usize);
        Ok(p)
    }
    fn send(&mut self, channel: u32, content: &[u8]) -> io::Result<()> {
        let head = [content.len() as u32, channel, 0, 0, 0].map(u32::to_be_bytes);
        self.socket.write_all(&[head.as_flattened(), content].concat())
    }
    /// Reads one command: its number, tag and what follows.
    fn receive(&mut self) -> io::Result<Vec<u32>> {
        let mut head = [0; 20];
        self.socket.read_exact(&mut head)?;
        let word = |i: usize| u32::from_be_bytes([head[i], head[i + 1], head[i + 2], head[i + 3]]);
        // Nothing a server says is long.
        if word(4) != CONTROL || word(0) > 1 << 20 {
            return Err(protocol());
        }
        let mut content = vec![0; word(0) as usize];
        self.socket.read_exact(&mut content)?;
        let command = numbers(&content);
        match command[..] {
            [REQUEST, _, channel, bytes, ..] if channel == self.channel => self.wanted += bytes as usize,
            [PLAYBACK_STREAM_KILLED, ..] => return Err(ErrorKind::BrokenPipe.into()),
            _ => {}
        }
        Ok(command)
    }
    /// Sends a command and returns the numbers of the reply.
    fn ask(&mut self, m: Message) -> io::Result<Vec<u32>> {
        let tag = numbers(&m.0)[1];
        self.send(CONTROL, &m.0)?;
        loop {
            match self.receive()?[..] {
                [REPLY, t, ref rest @ ..] if t == tag => return Ok(rest.to_vec()),
                [ERROR, t, ..] if t == tag => return Err(Error::other("the sound server refused")),
                _ => {}
            }
        }
    }
}

impl Sink for Pulse {
    fn write(&mut self, frames: &[Frame]) -> io::Result<()> {
        let bytes: Vec<u8> = frames.as_flattened().iter().flat_map(|s| s.to_le_bytes()).collect();
        while self.wanted < bytes.len() {
            self.receive()?;
        }
        self.wanted -= bytes.len();
        self.send(self.channel, &bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads a packet and returns its channel and content.
    fn packet(s: &mut UnixStream) -> (u32, Vec<u8>) {
        let mut head = [0; 20];
        s.read_exact(&mut head).unwrap();
        let mut content = vec![0; u32::from_be_bytes(head[..4].try_into().unwrap()) as usize];
        s.read_exact(&mut content).unwrap();
        (u32::from_be_bytes(head[4..8].try_into().unwrap()), content)
    }

    #[test]
    fn speaks_with_a_server() {
        let (client, socket) = UnixStream::pair().unwrap();
        let server = std::thread::spawn(move || {
            let mut server = Pulse { socket, channel: CONTROL, wanted: 0 };
            for (tag, command) in [AUTH, SET_CLIENT_NAME, CREATE_PLAYBACK_STREAM].into_iter().enumerate() {
                let (channel, content) = packet(&mut server.socket);
                assert_eq!((channel, &numbers(&content)[..2]), (CONTROL, &[command, tag as u32][..]));
                let reply = Message::new(REPLY, tag as u32);
                // The stream is number 7 and wants two frames.
                let reply = if command == CREATE_PLAYBACK_STREAM { reply.number(7).number(1).number(16) } else { reply };
                server.send(CONTROL, &reply.0).unwrap();
            }
            let first = packet(&mut server.socket);
            server.send(CONTROL, &Message::new(REQUEST, !0).number(7).number(8).0).unwrap();
            let second = packet(&mut server.socket);
            server.send(CONTROL, &Message::new(PLAYBACK_STREAM_KILLED, !0).number(7).0).unwrap();
            [first, second]
        });
        let mut p = Pulse::open(client, "test").unwrap();
        p.write(&[[0.5, -0.5]; 2]).unwrap();
        p.write(&[[1.0, 0.0]]).unwrap();
        assert!(p.write(&[[0.0; 2]]).is_err());
        let sound = |f: &[f32]| (7, f.iter().flat_map(|s| s.to_le_bytes()).collect::<Vec<u8>>());
        assert_eq!(server.join().unwrap(), [sound(&[0.5, -0.5, 0.5, -0.5]), sound(&[1.0, 0.0])]);
    }
}
