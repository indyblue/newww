//! How many instructions it takes to start, against recorded numbers. Unlike times, the counts hardly
//! depend on what else the machine does. For checkpoints:
//!
//!     cargo test --release -p newww --test startup -- --ignored --nocapture
#![cfg(target_os = "linux")]

use perf_event::{Builder, events::Hardware};
use std::path::Path;
use std::process::Command;

/// Name, millions of instructions, arguments. Installed fonts make a difference of some millions.
const RECORDED: &[(&str, u64, &[&str])] = &[
    ("console.log", 17, &["hello.js"]),
    ("empty window", 136, &["--headless", "window.js"]),
    ("first frame of the todo app", 362, &["--shot", "todo.png", concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/todo")]),
];

const WINDOW: &str = "const { app, BrowserWindow } = require('newww');
app.whenReady().then(async () => {
  const win = new BrowserWindow();
  await win.loadURL('data:text/html,<title>Empty</title>');
  await win.webContents.executeJavaScript('new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)))');
  app.exit(0);
});";

fn count(dir: &Path, args: &[&str]) -> u64 {
    // Counts in child processes as well, but not in the kernel.
    let mut builder = Builder::new().kind(Hardware::INSTRUCTIONS);
    builder.inherit(true);
    let mut counter = builder.build().unwrap();
    counter.enable().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_newww"))
        .args(args)
        .current_dir(dir)
        .env("LC_ALL", "en_US.UTF-8")
        .env("TODO_QUIET", "1")
        .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent/bus")
        .env("DBUS_SYSTEM_BUS_ADDRESS", "unix:path=/nonexistent/bus")
        .output()
        .unwrap();
    counter.disable().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    counter.read().unwrap() / 1_000_000
}

#[test]
#[ignore = "for release builds"]
fn instructions() {
    assert!(!cfg!(debug_assertions), "needs --release");
    let dir = std::env::temp_dir().join(format!("newww-startup-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("hello.js"), "console.log('hello')").unwrap();
    std::fs::write(dir.join("window.js"), WINDOW).unwrap();
    let mut grown = Vec::new();
    for (name, recorded, args) in RECORDED {
        let now = (0..5).map(|_| count(&dir, args)).min().unwrap();
        println!("{name}: {now} million instructions, recorded {recorded}");
        if now * 100 > recorded * 105 {
            grown.push(name);
        }
    }
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(grown.is_empty(), "more than 5% above the recorded numbers: {grown:?}");
}
