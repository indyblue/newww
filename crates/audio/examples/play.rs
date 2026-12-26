//! Plays a sound file on the sound server.

use nw_audio::{Mixer, Player, Stream, device};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args().nth(1).ok_or("which file?")?;
    let stream = Stream::open(std::fs::read(path)?.into()).ok_or("unknown format")?;
    let (ended, end) = std::sync::mpsc::channel();
    let mixer = Mixer::new(Box::new(device))?;
    let player = mixer.add(Player::new(stream, move || ended.send(()).unwrap_or_default()));
    player.with(Player::play);
    Ok(end.recv()?)
}
