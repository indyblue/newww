//! Reading sound files.

use crate::Frame;
use crate::resample::Resampler;
use std::io::Cursor;
use std::sync::Arc;
use symphonia::core::audio::GenericAudioBufferRef;
use symphonia::core::codecs::audio::AudioDecoder;
use symphonia::core::errors::Error;
use symphonia::core::formats::{FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::units::{Time, TimeBase, Timestamp};

/// A sound file, decoded bit by bit.
pub struct Stream {
    bytes: Arc<[u8]>,
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track: u32,
    time_base: TimeBase,
    start: Timestamp,
    pub rate: u32,
    /// In seconds.
    pub duration: f64,
    /// Whether there are pictures as well.
    pub video: bool,
    /// Frames before this one are only decoded to get to it.
    skip_to: Option<Timestamp>,
    ended: bool,
}
fn probe(bytes: Arc<[u8]>) -> Option<Box<dyn FormatReader>> {
    let source = MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
    symphonia::default::get_probe().probe(&Default::default(), source, Default::default(), Default::default()).ok()
}

impl Stream {
    /// `None` if the format is unknown.
    pub fn open(bytes: Arc<[u8]>) -> Option<Stream> {
        let format = probe(bytes.clone())?;
        let track = format.default_track(TrackType::Audio)?;
        let params = track.codec_params.as_ref()?.audio()?;
        let decoder = symphonia::default::get_codecs().make_audio_decoder(params, &Default::default()).ok()?;
        let rate = params.sample_rate?;
        let time_base = track.time_base.or_else(|| TimeBase::try_from_recip(rate))?;
        let duration = track.duration.and_then(|d| time_base.calc_duration(d)).map(|t| t.as_secs_f64());
        let video = format.tracks().iter().any(|t| t.track_type() == Some(TrackType::Video));
        let (track, start) = (track.id, track.start_ts);
        let mut s = Stream { bytes, format, decoder, track, time_base, start, rate, duration: 0.0, video, skip_to: None, ended: false };
        s.duration = duration.unwrap_or_else(|| s.measure());
        Some(s)
    }
    /// The length of a file that does not tell.
    fn measure(&mut self) -> f64 {
        let mut end = self.start;
        while let Ok(Some(p)) = self.format.next_packet() {
            if p.track_id == self.track {
                end = p.pts.saturating_add(p.dur);
            }
        }
        self.ended = true;
        self.seek(0.0);
        self.seconds(end)
    }
    fn seconds(&self, at: Timestamp) -> f64 {
        self.time_base.calc_time_saturating(at).as_secs_f64() - self.time_base.calc_time_saturating(self.start).as_secs_f64()
    }
    /// The next bit of sound, or `None` at the end. What is broken is left out.
    fn next<R>(&mut self, take: impl FnOnce(GenericAudioBufferRef, usize) -> R) -> Option<R> {
        loop {
            let packet = match self.format.next_packet() {
                Ok(Some(p)) => p,
                _ => {
                    self.ended = true;
                    return None;
                }
            };
            if packet.track_id != self.track {
                continue;
            }
            match self.decoder.decode(&packet) {
                Ok(b) if b.frames() > 0 => {
                    let late = self.skip_to.map_or(0.0, |to| {
                        let time = |t| self.time_base.calc_time_saturating(t).as_secs_f64();
                        ((time(to) - time(packet.pts)) * self.rate as f64).round().max(0.0)
                    });
                    if late as usize >= b.frames() {
                        continue;
                    }
                    self.skip_to = None;
                    return Some(take(b, late as usize));
                }
                Ok(_) | Err(Error::DecodeError(_) | Error::IoError(_)) => {}
                Err(_) => return None,
            }
        }
    }
    /// Appends the next bit of sound as stereo. False at the end.
    pub fn read(&mut self, out: &mut Vec<Frame>) -> bool {
        self.next(|b, skip| {
            let channels = b.num_planes();
            let mut all = Vec::new();
            b.copy_to_vec_interleaved::<f32>(&mut all);
            out.extend(all.chunks_exact(channels).skip(skip).map(stereo));
        })
        .is_some()
    }
    pub fn seek(&mut self, seconds: f64) {
        // From the end, symphonia's reader for MP4 cannot go back.
        if std::mem::take(&mut self.ended)
            && let Some(f) = probe(self.bytes.clone())
        {
            self.format = f;
        }
        let start = self.time_base.calc_time_saturating(self.start).as_secs_f64();
        let Some(time) = Time::try_from_secs_f64(start + seconds.max(0.0)) else { return };
        if let Ok(at) = self.format.seek(SeekMode::Accurate, SeekTo::Time { time, track_id: Some(self.track) }) {
            self.skip_to = Some(at.required_ts);
        }
        self.decoder.reset();
    }
}

/// Mixes channels in the usual order, front left first, down to two.
fn stereo(c: &[f32]) -> Frame {
    const HALF: f32 = std::f32::consts::FRAC_1_SQRT_2;
    match *c {
        [m] => [m, m],
        [l, r] => [l, r],
        [l, r, c] => [l + c * HALF, r + c * HALF],
        [l, r, sl, sr] => [l + sl * HALF, r + sr * HALF],
        [l, r, c, sl, sr] => [l + (c + sl) * HALF, r + (c + sr) * HALF],
        [l, r, c, _, sl, sr, ..] => [l + (c + sl) * HALF, r + (c + sr) * HALF],
        [] => [0.0; 2],
    }
}

/// A whole sound in memory, one list of samples per channel.
#[derive(Clone, Default)]
pub struct Samples {
    pub rate: u32,
    pub channels: Vec<Arc<[f32]>>,
}
/// Decodes a whole file and converts it to `rate`.
pub fn decode(bytes: Arc<[u8]>, rate: u32) -> Option<Samples> {
    let mut s = Stream::open(bytes)?;
    let mut channels: Vec<Vec<f32>> = Vec::new();
    while s
        .next(|b, _| {
            let mut part = Vec::new();
            b.copy_to_vecs_planar::<f32>(&mut part);
            channels.resize_with(part.len().max(channels.len()), Vec::new);
            channels.iter_mut().zip(part).for_each(|(all, p)| all.extend(p));
        })
        .is_some()
    {}
    let channels = channels.into_iter().map(|c| if s.rate == rate { c.into() } else { Resampler::convert(&c, s.rate, rate).into() }).collect();
    Some(Samples { rate, channels })
}
