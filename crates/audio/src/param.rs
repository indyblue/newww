//! `AudioParam`: a value that changes over time as planned.

use crate::graph::{BLOCK, NodeId};
use std::collections::VecDeque;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Change {
    /// The value from then on.
    Set(f32),
    /// Reached by then, evenly from the change before.
    Linear(f32),
    Exponential(f32),
    /// Approached from then on, with this time constant.
    Target(f32, f64),
}

pub struct Param {
    /// The value at `since`, before what is in `changes`.
    base: f32,
    since: f64,
    changes: VecDeque<(f64, Change)>,
    /// Whether nothing was ever planned.
    fresh: bool,
    /// Nodes whose output is added.
    pub inputs: Vec<NodeId>,
    /// The values of this block.
    pub now: [f32; BLOCK],
}

impl Param {
    pub fn new(value: f32) -> Param {
        Param { base: value, since: 0.0, changes: VecDeque::new(), fresh: true, inputs: Vec::new(), now: [value; BLOCK] }
    }
    /// Plans a change at a time in seconds, but not before `now`.
    pub fn plan(&mut self, now: f64, at: f64, change: Change) {
        if std::mem::take(&mut self.fresh) {
            // What comes evenly begins now.
            self.since = now;
        }
        let at = at.max(now);
        let i = self.changes.partition_point(|c| c.0 <= at);
        self.changes.insert(i, (at, change));
    }
    /// Forgets changes from a time on.
    pub fn cancel(&mut self, from: f64) {
        self.changes.retain(|c| c.0 < from);
    }
    pub fn at(&self, time: f64) -> f32 {
        let (mut value, mut since) = (self.base, self.since);
        for (i, &(at, change)) in self.changes.iter().enumerate() {
            let part = if at > since { ((time - since) / (at - since)).clamp(0.0, 1.0) as f32 } else { 1.0 };
            match change {
                Change::Set(v) if at <= time => value = v,
                Change::Linear(v) => value += (v - value) * part,
                Change::Exponential(v) if value * v > 0.0 => value *= (v / value).powf(part),
                Change::Exponential(v) if at <= time => value = v,
                Change::Target(v, constant) if at <= time => {
                    let until = self.changes.get(i + 1).map_or(time, |next| next.0.min(time));
                    let left = if constant > 0.0 { (-(until - at) / constant).exp() as f32 } else { 0.0 };
                    value = v + (value - v) * left;
                    since = until;
                    continue;
                }
                _ => {}
            }
            if at > time {
                break;
            }
            since = at;
        }
        value
    }
    /// Works out the values of the block at `time`, without what comes from nodes.
    pub fn advance(&mut self, time: f64, step: f64) {
        // What is over goes into the base.
        while let Some(&(at, change)) = self.changes.front() {
            let end = if let Change::Target(..) = change { self.changes.get(1).map_or(f64::INFINITY, |c| c.0) } else { at };
            if end > time {
                break;
            }
            (self.base, self.since) = (self.at(end), end);
            self.changes.pop_front();
        }
        if self.changes.is_empty() {
            self.now.fill(self.base);
        } else {
            self.now = std::array::from_fn(|i| self.at(time + i as f64 * step));
        }
    }
}
