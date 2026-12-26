//! Sound for `js/media.js` and `js/webaudio.js`, with the feature `audio`.

use crate::bind::*;
use crate::loader::{fetch_as, is_remote, read_remote, Remote};
use crate::shared::Shared;
use nw_audio::{Change, Graph, Handle, Kind, Mixer, NodeId, Player, Samples, Spectrum, Stream, Wave, decode};
use nw_js::typed::ElemType;
use nw_js::{Args, Context, Host, I, JsResult, Value};
use nw_node::event_loop::{EventLoop, Sender, enter};
use nw_node::util::with_bytes;
use rustc_hash::FxHashMap;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

/// A player, or a node of a graph.
type Source = (u32, NodeId);

/// The sound of a page.
struct Sound {
    mixer: Mixer,
    ended: Sender<Source>,
    /// What to call when a source has come to its end. Only those that play are here, so that the
    /// others can be collected.
    playing: RefCell<FxHashMap<Source, Value>>,
    last: Cell<u32>,
}
impl Sound {
    fn of(ctx: &mut Context) -> JsResult<Rc<Sound>> {
        if let Some(s) = ctx.data::<Sound>() {
            return Ok(s);
        }
        let mixer = Mixer::new(shared(ctx).hooks.shell.sound()).map_err(|e| ctx.error(&e.to_string()))?;
        let ended = EventLoop::of(ctx).channel(|ctx, source| {
            let f = ctx.data::<Sound>().and_then(|s| s.playing.borrow_mut().remove(&source));
            enter(ctx, |ctx| f.map_or(Ok(U), |f| ctx.call(&f, &U, &[])));
        });
        let s = Rc::new(Sound { mixer, ended, playing: RefCell::default(), last: Cell::new(0) });
        ctx.set_data(s.clone());
        Ok(s)
    }
    /// A number for a new player or graph.
    fn number(&self) -> u32 {
        self.last.set(self.last.get() + 1);
        self.last.get()
    }
}

/// The page goes away.
pub fn leave(ctx: &mut Context) {
    if let Some(s) = ctx.data::<Sound>() {
        s.mixer.close();
        drop(s.playing.take());
    }
}

fn host<'a, T: Host>(ctx: &mut Context, args: &'a [Value], i: usize) -> JsResult<&'a T> {
    args.at(i).as_object().and_then(|o| o.host::<T>()).ok_or_else(|| ctx.type_error("Not one of these"))
}
fn made(ctx: &Context, h: impl Host) -> Value {
    ctx.new_host(h, ctx.intr(I::ObjectP)).into()
}

// ------------------------------------------------------------------------------ media elements

struct Playing {
    id: u32,
    sound: Rc<Sound>,
    player: Handle<Player>,
}
impl Host for Playing {}

/// (url, whether pictures must be shown, done(player, duration)). Without arguments if it cannot
/// be played.
fn open(ctx: &mut Context, _: &Value, args: &[Value]) -> R {
    let (url, pictures, done) = (str_arg(ctx, args, 0)?, args.at(1).truthy(), args.at(2).clone());
    let s = shared(ctx);
    let here = (!is_remote(&url)).then(|| fetch_as("Media", &s.hooks, &url));
    let request = if here.is_none() { s.hooks.request_begins(&url, "Media") } else { None };
    let (u, agent) = (url.clone(), s.hooks.user_agent());
    let read = move || {
        let (answer, bytes) = match here {
            Some(b) => (None, b),
            None => {
                let r = read_remote(&u, &agent);
                (Some(r.clone().map(|r| Remote { body: vec![], ..r })), r.and_then(Remote::into_content))
            }
        };
        (answer, bytes.map(|b| Stream::open(b.into()).filter(|s| !(pictures && s.video))))
    };
    EventLoop::of(ctx).spawn_blocking(read, move |ctx, (answer, stream)| {
        let Some(s) = ctx.data::<Shared>() else { return };
        if let Some(a) = answer {
            s.hooks.request_ends(request, a.as_ref());
        }
        let stream = stream.unwrap_or_else(|e| {
            s.failed(ctx, &url, &e);
            None
        });
        enter(ctx, |ctx| {
            let Some(stream) = stream else { return ctx.call(&done, &U, &[]) };
            let (sound, duration) = (Sound::of(ctx)?, stream.duration);
            let (id, ended) = (sound.number(), sound.ended.clone());
            let player = sound.mixer.add(Player::new(stream, move || ended.send((id, Graph::OUTPUT))));
            let player = made(ctx, Playing { id, sound, player });
            ctx.call(&done, &U, &[player, duration.into()])
        });
    });
    Ok(U)
}

