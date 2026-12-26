//! The graph of Web Audio. It is worked out in blocks: every node asks its inputs for their part.

use crate::decode::Samples;
use crate::mixer::Voice;
use crate::param::{Change, Param};
use crate::player::Player;
use crate::resample::Resampler;
use crate::{Frame, RATE};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};

pub const BLOCK: usize = 128;
type Block = [Frame; BLOCK];
const SILENCE: Block = [[0.0; 2]; BLOCK];
/// The longest stretch of sound an analyser can look at.
const HISTORY: usize = 32768;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NodeId(u32);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Wave {
    Sine,
    Square,
    Sawtooth,
    Triangle,
}

/// What a node does. Its params are numbered in the order given here.
pub enum Kind {
    /// What is heard.
    Output,
    /// Params: gain.
    Gain,
    /// Params: playback rate, detune.
    Buffer(Playing),
    /// Params: frequency, detune.
    Oscillator { wave: Wave, phase: f64 },
    Analyser(VecDeque<f32>),
    /// The sound of a media element, once it has some.
    Media(Option<Arc<Mutex<Player>>>),
}
impl Kind {
    pub fn oscillator(wave: Wave) -> Kind {
        Kind::Oscillator { wave, phase: 0.0 }
    }
    pub fn analyser() -> Kind {
        Kind::Analyser(VecDeque::from(vec![0.0; HISTORY]))
    }
}

/// A buffer source.
#[derive(Default)]
pub struct Playing {
    pub samples: Option<Samples>,
    /// In frames of the buffer.
    pub at: f64,
    /// How many frames to play.
    pub length: Option<f64>,
    pub looping: Option<(f64, f64)>,
}
impl Playing {
    /// The next frame, or `None` at the end.
    fn next(&mut self, step: f64) -> Option<Frame> {
        let channels = &self.samples.as_ref()?.channels;
        let end = channels.first()?.len();
        if self.length.is_some_and(|l| l <= 0.0) || self.looping.is_none() && !(0.0..end as f64).contains(&self.at) {
            return None;
        }
        let i = self.at as usize;
        let after = match self.looping {
            Some((from, to)) if (i + 1) as f64 >= to => from as usize,
            _ => i + 1,
        };
        let blend = self.at.fract() as f32;
        let sample = |c: &[f32]| {
            let a = c.get(i).copied().unwrap_or(0.0);
            a + (c.get(after).copied().unwrap_or(0.0) - a) * blend
        };
        let left = sample(&channels[0]);
        let right = channels.get(1).map_or(left, |c| sample(c));
        self.at += step;
        self.length = self.length.map(|l| l - step.abs());
        if let Some((from, to)) = self.looping
            && self.at >= to
        {
            self.at = from + (self.at - from) % (to - from);
        }
        Some([left, right])
    }
}

struct Node {
    kind: Kind,
    params: Vec<Param>,
    inputs: Vec<NodeId>,
    /// When a source plays.
    start: f64,
    stop: f64,
    over: bool,
    /// Still known to the page.
    held: bool,
    /// The block that `out` belongs to.
    done: u64,
    out: Block,
}
impl Node {
    fn is_source(&self) -> bool {
        matches!(self.kind, Kind::Buffer(_) | Kind::Oscillator { .. })
    }
    /// Can make a sound without the page doing anything.
    fn is_busy(&self) -> bool {
        match self.kind {
            Kind::Output | Kind::Media(Some(_)) => true,
            _ => self.is_source() && self.start < f64::INFINITY && !self.over,
        }
    }
    fn render(&mut self, input: &Block, time: f64, rate: f64) {
        let Node { kind, params, out, .. } = self;
        let (start, stop, over) = (self.start, self.stop, &mut self.over);
        let mut source = |next: &mut dyn FnMut(usize) -> Option<Frame>| {
            for (i, o) in out.iter_mut().enumerate() {
                // To the nearest frame.
                let now = time + (i as f64 + 0.5) / rate;
                *over |= now >= stop;
                *o = if *over || now < start {
                    [0.0; 2]
                } else {
                    next(i).unwrap_or_else(|| {
                        *over = true;
                        [0.0; 2]
                    })
                };
            }
        };
        let tuned = |i: usize| (params[0].now[i] * (params[1].now[i] / 1200.0).exp2()) as f64;
        match kind {
            Kind::Output => *out = *input,
            Kind::Gain => *out = std::array::from_fn(|i| input[i].map(|s| s * params[0].now[i])),
            Kind::Buffer(b) => {
                let own = b.samples.as_ref().map_or(rate, |s| s.rate as f64) / rate;
                source(&mut |i| b.next(tuned(i) * own));
            }
            Kind::Oscillator { wave, phase } => source(&mut |i| {
                let step = tuned(i) / rate;
                let s = if step.abs() < 0.5 { wave.at(*phase, step.abs()) } else { 0.0 };
                *phase = (*phase + step).rem_euclid(1.0);
                Some([s; 2])
            }),
            Kind::Analyser(history) => {
                *out = *input;
                history.drain(..BLOCK);
                history.extend(input.iter().map(mono));
            }
            Kind::Media(player) => {
                *out = SILENCE;
                if let Some(p) = player {
                    let mut p = p.lock().unwrap_or_else(PoisonError::into_inner);
                    if p.is_playing() {
                        p.render(out);
                    }
                }
            }
        }
    }
}
fn mono(f: &Frame) -> f32 {
    (f[0] + f[1]) / 2.0
}

