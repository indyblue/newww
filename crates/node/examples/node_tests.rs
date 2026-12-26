//! Runs Node's own tests (`test/parallel`, fetched by `scripts/fetch-refs.sh`) with the `node`
//! example, and shows the pass rate for each module.
//!
//! They run in a sandbox of `bwrap`: some send signals to all processes, which must not get out.
//! They see the system's programs, the project and nothing else of this machine; only the scratch folder
//! and the current one can be written, and there is no network but the loopback device.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const USAGE: &str = "\
usage: node_tests [options] [modules or parts of file names]
  -v           why each test failed
  -j N         tests at a time (default: all cores)
  -t SECS      timeout (default 20)
  --save FILE  write the failures to FILE
  --diff FILE  only show what changed against such a file";

/// Modules, and the starts of the names of their tests.
const MODULES: &[(&str, &[&str])] = &[
    ("assert", &["assert"]),
    ("buffer", &["buffer"]),
    ("child_process", &["child-process"]),
    ("crypto", &["crypto", "webcrypto"]),
    ("events", &["event", "events", "eventtarget", "abortcontroller", "aborted"]),
    ("fs", &["fs", "file"]),
    ("http", &["http"]),
    ("https", &["https"]),
    ("net", &["net"]),
    ("path", &["path"]),
    ("process", &["process", "next-tick", "nexttick", "promise", "unhandled"]),
    ("querystring", &["querystring"]),
    ("readline", &["readline"]),
    ("stream", &["stream", "stream2", "stream3", "streams", "pipe", "webstream", "webstreams"]),
    ("string_decoder", &["string-decoder"]),
    ("timers", &["timers", "timer", "set"]),
    ("tls", &["tls"]),
    ("url", &["url", "whatwg-url"]),
    ("util", &["util"]),
    ("vm", &["vm"]),
    ("worker_threads", &["worker"]),
    ("zlib", &["zlib"]),
];

/// Tests of V8, of Node's insides or of things that are not planned: by flags, by what they
/// load, and by name.
const SKIP_FLAGS: &[&str] = &[
    "--expose-internals", "--expose_internals", "--permission", "--experimental", "--inspect", "--allow-natives-syntax", "--allow_natives_syntax",
    "--abort-on-uncaught-exception", "--js-", "--harmony", "--max-", "--stack-size", "--node-snapshot", "--build-snapshot", "--zero-fill", "--interpreted",
    "--cpu-prof", "--heap", "--trace-gc", "--trace-events", "--trace-sync-io", "--jitless", "--force", "--secure-heap", "--enable-fips", "--openssl",
];
const SKIP_CODE: &[&str] = &[
    "internalBinding", "require('internal/", "process.binding(", "require('../common/heap", "require('http2')", "require('node:http2')", "require('cluster')", "require('inspector", "require('../common/wpt",
    "require('v8')", "require('node:v8')", "startSnapshot", "require('../common/udp", "--permission", "require('../common/quic", "stream/iter", "zlib/iter",
];
const SKIP_NAMES: &[&str] = &["-permission", "-inspector", "-snapshot", "-wpt", "-wasi", "-quic", "-http2", "-h2", "-heapdump", "-heapsnapshot", "-cpu-prof", "-fips", "-engine", "-v8-", "-async-hooks", "-async-wrap", "-domain"];

struct Test {
    module: &'static str,
    file: String,
    flags: Vec<String>,
}

#[derive(PartialEq)]
enum Outcome {
    Pass,
    Skip,
    Fail(String),
}

#[derive(Default)]
struct Options {
    verbose: bool,
    jobs: usize,
    timeout: Duration,
    save: Option<String>,
    diff: Option<String>,
    filters: Vec<String>,
}

fn options() -> Option<Options> {
    let mut o = Options { jobs: std::thread::available_parallelism().map_or(4, |n| n.get()), timeout: Duration::from_secs(20), ..Default::default() };
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "-v" => o.verbose = true,
            "-j" => o.jobs = args.next()?.parse().ok()?,
            "-t" => o.timeout = Duration::from_secs(args.next()?.parse().ok()?),
            "--save" => o.save = Some(args.next()?),
            "--diff" => o.diff = Some(args.next()?),
            _ if a.starts_with('-') => return None,
            _ => o.filters.push(a),
        }
    }
    Some(o)
}