pub const MEDIA: Methods = &[
    ("open", 3, open),
    // (player, called at the end)
    ("play", 2, |ctx, _, args| {
        let p = host::<Playing>(ctx, args, 0)?;
        p.sound.playing.borrow_mut().insert((p.id, Graph::OUTPUT), args.at(1).clone());
        p.player.with(Player::play);
        Ok(U)
    }),
    ("pause", 1, |ctx, _, args| {
        let p = host::<Playing>(ctx, args, 0)?;
        p.player.with(Player::pause);
        let f = p.sound.playing.borrow_mut().remove(&(p.id, Graph::OUTPUT));
        drop(f);
        Ok(U)
    }),
    ("seek", 2, |ctx, _, args| {
        let to = num(ctx, args.at(1))?;
        host::<Playing>(ctx, args, 0)?.player.with(|p| p.seek(to));
        Ok(U)
    }),
    ("position", 1, |ctx, _, args| Ok(host::<Playing>(ctx, args, 0)?.player.with(|p| p.position()).into())),
    // (player, volume, whether it starts over, speed, whether that keeps the pitch)
    ("tune", 5, |ctx, _, args| {
        let (volume, speed) = (num(ctx, args.at(1))? as f32, num(ctx, args.at(3))?);
        host::<Playing>(ctx, args, 0)?.player.with(|p| {
            (p.volume, p.looping) = (volume, args.at(2).truthy());
            p.set_speed(speed, args.at(4).truthy());
        });
        Ok(U)
    }),
    // Leads the sound into a node: (player, node)
    ("route", 2, |ctx, _, args| {
        let (p, n) = (host::<Playing>(ctx, args, 0)?, host::<Node>(ctx, args, 1)?);
        p.player.with(|p| p.routed = true);
        n.with(|g, id| {
            if let Some(k) = g.kind(id) {
                *k = Kind::Media(Some(p.player.voice()));
            }
        });
        Ok(U)
    }),
];

// ------------------------------------------------------------------------------ Web Audio

struct Playground {
    id: u32,
    sound: Rc<Sound>,
    graph: Handle<Graph>,
}
struct GraphHost(Rc<Playground>);
impl Host for GraphHost {}

struct Node {
    of: Rc<Playground>,
    id: NodeId,
    spectrum: RefCell<Spectrum>,
}
impl Node {
    fn with<R>(&self, f: impl FnOnce(&mut Graph, NodeId) -> R) -> R {
        self.of.graph.with(|g| f(g, self.id))
    }
}
impl Host for Node {}
impl Drop for Node {
    fn drop(&mut self) {
        self.with(Graph::release);
    }
}

/// Channels as bytes, one after the other.
fn channels(ctx: &mut Context, list: &Value) -> JsResult<Vec<Arc<[f32]>>> {
    let floats = |b: &[u8]| b.as_chunks().0.iter().map(|b| f32::from_ne_bytes(*b)).collect();
    Ok(ctx.list_from_array_like(list)?.iter().filter_map(|c| with_bytes(c, floats)).collect())
}
fn floats(ctx: &Context, v: &[f32]) -> Value {
    ctx.new_typed_array(ElemType::F32, v.iter().flat_map(|s| s.to_ne_bytes()).collect()).into()
}
fn param(v: &Value) -> Option<usize> {
    v.as_f64().map(|n| n as usize)
}
fn optional(v: &Value) -> Option<f64> {
    v.as_f64()
}

