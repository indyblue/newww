//! System clipboard, or a private one in headless runs.

use std::sync::{Mutex, PoisonError};

enum Board {
    Unopened,
    System(arboard::Clipboard),
    Private(String),
}
static BOARD: Mutex<Board> = Mutex::new(Board::Unopened);

fn with<R>(f: impl FnOnce(&mut Board) -> R) -> R {
    let mut b = BOARD.lock().unwrap_or_else(PoisonError::into_inner);
    if let Board::Unopened = *b {
        *b = arboard::Clipboard::new().map_or_else(|_| Board::Private(String::new()), Board::System);
    }
    f(&mut b)
}

pub fn use_private() {
    *BOARD.lock().unwrap_or_else(PoisonError::into_inner) = Board::Private(String::new());
}
pub fn read() -> String {
    with(|b| match b {
        Board::System(c) => c.get_text().unwrap_or_default(),
        Board::Private(s) => s.clone(),
        Board::Unopened => String::new(),
    })
}
pub fn write(text: &str) {
    with(|b| match b {
        // Fails only when another program holds the clipboard; nothing useful to do then.
        Board::System(c) => drop(c.set_text(text)),
        b => *b = Board::Private(text.into()),
    });
}
/// Lets go of the system clipboard, so that its contents are handed over before exit.
pub fn close() {
    *BOARD.lock().unwrap_or_else(PoisonError::into_inner) = Board::Private(String::new());
}
