//! Hostile and broken scripts. Each has to end by itself, with an exception or soon after it is
//! interrupted: no panic, no stack overflow, no memory far above the limit, no endless native code.
//!
//! There are three kinds: the lines of `stress/hostile.js`; calls of all built-in functions with odd
//! values, by `stress/calls.js`; and mutated sources, from `refs/test262` when it is there. The same
//! seed gives the same scripts. For more than the short default:
//!
//!     STRESS_COUNT=100000 STRESS_TIME=300 STRESS_SEED=7 cargo test --release -p nw-js --test stress -- --nocapture
//!
//! Scripts that fail are kept in the target folder, in `tmp/stress`.

use nw_js::{Context, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const STACK: usize = 64 << 20;
/// How long a script may take to react to being interrupted.
const GRACE: Duration = Duration::from_secs(20);
/// How long a script may run before it is interrupted. Half of the hostile ones never end.
fn time() -> Duration {
    Duration::from_millis(number("STRESS_TIME", 50) as u64)
}
/// Limit for the engine, and what may never be in use.
const MEMORY: usize = 1 << 30;
const TOO_MUCH: usize = 5 << 30;

#[test]
fn hostile() {
    run_all("hostile", HOSTILE.lines().count());
}
#[test]
fn calls() {
    run_all("calls", number("STRESS_COUNT", 500) / 10);
}
#[test]
fn mutated() {
    run_all("mutated", number("STRESS_COUNT", 500));
}

fn number(name: &str, default: usize) -> usize {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

// ------------------------------------------------------------ processes

/// Runs scripts `0..count` in child processes. Fails with those that broke one.
fn run_all(kind: &str, count: usize) {
    const BATCH: usize = 10;
    let next = AtomicUsize::new(0);
    let failed = Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..std::thread::available_parallelism().map_or(1, |n| n.get().div_ceil(4)) {
            s.spawn(|| {
                loop {
                    let mut at = next.fetch_add(BATCH, Ordering::Relaxed);
                    let end = (at + BATCH).min(count);
                    if at >= end {
                        break;
                    }
                    while let Some((index, why)) = run_child(kind, at, end) {
                        eprintln!("{kind} {index}: {why}");
                        failed.lock().unwrap().push((index, why));
                        at = index + 1;
                    }
                }
            });
        }
    });
    let mut failed = failed.into_inner().unwrap();
    failed.sort();
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("stress");
    std::fs::create_dir_all(&dir).unwrap();
    for (index, why) in &failed {
        let file = dir.join(format!("{kind}-{}-{index}.js", number("STRESS_SEED", 1)));
        std::fs::write(&file, source(kind, *index)).unwrap();
        eprintln!("{}: {why}", file.display());
    }
    assert!(failed.is_empty(), "{} of {count} scripts failed", failed.len());
}

/// Runs scripts `at..end` in one process. Returns the one that broke it, and how.
fn run_child(kind: &str, at: usize, end: usize) -> Option<(usize, String)> {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["child", "--exact", "--ignored", "--nocapture"])
        .env("STRESS_CHILD", format!("{kind} {at} {end}"))
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let (mut index, mut why) = (at, None);
    for line in BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok) {
        if let Some(n) = line.strip_prefix("script ") {
            index = n.parse().unwrap();
        } else if let Some(w) = line.strip_prefix("failed ") {
            why = Some(w.to_string());
        }
    }
    let status = child.wait().unwrap();
    (!status.success()).then(|| (index, why.unwrap_or(status.to_string())))
}

fn say(text: &str) {
    let mut out = std::io::stdout().lock();
    writeln!(out, "\n{}", text.replace('\n', " ")).unwrap();
    out.flush().unwrap();
}
/// Hanging code can only be stopped with its process.
fn give_up(why: &str) -> ! {
    say(&format!("failed {why}"));
    std::process::exit(1)
}

#[test]
#[ignore = "started by the others"]
fn child() {
    let Ok(job) = std::env::var("STRESS_CHILD") else { return };
    let mut job = job.split(' ');
    let kind = job.next().unwrap().to_string();
    let mut limit = || job.next().unwrap().parse::<usize>().unwrap();
    let range = limit()..limit();
    // Native functions turn panics into exceptions, so look for them here.
    std::panic::set_hook(Box::new(|info| give_up(&info.to_string())));

    let started = std::sync::Arc::new(Mutex::new(Instant::now()));
    let clock = started.clone();
    let work = move || {
        for i in range {
            *clock.lock().unwrap() = Instant::now();
            say(&format!("script {i}"));
            run(source(&kind, i));
            nw_js::heap::collect();
        }
    };
    let worker = std::thread::Builder::new().stack_size(STACK).spawn(work).unwrap();
    while !worker.is_finished() {
        std::thread::sleep(Duration::from_millis(20));
        if started.lock().unwrap().elapsed() > time() + GRACE {
            give_up("does not stop");
        }
        if memory() > TOO_MUCH {
            give_up("takes too much memory");
        }
    }
    worker.join().unwrap();
}

/// Resident bytes, or 0 where that is unknown.
fn memory() -> usize {
    let statm = std::fs::read_to_string("/proc/self/statm").unwrap_or_default();
    statm.split(' ').nth(1).and_then(|n| n.parse::<usize>().ok()).unwrap_or(0) * 4096
}

