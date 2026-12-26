//! Sorted sets of code points, ported from QuickJS `CharRange` (libunicode.c).
//! Copyright (c) 2017-2018 Fabrice Bellard. MIT license, see LICENSE-QUICKJS.

/// One past the last code point.
pub const LIMIT: u32 = 0x110000;

/// Half-open intervals stored as a flat, strictly increasing list of
/// boundaries: `[start0, end0, start1, end1, ...]`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CharSet {
    points: Vec<u32>,
}

impl CharSet {
    pub fn new() -> CharSet {
        CharSet::default()
    }

    pub fn single(c: u32) -> CharSet {
        CharSet {
            points: vec![c, c + 1],
        }
    }

    /// Builds a set from boundaries that are already strictly increasing.
    pub fn from_points(points: &[u32]) -> CharSet {
        debug_assert!(points.len().is_multiple_of(2) && points.is_sorted_by(|a, b| a < b));
        CharSet {
            points: points.to_vec(),
        }
    }

    /// Builds a set from half-open ranges in any order, possibly overlapping.
    pub fn from_ranges(mut ranges: Vec<(u32, u32)>) -> CharSet {
        if !ranges.is_sorted() {
            ranges.sort_unstable();
        }
        let mut set = CharSet {
            points: Vec::with_capacity(ranges.len() * 2),
        };
        for (start, end) in ranges {
            set.push(start, end);
        }
        set
    }

    /// Adds `start..end`, where `start` is not below the start of the last interval.
    pub fn push(&mut self, start: u32, end: u32) {
        if start >= end {
            return;
        }
        match self.points.last_mut() {
            Some(last) if *last >= start => *last = end.max(*last),
            _ => self.points.extend([start, end]),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.points.is_empty()
    }

    pub fn points(&self) -> &[u32] {
        &self.points
    }

    pub fn ranges(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        self.points.as_chunks::<2>().0.iter().map(|&[s, e]| (s, e))
    }

    pub fn chars(&self) -> impl Iterator<Item = u32> + '_ {
        self.ranges().flat_map(|(s, e)| s..e)
    }

    pub fn contains(&self, c: u32) -> bool {
        self.points.partition_point(|&p| p <= c) & 1 == 1
    }

    /// The only member, if there is exactly one.
    pub fn as_single(&self) -> Option<u32> {
        match self.points[..] {
            [s, e] if e == s + 1 => Some(s),
            _ => None,
        }
    }

    fn combine(&self, other: &CharSet, keep: impl Fn(bool, bool) -> bool) -> CharSet {
        let (a, b) = (&self.points[..], &other.points[..]);
        let (mut i, mut j) = (0, 0);
        let mut points = Vec::with_capacity(a.len() + b.len());
        while i < a.len() || j < b.len() {
            let v = match (a.get(i), b.get(j)) {
                (Some(&x), Some(&y)) => x.min(y),
                (Some(&x), None) => x,
                (None, Some(&y)) => y,
                (None, None) => break,
            };
            i += (a.get(i) == Some(&v)) as usize;
            j += (b.get(j) == Some(&v)) as usize;
            if keep(i & 1 == 1, j & 1 == 1) != (points.len() & 1 == 1) {
                points.push(v);
            }
        }
        CharSet { points }
    }

    pub fn union(&self, other: &CharSet) -> CharSet {
        self.combine(other, |a, b| a | b)
    }

    pub fn intersect(&self, other: &CharSet) -> CharSet {
        self.combine(other, |a, b| a & b)
    }

    pub fn subtract(&self, other: &CharSet) -> CharSet {
        self.combine(other, |a, b| a & !b)
    }

    pub fn xor(&self, other: &CharSet) -> CharSet {
        self.combine(other, |a, b| a ^ b)
    }

    pub fn invert(&self) -> CharSet {
        CharSet {
            points: vec![0, LIMIT],
        }
        .subtract(self)
    }

    pub fn is_disjoint(&self, other: &CharSet) -> bool {
        self.intersect(other).is_empty()
    }
}