/// The module that a test is for: the one with the longest matching name.
fn module_of(file: &str) -> Option<&'static str> {
    let name = file.strip_prefix("test-")?;
    let fits = |start: &&&str| name.strip_prefix(**start).is_some_and(|rest| rest.starts_with(['-', '.']));
    let longest = |m: &(&'static str, &[&str])| m.1.iter().filter(fits).map(|s| s.len()).max().map(|n| (n, m.0));
    MODULES.iter().filter_map(longest).max().map(|m| m.1)
}

fn find(root: &Path, o: &Options) -> Vec<Test> {
    let dir = root.join("test/parallel");
    let mut tests = Vec::new();
    for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
        let file = e.file_name().to_string_lossy().into_owned();
        let Some(module) = module_of(&file) else { continue };
        let wanted = |f: &String| if MODULES.iter().any(|m| m.0 == f) { module == f } else { file.contains(f.as_str()) };
        if !(o.filters.is_empty() || o.filters.iter().any(wanted)) || SKIP_NAMES.iter().any(|s| file.contains(s)) {
            continue;
        }
        let Ok(code) = std::fs::read_to_string(e.path()) else { continue };
        let flags: Vec<String> = code.lines().filter_map(|l| l.strip_prefix("// Flags:")).flat_map(str::split_whitespace).map(Into::into).collect();
        if flags.iter().any(|f| SKIP_FLAGS.iter().any(|s| f.starts_with(s))) || SKIP_CODE.iter().any(|s| code.contains(s)) {
            continue;
        }
        tests.push(Test { module, file, flags });
    }
    tests.sort_by(|a, b| (a.module, &a.file).cmp(&(b.module, &b.file)));
    tests
}

/// Runs a test in a process group of its own, with a folder for its files.
fn run(root: &Path, scratch: &Path, id: usize, t: &Test, timeout: Duration) -> Outcome {
    let dir = scratch.join(id.to_string());
    let log = dir.join("log");
    let start = || -> std::io::Result<_> {
        std::fs::create_dir_all(&dir)?;
        let out = std::fs::File::create(&log)?;
        let node = std::env::current_exe()?.with_file_name("node");
        let mut c = Command::new(node);
        c.args(&t.flags).arg(root.join("test/parallel").join(&t.file)).current_dir(&dir);
        c.env("NODE_TEST_DIR", &dir).env("TEST_SERIAL_ID", id.to_string()).env("NODE_SKIP_FLAG_CHECK", "1").env("HOME", &dir);
        c.stdin(Stdio::null()).stdout(out.try_clone()?).stderr(out);
        std::os::unix::process::CommandExt::process_group(&mut c, 0);
        c.spawn()
    };
    let mut child = match start() {
        Ok(c) => c,
        Err(e) => return Outcome::Fail(format!("cannot start: {e}")),
    };
    let end = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(5)),
            _ => break None,
        }
    };
    // Also what the test has left running.
    let _ = nix::sys::signal::killpg(nix::unistd::Pid::from_raw(child.id().cast_signed()), nix::sys::signal::SIGKILL);
    let _ = child.wait();
    let text = String::from_utf8_lossy(&std::fs::read(&log).unwrap_or_default()).into_owned();
    let _ = std::fs::remove_dir_all(&dir);
    match status {
        Some(s) if s.success() => if text.contains("1..0 # Skipped") { Outcome::Skip } else { Outcome::Pass },
        Some(s) => Outcome::Fail(reason(&text).unwrap_or_else(|| s.to_string())),
        None => Outcome::Fail("timeout".into()),
    }
}

/// The line of the output that names the error, and where in the test it was.
fn reason(text: &str) -> Option<String> {
    let from = text.lines().skip_while(|l| !(l.contains("Error") || l.starts_with("Uncaught") || l.starts_with("Mismatched")));
    // With what an assertion compared, which comes before the stack.
    let what: Vec<&str> = from.take_while(|l| !l.trim_start().starts_with("at ")).map(str::trim).filter(|l| !l.is_empty()).take(12).collect();
    let what = what.join(" ").replace("AssertionError [ERR_ASSERTION]: ", "").replace("Expected values to be strictly ", "");
    let place = text.lines().filter_map(|l| l.split_once("/test/parallel/test-")).find_map(|l| l.1.split_once(':')).map_or("", |l| l.1.trim_end_matches([')', ' ', '{']));
    (!what.is_empty()).then(|| format!("{place} {}", what.chars().take(300).collect::<String>()))
}

