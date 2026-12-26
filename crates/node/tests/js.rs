//! Runs every `tests/js/*.{js,mjs}` in a process of its own, in an empty directory.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const LIMIT: Duration = Duration::from_secs(20);

/// The `node` example, which cargo builds along with the tests.
fn node() -> PathBuf {
    let own = std::env::current_exe().unwrap();
    own.ancestors().map(|d| d.join("examples/node")).find(|f| f.is_file()).unwrap()
}

/// Output of a failed test.
fn run(file: &Path) -> Result<(), String> {
    let name = file.file_name().unwrap().to_string_lossy().into_owned();
    let dir = std::env::temp_dir().join(format!("nw-node-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut child = Command::new(node())
        .arg(file)
        .current_dir(&dir)
        .env("NEWWW_JS_DIR", concat!(env!("CARGO_MANIFEST_DIR"), "/js"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let pipes: [Box<dyn Read + Send>; 2] = [Box::new(child.stdout.take().unwrap()), Box::new(child.stderr.take().unwrap())];
    let readers = pipes.map(|mut p| {
        std::thread::spawn(move || {
            let mut s = Vec::new();
            let _ = p.read_to_end(&mut s);
            String::from_utf8_lossy(&s).into_owned()
        })
    });
    let start = Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break Some(s);
        }
        if start.elapsed() > LIMIT {
            let _ = child.kill();
            break None;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let _ = child.wait();
    let _ = std::fs::remove_dir_all(&dir);
    if status.is_some_and(|s| s.success()) {
        return Ok(());
    }
    let output: String = readers.into_iter().map(|r| r.join().unwrap()).collect();
    Err(format!("{name}: {}\n{output}", status.map_or("timed out".into(), |s| s.to_string())))
}

#[test]
fn js() {
    let only = std::env::var("ONLY").unwrap_or_default();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/js");
    let mut files: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
    files.retain(|f| f.extension().is_some_and(|e| e == "js" || e == "mjs") && f.to_string_lossy().contains(&only));
    let (queue, failed) = (Mutex::new(files), Mutex::new(Vec::new()));
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                while let Some(f) = { queue.lock().unwrap().pop() } {
                    if let Err(e) = run(&f) {
                        failed.lock().unwrap().push(e);
                    }
                }
            });
        }
    });
    let failed = failed.into_inner().unwrap();
    assert!(failed.is_empty(), "FAILED\n{}", failed.join("\n"));
}
