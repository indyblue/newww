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
        .env("DBUS_SYSTEM_BUS_ADDRESS", "unix:path=/nonexistent/bus")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout) + String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{text}");
}

/// Runs `tests/js/<name>.js` with an app that does nothing.
fn run_alone(name: &str) {
    let empty = std::env::temp_dir().join(format!("newww-empty-{name}.js"));
    std::fs::write(&empty, "").unwrap();
    run(&format!("crates/shell/tests/js/{name}.js"), empty.to_str().unwrap());
}

#[test]
fn shell() {
    run_alone("shell");
}

#[test]
fn desktop() {
    run_alone("desktop");
}

#[test]
fn system() {
    run_alone("system");
}

#[test]
fn session() {
    run_alone("session");
}

#[test]
fn debugger() {
    run_alone("debugger");
}

/// `newww --test`, with a test that leaves its window open.
#[test]
fn test_files() {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/js/window.test.js");
    let out = Command::new(env!("CARGO_BIN_EXE_newww")).arg("--test").arg(file).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && text.contains("ℹ pass 1\n"), "{text}{}", String::from_utf8_lossy(&out.stderr));
}

/// Debugs an app through the DevTools protocol.
#[test]
fn inspect() {
    let empty = std::env::temp_dir().join("newww-empty-inspect.js");
    std::fs::write(&empty, "").unwrap();
    run("crates/shell/tests/js/inspect.js", empty.to_str().unwrap());
}

#[test]
fn elements() {
    run_alone("elements");
}

#[test]
fn todo() {
    run("examples/todo/test.js", "examples/todo");
}

#[test]
fn browser() {
    run("examples/browser/test.js", "examples/browser");
}

#[test]
fn notebook() {
    run("examples/notebook/test.js", "examples/notebook");
}

/// Needs `newww add` in the app's folder.
#[test]
fn monitor() {
    let installed = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/monitor/node_modules/react").exists();
    if cfg!(feature = "typescript") && installed {
        run("examples/monitor/test.js", "examples/monitor");
    }
}
