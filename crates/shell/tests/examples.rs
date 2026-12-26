//! Runs the sample apps' own tests, without a screen.

use std::path::Path;
use std::process::Command;

fn run(app: &str) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples").join(app);
    let out = Command::new(env!("CARGO_BIN_EXE_newww"))
        .args(["--headless", "--require"])
        .args([root.join("test.js"), root])
        .env("TODO_QUIET", "1")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout) + String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{text}");
}

#[test]
fn todo() {
    run("todo");
}

/// Needs `newww add` in the app's folder.
#[test]
fn monitor() {
    let installed = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/monitor/node_modules/react").exists();
    if cfg!(feature = "typescript") && installed {
        run("monitor");
    }
}