fn run(source: Vec<u8>) {
    let mut ctx = Context::new();
    ctx.set_stack_size(STACK - (8 << 20));
    nw_js::heap::limit_memory(memory, MEMORY);
    let end = Instant::now() + time();
    ctx.interrupt = Some(Rc::new(move || Instant::now() > end));
    let global = ctx.global();
    for name in ["print", "$DONE"] {
        ctx.method(&global, name, 1, |_, _, _| Ok(Value::Undefined));
    }
    let result = if source.windows(8).any(|w| w == b"[module]") {
        ctx.eval_module(&source, "stress.js").map(drop)
    } else {
        ctx.eval(&source, "stress.js").map(drop)
    };
    if let Err(e) = result {
        ctx.describe_error(&e);
    }
    let _ = ctx.run_jobs();
}

// ------------------------------------------------------------ scripts

const HOSTILE: &str = include_str!("stress/hostile.js");

fn source(kind: &str, index: usize) -> Vec<u8> {
    let mut random = Random((number("STRESS_SEED", 1) as u64) << 32 | index as u64);
    match kind {
        "hostile" => HOSTILE.lines().nth(index).unwrap().into(),
        "calls" => format!("var seed = {};\n{}", random.below(1 << 31), include_str!("stress/calls.js")).into(),
        _ => mutated_source(&mut random),
    }
}

/// SplitMix64
struct Random(u64);
impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) % n.max(1) as u64) as usize
    }
    fn of<'a, T>(&mut self, list: &'a [T]) -> &'a T {
        &list[self.below(list.len())]
    }
}

/// A file somewhere below `dir`.
fn any_file(random: &mut Random, dir: PathBuf) -> PathBuf {
    let mut at = dir;
    while at.is_dir() {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(&at).unwrap().map(|e| e.unwrap().path()).collect();
        entries.sort();
        at = random.of(&entries).clone();
    }
    at
}

fn mutated_source(random: &mut Random) -> Vec<u8> {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let test262 = crates.join("../refs/test262");
    let (mut out, dir) = if test262.is_dir() {
        let harness = ["assert.js", "sta.js", "propertyHelper.js", "compareArray.js"];
        let read = |f| std::fs::read(test262.join("harness").join(f)).unwrap();
        (harness.map(read).concat(), test262.join("test"))
    } else {
        (Vec::new(), crates.join("node/tests/js"))
    };
    let read = |random: &mut Random| {
        let text = std::fs::read(any_file(random, dir.clone())).unwrap();
        tokens(&String::from_utf8_lossy(&text))
    };
    let mut list = read(random);
    let other = read(random);
    for _ in 0..1 + random.below(4) {
        let at = random.below(list.len() + 1);
        let end = (at + 1 + random.below(8)).min(list.len());
        match random.below(8) {
            0 => drop(list.drain(at..end)),
            1 => {
                let part = list[at..end].to_vec();
                list.splice(at..at, part);
            }
            2 if !list.is_empty() => {
                let (a, b) = (random.below(list.len()), random.below(list.len()));
                list.swap(a, b);
            }
            3 => {
                let from = random.below(other.len());
                list.splice(at..at, other[from..(from + 40).min(other.len())].iter().cloned());
            }
            4 => {
                // Nesting
                let part = list[at..end].concat();
                list.insert(at, part.repeat(*random.of(&[10, 1000, 100_000])));
            }
            _ => {
                let end = if random.below(2) == 0 { at } else { end };
                list.splice(at..end, [format!(" {} ", random.of(VALUES))]);
            }
        }
    }
    out.extend(list.concat().into_bytes());
    out
}

/// What scripts rarely expect.
const VALUES: &[&str] = &[
    "0", "-1", "-0", "1e9", "2**31", "(2**32-1)", "2**53", "NaN", "Infinity", "undefined", "null", "''", "1n", "(-1n<<70n)",
    "[]", "{}", "({})", "[,]", "Symbol()", "Symbol.iterator", "this", "globalThis", "arguments", "eval", "Object.prototype",
    "Array.prototype", "new Proxy({}, {})", "new Proxy([], Reflect)", "new Proxy(function () {}, {})", "'x'.repeat(1e6)",
    "'\\u{1F600}\\uD800'", "new Array(1e9)", "Array(1e5).fill(0)", "{ length: 2 ** 53 - 1 }", "new Uint8Array(8)",
    "new ArrayBuffer(8, { maxByteLength: 16 })", "(() => { throw 1 })", "{ valueOf() { throw 1 } }", "{ get then() { return 1 } }",
    "function* () { yield* arguments }", "async () => { await 0 }", "class extends Array {}", "/(?:a|b)*?/dgv", "yield", "await",
    "super", "new.target", "import.meta", "delete", "typeof", "...", "=>", "?.", "**", "\\u0061", "`${", "}", "(", ")", "[", "]", ";",
    "with ({})", "for (;;)", "break", "continue", "return", "using x = null;", "debugger", "#x", "@", "<!--", "/*", "'use strict';",
];

/// Words, numbers, spaces and single other characters.
fn tokens(s: &str) -> Vec<String> {
    let class = |c: char| if c.is_alphanumeric() || c == '_' || c == '$' { 0 } else if c.is_whitespace() { 1 } else { 2 };
    let mut out: Vec<String> = Vec::new();
    let mut last = 2;
    for c in s.chars() {
        let now = class(c);
        match out.last_mut().filter(|_| now == last && now != 2) {
            Some(t) => t.push(c),
            None => out.push(c.into()),
        }
        last = now;
    }
    out
}