impl Wave {
    /// `step` is how far the phase goes per frame.
    fn at(self, phase: f64, step: f64) -> f32 {
        // Rounds off a jump at phase 0, whose overtones would come back as wrong tones (PolyBLEP).
        let smooth = |p: f64| {
            if p < step {
                let x = p / step - 1.0;
                -x * x
            } else if p > 1.0 - step {
                let x = (p - 1.0) / step + 1.0;
                x * x
            } else {
                0.0
            }
        };
        let half = (phase + 0.5).fract();
        let s = match self {
            Wave::Sine => (phase * std::f64::consts::TAU).sin(),
            Wave::Square => (if phase < 0.5 { 1.0 } else { -1.0 }) + smooth(phase) - smooth(half),
            Wave::Sawtooth => 2.0 * half - 1.0 - smooth(half),
            Wave::Triangle => 1.0 - 4.0 * ((phase + 0.25).fract() - 0.5).abs(),
        };
        s as f32
    }
}

pub struct Graph {
    nodes: HashMap<NodeId, Node>,
    last: u32,
    rate: u32,
    /// Blocks so far.
    blocks: u64,
    running: bool,
    /// Worked out, but not played yet.
    ready: VecDeque<Frame>,
    /// If the rate is not that of the output.
    resampler: Option<Resampler>,
    /// Called on the thread of the mixer when a source has ended.
    on_end: Box<dyn Fn(NodeId) + Send>,
}

impl Graph {
    pub const OUTPUT: NodeId = NodeId(0);

    /// It stands still at first.
    pub fn new(rate: u32, on_end: impl Fn(NodeId) + Send + 'static) -> Graph {
        let mut g = Graph {
            nodes: HashMap::new(),
            last: 0,
            rate,
            blocks: 0,
            running: false,
            ready: VecDeque::new(),
            resampler: (rate != RATE).then(|| Resampler::new(rate as f64 / RATE as f64)),
            on_end: Box::new(on_end),
        };
        g.insert(Graph::OUTPUT, Kind::Output, &[]);
        g
    }
    pub fn run(&mut self, on: bool) {
        self.running = on;
    }
    /// In seconds.
    pub fn time(&self) -> f64 {
        (self.blocks * BLOCK as u64) as f64 / self.rate as f64
    }

