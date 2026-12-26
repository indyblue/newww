//! Nothing here is heard: sound goes into lists.

use nw_audio::*;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn file(name: &str) -> Arc<[u8]> {
    std::fs::read(format!("{}/tests/tones/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap().into()
}
/// How often the sound goes up through zero in a second.
fn pitch(sound: &[f32], rate: u32) -> f64 {
    let ups: Vec<usize> = (1..sound.len()).filter(|&i| sound[i - 1] < 0.0 && sound[i] >= 0.0).collect();
    let [first, .., last] = ups[..] else { return 0.0 };
    (ups.len() - 1) as f64 * rate as f64 / (last - first) as f64
}
fn left(sound: &[Frame]) -> Vec<f32> {
    sound.iter().map(|f| f[0]).collect()
}
fn close(a: f64, b: f64, by: f64) {
    assert!((a - b).abs() <= by, "{a} is not {b}");
}
fn player(name: &str) -> (Player, Arc<AtomicU32>) {
    let ends = Arc::new(AtomicU32::new(0));
    let count = ends.clone();
    let mut p = Player::new(Stream::open(file(name)).unwrap(), move || {
        count.fetch_add(1, Ordering::SeqCst);
    });
    p.play();
    (p, ends)
}
/// Plays until it stops.
fn play(p: &mut Player) -> Vec<Frame> {
    let mut all = Vec::new();
    while p.active() {
        let mut out = [[0.0; 2]; 480];
        p.mix(&mut out);
        all.extend(out);
        assert!(all.len() < 480_000, "no end");
    }
    all
}

#[test]
fn decodes_all_formats() {
    for name in ["tone.wav", "tone.mp3", "tone.m4a", "tone.flac", "tone.ogg"] {
        let s = Stream::open(file(name)).expect(name);
        assert!(!s.video);
        // Encoders add up to two blocks.
        close(s.duration, 0.5, 0.06);
        let all = decode(file(name), RATE).expect(name);
        assert_eq!(all.channels.len(), if name == "tone.ogg" { 2 } else { 1 }, "{name}");
        let middle = &all.channels[0][4800..19200];
        close(pitch(middle, RATE), 440.0, 1.0);
        close(middle.iter().fold(0.0f32, |a, s| a.max(*s)) as f64, 0.125, 0.02);
    }
    assert!(Stream::open(Arc::from(&b"no sound"[..])).is_none());
    assert!(decode(Arc::from(&[][..]), RATE).is_none());
}

#[test]
fn plays_seeks_and_loops() {
    for name in ["tone.wav", "tone.mp3", "tone.m4a", "tone.flac", "tone.ogg"] {
        let (mut p, ends) = player(name);
        let all = play(&mut p);
        close(all.len() as f64 / RATE as f64, p.duration(), 0.011);
        close(pitch(&left(&all[4800..19200]), RATE), 440.0, 1.0);
        assert_eq!((ends.load(Ordering::SeqCst), p.position()), (1, p.duration()));
        p.seek(0.25);
        assert_eq!(p.position(), 0.25);
        p.play();
        let rest = play(&mut p);
        close(rest.len() as f64 / RATE as f64, p.duration() - 0.25, 0.011);
        close(pitch(&left(&rest[480..9600]), RATE), 440.0, 2.0);
    }
    let (mut p, ends) = player("tone.wav");
    (p.looping, p.volume) = (true, 0.5);
    let mut out = [[0.0; 2]; 60_000];
    p.mix(&mut out);
    assert!(p.active() && ends.load(Ordering::SeqCst) == 0);
    close(p.position(), 0.25, 0.01);
    close(left(&out).iter().fold(0.0f32, |a, s| a.max(*s)) as f64, 0.0625, 0.01);
    assert!(out[23_000..26_000].chunks(100).all(|c| c.iter().any(|f| f[0].abs() > 0.01)), "a gap");
}

#[test]
fn plays_at_other_speeds() {
    for (speed, keep, tone) in [(2.0, true, 440.0), (0.5, true, 440.0), (2.0, false, 880.0), (0.5, false, 220.0)] {
        let (mut p, _) = player("tone.wav");
        p.set_speed(speed, keep);
        let all = left(&play(&mut p));
        close(all.len() as f64 / RATE as f64, 0.5 / speed, 0.011);
        close(pitch(&all[2400..all.len() - 2400], RATE), tone, tone * 0.02);
    }
}

/// A graph that runs without a mixer, and the nodes that ended.
fn graph(rate: u32) -> (Graph, Arc<Mutex<Vec<NodeId>>>) {
    let ended = Arc::new(Mutex::new(Vec::new()));
    let list = ended.clone();
    (Graph::new(rate, move |id| list.lock().unwrap().push(id)), ended)
}
fn render(g: &mut Graph, frames: usize) -> Vec<f32> {
    let all: Vec<Frame> = std::iter::repeat_with(|| g.render()).take(frames.div_ceil(128)).flatten().collect();
    left(&all[..frames])
}
fn buffer(g: &mut Graph, samples: &[f32], looping: Option<(f64, f64)>) -> NodeId {
    let samples = Some(Samples { rate: 1000, channels: vec![samples.into()] });
    let id = g.add(Kind::Buffer(Playing { samples, looping, ..Playing::default() }), &[1.0, 0.0]);
    g.connect(id, Graph::OUTPUT, None);
    id
}

#[test]
fn plays_buffers() {
    let (mut g, ended) = graph(1000);
    let a = buffer(&mut g, &[1.0, 2.0, 3.0], None);
    g.start(a, 0.002);
    let b = buffer(&mut g, &[10.0, 20.0, 30.0], Some((1.0, 3.0)));
    g.start(b, 0.001);
    g.stop(b, 0.008);
    g.release(b);
    assert_eq!(render(&mut g, 10), [0.0, 10.0, 21.0, 32.0, 23.0, 30.0, 20.0, 30.0, 0.0, 0.0]);
    ended.lock().unwrap().sort_by_key(|id| *id != a);
    assert_eq!(*ended.lock().unwrap(), [a, b]);
    assert!(g.kind(a).is_some() && g.kind(b).is_none());
    // Half as fast, and one that is never started.
    let c = buffer(&mut g, &[1.0, 2.0], None);
    g.change(c, 1, None, Change::Set(-1200.0));
    let now = g.time();
    g.start(c, now);
    let d = buffer(&mut g, &[5.0], None);
    assert_eq!(render(&mut g, 5), [1.0, 1.5, 2.0, 1.0, 0.0]);
    g.release(d);
    assert!(g.kind(d).is_none());
}

#[test]
fn params_follow_their_plan() {
    let (mut g, _) = graph(1000);
    let one = buffer(&mut g, &[1.0; 2], Some((0.0, 2.0)));
    g.start(one, 0.0);
    g.disconnect(one, None);
    let gain = g.add(Kind::Gain, &[1.0]);
    g.connect(one, gain, None);
    g.connect(gain, Graph::OUTPUT, None);
    g.change(gain, 0, Some(0.0), Change::Set(0.0));
    g.change(gain, 0, Some(0.01), Change::Linear(1.0));
    g.change(gain, 0, Some(0.02), Change::Set(4.0));
    g.change(gain, 0, Some(0.03), Change::Exponential(1.0));
    g.change(gain, 0, Some(0.04), Change::Target(0.0, 0.01));
    g.change(gain, 0, Some(0.05), Change::Linear(2.0));
    let v = render(&mut g, 128);
    let e = 1f64.exp().recip();
    for (i, want) in [(0, 0.0), (5, 0.5), (10, 1.0), (19, 1.0), (20, 4.0), (25, 2.0), (30, 1.0), (39, 1.0), (45, e.sqrt()), (50, 2.0), (127, 2.0)] {
        close(v[i] as f64, want, if i == 45 { 0.7 } else { 0.01 });
    }
    assert_eq!(g.value(gain, 0, None), 2.0);
    // A node leads into the param and is added to it.
    g.connect(one, gain, Some(0));
    assert_eq!(render(&mut g, 1), [3.0]);
    // A circle is silent and does not hang.
    g.connect(gain, gain, None);
    assert_eq!(render(&mut g, 1), [3.0]);
}

#[test]
fn oscillates_and_analyses() {
    for (wave, loud) in [(Wave::Sine, 0.5), (Wave::Square, 1.0), (Wave::Sawtooth, 1.0 / 3.0), (Wave::Triangle, 1.0 / 3.0)] {
        let (mut g, _) = graph(RATE);
        let o = g.add(Kind::oscillator(wave), &[1000.0, 0.0]);
        let a = g.add(Kind::analyser(), &[]);
        g.connect(o, a, None);
        g.start(o, 0.0);
        render(&mut g, 4800);
        let h = g.history(a, 2048);
        close(pitch(&h, RATE), 1000.0, 2.0);
        close(h.iter().map(|s| (s * s) as f64).sum::<f64>() / 2048.0, loud, 0.05);
        let bands = Spectrum::default().update(&h, 0.0);
        let top = (0..bands.len()).max_by(|&a, &b| bands[a].total_cmp(&bands[b])).unwrap();
        assert_eq!(top, 43, "{wave:?}");
        assert!(bands[top] > -20.0 && bands[top] < 0.0);
        if wave == Wave::Sine {
            assert!(bands[200] < -80.0, "{}", bands[200]);
        }
    }
}

#[test]
fn the_mixer_adds_up_and_rests() {
    let heard = Recorder::default();
    let sink = heard.clone();
    let opened = Arc::new(AtomicU32::new(0));
    let count = opened.clone();
    let open = move || {
        count.fetch_add(1, Ordering::SeqCst);
        sink.sink()
    };
    let mixer = Mixer::new(Box::new(open)).unwrap();
    let wait = |what: &dyn Fn() -> bool| {
        let since = Instant::now();
        while !what() {
            assert!(since.elapsed() < Duration::from_secs(5), "it takes too long");
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let (mut p, ends) = player("tone.wav");
    p.pause();
    let a = mixer.add(p);
    let g = mixer.add(graph(44_100).0);
    std::thread::sleep(Duration::from_millis(30));
    assert_eq!(opened.load(Ordering::SeqCst), 0);
    a.with(Player::play);
    g.with(|g| {
        let o = g.add(Kind::oscillator(Wave::Sine), &[440.0, 0.0]);
        g.connect(o, Graph::OUTPUT, None);
        g.start(o, 0.0);
        g.run(true);
    });
    wait(&|| ends.load(Ordering::SeqCst) == 1);
    assert_eq!(a.with(|p| p.position()), 0.5);
    let time = g.with(|g| g.time());
    assert!((0.45..0.7).contains(&time), "{time}");
    drop(g);
    std::thread::sleep(Duration::from_millis(30));
    let all = heard.frames();
    assert!(all.len() >= 24_000 && opened.load(Ordering::SeqCst) == 1);
    close(pitch(&left(&all[1000..20_000]), RATE), 440.0, 3.0);
    std::thread::sleep(Duration::from_millis(30));
    assert_eq!(heard.frames().len(), all.len(), "goes on without voices");
}
