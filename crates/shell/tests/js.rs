//! Runs tests written in JS: the shell's and the sample apps' own tests, without a screen.

use std::path::Path;
use std::process::Command;

fn run(script: &str, app: &str) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out = Command::new(env!("CARGO_BIN_EXE_newww"))
        .args(["--headless", "--require"])
        .args([root.join(script), root.join(app)])
        .env("TODO_QUIET", "1")
        // Tests must not show up on the desktop of whoever runs them.
        .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent/bus")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout) + String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{text}");
}

#[test]
fn shell() {
    let empty = std::env::temp_dir().join("newww-empty.js");
    std::fs::write(&empty, "").unwrap();
    run("crates/shell/tests/js/shell.js", empty.to_str().unwrap());
}

#[test]
fn desktop() {
    let empty = std::env::temp_dir().join("newww-empty-desktop.js");
    std::fs::write(&empty, "").unwrap();
    run("crates/shell/tests/js/desktop.js", empty.to_str().unwrap());
}

/// Debugs an app through the DevTools protocol.
#[test]
fn inspect() {
    let empty = std::env::temp_dir().join("newww-empty-inspect.js");
    std::fs::write(&empty, "").unwrap();
    run("crates/shell/tests/js/inspect.js", empty.to_str().unwrap());
}

#[test]
fn todo() {
    run("examples/todo/test.js", "examples/todo");
}

/// Needs `newww add` in the app's folder.
#[test]
fn monitor() {
    let installed = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/monitor/node_modules/react").exists();
    if cfg!(feature = "typescript") && installed {
        run("examples/monitor/test.js", "examples/monitor");
    }
}
