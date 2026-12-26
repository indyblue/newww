//! Windows without a screen, for tests and screenshots.

use super::window::{Host, Screen, Windows};
use super::{Event, UiHandle};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Instant;

/// Accepts every request and shows nothing.
struct Nowhere;
impl Host for Nowhere {}

pub fn run(handle: &UiHandle, mut ui: Windows) {
    let (tx, rx) = channel();
    handle.connect(move |e| drop(tx.send(e)));
    ui.ready(&[Screen { x: 0.0, y: 0.0, width: 1920.0, height: 1080.0, scale: 1.0 }], false);
    loop {
        let deadline = ui.turn();
        let mut event = match deadline {
            Some(t) => rx.recv_timeout(t.saturating_duration_since(Instant::now())),
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        // Any number of wakes are one turn, so that requests behind them do not wait for a turn each.
        while let Ok(Event::Wake) = event {
            event = rx.try_recv().map_err(|_| RecvTimeoutError::Timeout);
        }
        match event {
            Ok(Event::Op(op)) => ui.op(op, &mut |_, _| Some(Box::new(Nowhere))),
            Ok(Event::Wake) | Err(RecvTimeoutError::Timeout) => {}
            Ok(Event::Quit) | Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}
