//! Sound: decoding, mixing and playing it. [`Player`] is behind `<audio>`, [`Graph`] behind Web
//! Audio, and a [`Mixer`] plays them on a thread of its own.

mod decode;
mod graph;
mod mixer;
mod param;
mod player;
mod pulse;
mod resample;
mod sink;
mod spectrum;
mod stretch;

pub use decode::{Samples, Stream, decode};
pub use graph::{Graph, Kind, NodeId, Playing, Wave};
pub use mixer::{Handle, Mixer, Open, Voice};
pub use param::Change;
pub use player::Player;
pub use pulse::Pulse;
pub use sink::{Recorder, Silent, Sink, device};
pub use spectrum::Spectrum;

/// Left and right.
pub type Frame = [f32; 2];
/// Frames per second of everything that is played. Sound servers convert from it if they must.
pub const RATE: u32 = 48_000;