    pub fn add(&mut self, kind: Kind, params: &[f32]) -> NodeId {
        self.last += 1;
        self.insert(NodeId(self.last), kind, params);
        NodeId(self.last)
    }
    fn insert(&mut self, id: NodeId, kind: Kind, params: &[f32]) {
        let params = params.iter().map(|&v| Param::new(v)).collect();
        let (start, stop) = (f64::INFINITY, f64::INFINITY);
        let node = Node { kind, params, inputs: Vec::new(), start, stop, over: false, held: true, done: 0, out: SILENCE };
        self.nodes.insert(id, node);
    }
    /// The page cannot reach the node any more. It goes once it cannot be heard either.
    pub fn release(&mut self, id: NodeId) {
        if let Some(n) = self.nodes.get_mut(&id) {
            n.held = false;
        }
        self.prune();
    }
    fn prune(&mut self) {
        let mut before = 0;
        while before != self.nodes.len() {
            before = self.nodes.len();
            let gone = |n: &Node| !n.held && !n.is_busy() && n.inputs.is_empty();
            let ids: Vec<NodeId> = self.nodes.iter().filter(|(_, n)| gone(n)).map(|(id, _)| *id).collect();
            for id in ids {
                self.nodes.remove(&id);
                self.disconnect(id, None);
            }
        }
    }
    fn inputs(&mut self, to: NodeId, param: Option<usize>) -> Option<&mut Vec<NodeId>> {
        let n = self.nodes.get_mut(&to)?;
        match param {
            Some(p) => Some(&mut n.params.get_mut(p)?.inputs),
            None => Some(&mut n.inputs),
        }
    }
    /// Leads a node to another one, or to one of its params.
    pub fn connect(&mut self, from: NodeId, to: NodeId, param: Option<usize>) {
        if let Some(list) = self.inputs(to, param)
            && !list.contains(&from)
        {
            list.push(from);
        }
    }
    /// From one place, or from everywhere.
    pub fn disconnect(&mut self, from: NodeId, to: Option<(NodeId, Option<usize>)>) {
        if let Some((to, param)) = to {
            if let Some(list) = self.inputs(to, param) {
                list.retain(|n| *n != from);
            }
            return;
        }
        for n in self.nodes.values_mut() {
            n.inputs.retain(|n| *n != from);
            n.params.iter_mut().for_each(|p| p.inputs.retain(|n| *n != from));
        }
    }
    pub fn kind(&mut self, id: NodeId) -> Option<&mut Kind> {
        self.nodes.get_mut(&id).map(|n| &mut n.kind)
    }
    pub fn start(&mut self, id: NodeId, at: f64) {
        if let Some(n) = self.nodes.get_mut(&id) {
            n.start = at;
        }
    }
    pub fn stop(&mut self, id: NodeId, at: f64) {
        if let Some(n) = self.nodes.get_mut(&id) {
            n.stop = at;
        }
    }
    fn param(&mut self, id: NodeId, param: usize) -> Option<&mut Param> {
        self.nodes.get_mut(&id)?.params.get_mut(param)
    }
    /// Plans a change of a param. Without a time it happens now.
    pub fn change(&mut self, id: NodeId, param: usize, at: Option<f64>, change: Change) {
        let now = self.time();
        if let Some(p) = self.param(id, param) {
            p.plan(now, at.unwrap_or(now), change);
        }
    }
    pub fn cancel(&mut self, id: NodeId, param: usize, from: f64) {
        if let Some(p) = self.param(id, param) {
            p.cancel(from);
        }
    }
    /// The value of a param now or at another time.
    pub fn value(&mut self, id: NodeId, param: usize, at: Option<f64>) -> f32 {
        let at = at.unwrap_or(self.time());
        self.param(id, param).map_or(0.0, |p| p.at(at))
    }
    /// The latest sound that went through an analyser.
    pub fn history(&mut self, id: NodeId, length: usize) -> Vec<f32> {
        match self.kind(id) {
            Some(Kind::Analyser(h)) => h.range(HISTORY - length.min(HISTORY)..).copied().collect(),
            _ => Vec::new(),
        }
    }

    fn sum(&mut self, inputs: &[NodeId]) -> Block {
        let mut all = SILENCE;
        for &i in inputs {
            for (a, s) in all.iter_mut().zip(self.pull(i)) {
                a[0] += s[0];
                a[1] += s[1];
            }
        }
        all
    }
    /// The node is out of the map while it is worked out, so that a circle is silent.
    fn pull(&mut self, id: NodeId) -> Block {
        let Some(mut n) = self.nodes.remove(&id) else { return SILENCE };
        if n.done <= self.blocks {
            n.done = self.blocks + 1;
            let input = self.sum(&n.inputs);
            let (time, rate) = (self.time(), self.rate as f64);
            for p in &mut n.params {
                p.advance(time, 1.0 / rate);
                if !p.inputs.is_empty() {
                    let more = self.sum(&p.inputs);
                    p.now.iter_mut().zip(&more).for_each(|(v, m)| *v += mono(m));
                }
            }
            let before = n.over;
            n.render(&input, time, rate);
            if n.over && !before {
                (self.on_end)(id);
            }
        }
        let out = n.out;
        self.nodes.insert(id, n);
        out
    }
    /// The next frames, whether it runs or not.
    pub fn render(&mut self) -> [Frame; BLOCK] {
        // Analysers and sources that lead nowhere go on, too.
        let all: Vec<NodeId> = self.nodes.keys().copied().collect();
        for id in all {
            self.pull(id);
        }
        let out = self.pull(Graph::OUTPUT);
        self.blocks += 1;
        self.prune();
        out
    }
    fn next(&mut self) -> Frame {
        loop {
            if let Some(f) = self.ready.pop_front() {
                return f;
            }
            let block = self.render();
            match &mut self.resampler {
                None => self.ready.extend(block),
                Some(r) => {
                    r.input.extend(block);
                    self.ready.extend(std::iter::from_fn(|| r.next()));
                }
            }
        }
    }
}

impl Voice for Graph {
    fn active(&self) -> bool {
        self.running
    }
    fn mix(&mut self, out: &mut [Frame]) {
        for o in out {
            let f = self.next();
            o[0] += f[0];
            o[1] += f[1];
        }
    }
}