fn main() -> ExitCode {
    let Some(o) = options() else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let here = std::env::current_dir().unwrap_or_default();
    let Some(root) = here.ancestors().map(|d| d.join("refs/node")).find(|d| d.join("test/common/index.js").exists()) else {
        eprintln!("refs/node not found: scripts/fetch-refs.sh gets it");
        return ExitCode::from(2);
    };
    let exe = std::env::current_exe().unwrap_or_default();
    // Set in the sandbox.
    let Some(scratch) = std::env::var_os("NODE_TESTS_SCRATCH").map(PathBuf::from) else {
        let scratch = exe.with_file_name(format!("node-tests-{}", std::process::id()));
        let code = sandbox(&exe, &scratch, &here, &root);
        let _ = std::fs::remove_dir_all(&scratch);
        return code;
    };

    let begin = Instant::now();
    let tests = find(&root, &o);
    let next = AtomicUsize::new(0);
    let outcomes = Mutex::new(BTreeMap::new());
    std::thread::scope(|s| {
        for _ in 0..o.jobs {
            s.spawn(|| while let i = next.fetch_add(1, Ordering::Relaxed) && let Some(t) = tests.get(i) {
                let outcome = run(&root, &scratch, i, t, o.timeout);
                outcomes.lock().expect("no panic").insert(i, outcome);
            });
        }
    });
    let outcomes = outcomes.into_inner().expect("no panic");
    report(&o, &tests, &outcomes.into_values().collect::<Vec<_>>());
    println!("{:.0?}", begin.elapsed());
    ExitCode::SUCCESS
}

fn sandbox(exe: &Path, scratch: &Path, here: &Path, root: &Path) -> ExitCode {
    if let Err(e) = std::fs::create_dir(scratch) {
        eprintln!("{}: {e}", scratch.display());
        return ExitCode::from(2);
    }
    let mut c = Command::new("bwrap");
    for dir in ["/usr", "/etc", "/bin", "/sbin", "/lib", "/lib64"] {
        c.args(["--ro-bind-try", dir, dir]);
    }
    c.args(["--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp", "--unshare-pid", "--unshare-net", "--die-with-parent"]);
    // The JS files next to the crate, for NEWWW_JS_DIR.
    let own = Path::new(env!("CARGO_MANIFEST_DIR"));
    for dir in exe.parent().into_iter().chain([root, own]) {
        c.arg("--ro-bind").args([dir, dir]);
    }
    // The folder that `--save` writes to, and the one for the tests.
    c.arg("--bind").args([here, here]).arg("--bind").args([scratch, scratch]);
    c.args(["--setenv", "NODE_TESTS_SCRATCH"]).args([scratch, exe]).args(std::env::args_os().skip(1));
    match c.status() {
        Ok(s) => ExitCode::from(s.code().map_or(1, |c| c as u8)),
        Err(e) => {
            eprintln!("bwrap, which keeps the tests away from other processes: {e}");
            ExitCode::from(2)
        }
    }
}

fn report(o: &Options, tests: &[Test], outcomes: &[Outcome]) {
    let mut table: BTreeMap<&str, [usize; 3]> = BTreeMap::new();
    let mut failures = BTreeMap::new();
    for (t, r) in tests.iter().zip(outcomes) {
        let column = match r {
            Outcome::Pass => 0,
            Outcome::Fail(why) => {
                failures.insert(t.file.as_str(), why.as_str());
                1
            }
            Outcome::Skip => 2,
        };
        table.entry(t.module).or_default()[column] += 1;
        table.entry("~ all").or_default()[column] += 1;
    }
    if o.verbose {
        failures.iter().for_each(|(f, why)| println!("{f}: {why}"));
    }
    if let Some(old) = o.diff.as_ref().and_then(|f| std::fs::read_to_string(f).ok()) {
        let old: Vec<&str> = old.lines().filter_map(|l| l.split_once(": ")).map(|l| l.0).collect();
        failures.iter().filter(|f| !old.contains(f.0)).for_each(|(f, why)| println!("BROKEN {f}: {why}"));
        let ran = |f: &&&str| tests.iter().any(|t| t.file == **f);
        old.iter().filter(|f| !failures.contains_key(*f)).filter(ran).for_each(|f| println!("fixed {f}"));
    }
    if let Some(file) = &o.save {
        let text: String = failures.iter().map(|(f, why)| format!("{f}: {why}\n")).collect();
        if let Err(e) = std::fs::write(file, text) {
            eprintln!("{file}: {e}");
        }
    }
    println!("{:<16}{:>6}{:>6}{:>6}{:>6}", "module", "pass", "fail", "skip", "%");
    for (name, [pass, fail, skip]) in table {
        println!("{name:<16}{pass:>6}{fail:>6}{skip:>6}{:>5}%", 100 * pass / (pass + fail).max(1));
    }
}