pub const GRAPH: Methods = &[
    ("graph", 1, |ctx, _, args| {
        let rate = u32_arg(ctx, args, 0)?;
        let sound = Sound::of(ctx)?;
        let (id, ended) = (sound.number(), sound.ended.clone());
        let graph = sound.mixer.add(Graph::new(rate, move |node| ended.send((id, node))));
        Ok(made(ctx, GraphHost(Rc::new(Playground { id, sound, graph }))))
    }),
    ("run", 2, |ctx, _, args| {
        host::<GraphHost>(ctx, args, 0)?.0.graph.with(|g| g.run(args.at(1).truthy()));
        Ok(U)
    }),
    ("time", 1, |ctx, _, args| Ok(host::<GraphHost>(ctx, args, 0)?.0.graph.with(|g| g.time()).into())),
    // (graph, kind, [params])
    ("node", 3, |ctx, _, args| {
        let of = host::<GraphHost>(ctx, args, 0)?.0.clone();
        let kind = str_arg(ctx, args, 1)?;
        let mut params = Vec::new();
        for v in ctx.list_from_array_like(args.at(2))? {
            params.push(num(ctx, &v)? as f32);
        }
        let id = of.graph.with(|g| {
            let kind = match &*kind {
                "gain" => Kind::Gain,
                "buffer" => Kind::Buffer(Default::default()),
                "oscillator" => Kind::oscillator(Wave::Sine),
                "analyser" => Kind::analyser(),
                "media" => Kind::Media(None),
                _ => return Graph::OUTPUT,
            };
            g.add(kind, &params)
        });
        Ok(made(ctx, Node { of, id, spectrum: RefCell::default() }))
    }),
    // (from, to, number of the param)
    ("connect", 3, |ctx, _, args| {
        let (from, to) = (host::<Node>(ctx, args, 0)?, host::<Node>(ctx, args, 1)?);
        from.with(|g, id| g.connect(id, to.id, param(args.at(2))));
        Ok(U)
    }),
    ("disconnect", 3, |ctx, _, args| {
        let from = host::<Node>(ctx, args, 0)?;
        let to = if args.at(1).is_object() { Some((host::<Node>(ctx, args, 1)?.id, param(args.at(2)))) } else { None };
        from.with(|g, id| g.disconnect(id, to));
        Ok(U)
    }),
    // (node, time, called at the end)
    ("start", 3, |ctx, _, args| {
        let at = num(ctx, args.at(1))?;
        let n = host::<Node>(ctx, args, 0)?;
        n.of.sound.playing.borrow_mut().insert((n.of.id, n.id), args.at(2).clone());
        n.with(|g, id| g.start(id, at));
        Ok(U)
    }),
    ("stop", 2, |ctx, _, args| {
        let at = num(ctx, args.at(1))?;
        host::<Node>(ctx, args, 0)?.with(|g, id| g.stop(id, at));
        Ok(U)
    }),
    // (node, [channels], sample rate, offset and length in seconds)
    ("samples", 5, |ctx, _, args| {
        let (channels, rate, offset) = (channels(ctx, args.at(1))?, u32_arg(ctx, args, 2)?, num(ctx, args.at(3))?);
        let frames = |s: f64| s * rate as f64;
        host::<Node>(ctx, args, 0)?.with(|g, id| {
            if let Some(Kind::Buffer(b)) = g.kind(id) {
                (b.samples, b.at) = (Some(Samples { rate, channels }), frames(offset));
                b.length = optional(args.at(4)).map(frames);
            }
        });
        Ok(U)
    }),
    // (node, start and end in frames)
    ("loop", 3, |ctx, _, args| {
        let range = optional(args.at(1)).zip(optional(args.at(2)));
        host::<Node>(ctx, args, 0)?.with(|g, id| {
            if let Some(Kind::Buffer(b)) = g.kind(id) {
                b.looping = range;
            }
        });
        Ok(U)
    }),
    ("wave", 2, |ctx, _, args| {
        let to = match &*str_arg(ctx, args, 1)? {
            "square" => Wave::Square,
            "sawtooth" => Wave::Sawtooth,
            "triangle" => Wave::Triangle,
            _ => Wave::Sine,
        };
        host::<Node>(ctx, args, 0)?.with(|g, id| {
            if let Some(Kind::Oscillator { wave, .. }) = g.kind(id) {
                *wave = to;
            }
        });
        Ok(U)
    }),
    // (node, param, time or undefined for now, kind of change, value, time constant)
    ("change", 6, |ctx, _, args| {
        let (at, v, constant) = (optional(args.at(2)), num(ctx, args.at(4))? as f32, num(ctx, args.at(5))?);
        let change = match &*str_arg(ctx, args, 3)? {
            "linear" => Change::Linear(v),
            "exponential" => Change::Exponential(v),
            "target" => Change::Target(v, constant),
            _ => Change::Set(v),
        };
        let p = param(args.at(1)).unwrap_or(0);
        host::<Node>(ctx, args, 0)?.with(|g, id| g.change(id, p, at, change));
        Ok(U)
    }),
    // (node, param, time)
    ("cancel", 3, |ctx, _, args| {
        let (p, from) = (param(args.at(1)).unwrap_or(0), num(ctx, args.at(2))?);
        host::<Node>(ctx, args, 0)?.with(|g, id| g.cancel(id, p, from));
        Ok(U)
    }),
    // (node, param, time or undefined for now)
    ("value", 3, |ctx, _, args| {
        let p = param(args.at(1)).unwrap_or(0);
        Ok((host::<Node>(ctx, args, 0)?.with(|g, id| g.value(id, p, optional(args.at(2)))) as f64).into())
    }),
    // The latest samples: (analyser, how many)
    ("history", 2, |ctx, _, args| {
        let length = u32_arg(ctx, args, 1)? as usize;
        let h = host::<Node>(ctx, args, 0)?.with(|g, id| g.history(id, length));
        Ok(floats(ctx, &h))
    }),
    // The strength of the frequencies in dB: (analyser, number of samples, smoothing)
    ("spectrum", 3, |ctx, _, args| {
        let (length, smoothing) = (u32_arg(ctx, args, 1)? as usize, num(ctx, args.at(2))? as f32);
        let n = host::<Node>(ctx, args, 0)?;
        let h = n.with(|g, id| g.history(id, length));
        Ok(floats(ctx, &n.spectrum.borrow_mut().update(&h, smoothing)))
    }),
    // (bytes, sample rate, done([channels] or nothing))
    ("decode", 3, |ctx, _, args| {
        let (bytes, rate, done) = (with_bytes(args.at(0), |b| Arc::<[u8]>::from(b)), u32_arg(ctx, args, 1)?, args.at(2).clone());
        EventLoop::of(ctx).spawn_blocking(
            move || bytes.and_then(|b| decode(b, rate)),
            move |ctx, r| {
                enter(ctx, |ctx| {
                    let list = r.map(|s| s.channels.iter().map(|c| floats(ctx, c)).collect());
                    let list = list.map(|l| ctx.new_array(l).into());
                    ctx.call(&done, &U, list.as_slice())
                });
            },
        );
        Ok(U)
    }),
];
