//! Runs tests written in JS: the shell's and the sample apps' own tests, without a screen.

use std::path::Path;
use std::process::Command;

fn run(script: &str, app: &str) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out = Command::new(env!("CARGO_BIN_EXE_newww"))
        .args(["--headless", "--require"])
        .args([root.join(script), root.join(app)])
        .env("TODO_QUIET", "1")
        .env("LC_ALL", "en_GB.UTF-8")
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

#[test]
fn photos() {
    run("examples/photos/test.js", "examples/photos");
}

/// Needs `newww add` in the app's folder.
#[test]
fn monitor() {
    let installed = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/monitor/node_modules/react").exists();
    if cfg!(feature = "typescript") && installed {
        run("examples/monitor/test.js", "examples/monitor");
    }
}

/// `newww check` without TypeScript, and with a stand-in that shows what it is asked to check.
#[test]
fn check() {
    let dir = std::env::temp_dir().join(format!("newww-check-{}", std::process::id()));
    let ts = dir.join("node_modules/typescript");
    std::fs::create_dir_all(ts.join("lib")).unwrap();
    let run = |version: &str| {
        std::fs::write(ts.join("package.json"), format!(r#"{{ "version": "{version}", "type": "module" }}"#)).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_newww")).arg("check").arg(&dir).output().unwrap();
        (out.status.code(), String::from_utf8([out.stdout, out.stderr].concat()).unwrap())
    };
    let (code, text) = run("6.0.0");
    assert!(code == Some(1) && text.contains("newww add -D typescript"), "{text}");

    std::fs::write(dir.join("index.js"), "").unwrap();
    std::fs::write(ts.join("lib/getExePath.js"), "export default ({ path }) => path.join(import.meta.dirname, 'tsc');").unwrap();
    let tsc = ts.join("lib/tsc");
    std::fs::write(&tsc, "#!/bin/sh\ncat \"$2\"\nexit 2\n").unwrap();
    std::fs::set_permissions(&tsc, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let (code, text) = run("7.1.0");
    assert!(code == Some(2) && text.contains("index.js\"") && text.contains("newww.d.ts\""), "{text}");
    assert_eq!(std::fs::read_dir(dir.join("node_modules")).unwrap().count(), 1);
    std::fs::remove_dir_all(dir).unwrap();
}
