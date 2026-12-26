//! Parallel test262 runner.
//!
//! The tests run in a child process on all cores. If the engine takes the whole process down
//! (native stack overflow, out of memory), the parent finds the culprit and carries on.

mod host;
mod meta;
mod worker;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

const USAGE: &str = "\
usage: nw-test262 [options] [path filters under test/]
  A filter matches a file, a folder, or (if neither exists) any path containing it.
  -v, --verbose          list every failure with its full reason
  -j, --jobs N           worker threads (default: all cores)
  --timeout SECS         per test and mode (default 10)
  --save FILE            write the failures to FILE
  --diff FILE            show regressions and fixes against a saved list, and only fail for regressions
  --skip-features A,B    replace the default skip list (use '' to skip nothing)
  --slow N               list the N slowest tests
  --debugger             compile for a debugger, which never stops
Root: $TEST262, or refs/test262 in this folder or a parent.";

/// Not planned for now. QuickJS skips these too, except the last row.
const DEFAULT_SKIP: &[&str] = &[
    "canonical-tz", "decorators", "import-defer", "legacy-regexp", "ShadowRealm",
    "source-phase-imports", "source-phase-imports-module-source", "tail-call-optimization",
    "export-defer",
];

pub struct Options {
    pub root: PathBuf,
    pub verbose: bool,
    pub jobs: usize,
    pub timeout: Duration,
    pub skip: Vec<String>,
    save: Option<String>,
    diff: Option<String>,
    slow: usize,
    filters: Vec<String>,
    pub debugger: bool,
    /// Child mode: run the tests listed on stdin.
    child: bool,
    /// Few enough tests that `print` and panics are shown.
    pub show_output: bool,
}

fn parse_args() -> Result<Options, String> {
    let mut o = Options {
        root: PathBuf::new(),
        verbose: false,
        jobs: std::thread::available_parallelism().map_or(4, |n| n.get()),
        timeout: Duration::from_secs(10),
        skip: DEFAULT_SKIP.iter().map(|s| s.to_string()).collect(),
        save: None,
        diff: None,
        slow: 0,
        filters: Vec::new(),
        debugger: false,
        child: false,
        show_output: false,
    };
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let (name, mut inline) = match a.split_once('=') {
            Some((n, v)) if n.starts_with("--") => (n.to_string(), Some(v.to_string())),
            _ => (a, None),
        };
        let mut value = || {
            inline.take().or_else(|| args.next()).ok_or_else(|| format!("{name} needs a value"))
        };
        let bad = |v: String| format!("bad number: {v}");
        match name.as_str() {
            "-v" | "--verbose" => o.verbose = true,
            "-j" | "--jobs" => o.jobs = value()?.parse().map_err(|_| bad(name.clone()))?,
            "--timeout" => {
                let v: f64 = value()?.parse().map_err(|_| bad(name.clone()))?;
                o.timeout = Duration::try_from_secs_f64(v).map_err(|e| e.to_string())?;
            }
            "--save" => o.save = Some(value()?),
            "--diff" => o.diff = Some(value()?),
            "--slow" => o.slow = value()?.parse().map_err(|_| bad(name.clone()))?,
            "--skip-features" => {
                o.skip = value()?.split(',').filter(|s| !s.is_empty()).map(String::from).collect();
            }
            "--debugger" => o.debugger = true,
            "--child" => o.child = true,
            "--show-output" => o.show_output = true,
            "-h" | "--help" => return Err(USAGE.into()),
            s if s.starts_with('-') => return Err(format!("unknown option {s}\n{USAGE}")),
            s => o.filters.push(s.trim_start_matches("test/").trim_end_matches('/').to_string()),
        }
    }
    o.root = find_root()?;
    Ok(o)
}

fn find_root() -> Result<PathBuf, String> {
    if let Some(p) = std::env::var_os("TEST262") {
        return Ok(p.into());
    }
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    // A git worktree has empty submodule-like folders, so look for the harness itself.
    cwd.ancestors()
        .map(|d| d.join("refs/test262"))
        .find(|p| p.join("harness/assert.js").exists())
        .ok_or_else(|| "refs/test262 not found; set TEST262".into())
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let p = e.path();
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            collect_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "js") {
            out.push(p);
        }
    }
}

/// Test paths relative to `test/`, sorted.
fn find_tests(o: &Options) -> Vec<String> {
    let base = o.root.join("test");
    let mut files = Vec::new();
    let mut contains = Vec::new();
    for f in &o.filters {
        let p = base.join(f);
        if p.is_dir() {
            collect_files(&p, &mut files);
        } else if p.is_file() {
            files.push(p);
        } else {
            contains.push(f);
        }
    }
    let mut out = BTreeSet::new();
    let mut add = |p: &Path, need: &[&String]| {
        let Ok(rel) = p.strip_prefix(&base) else { return };
        let rel = rel.to_string_lossy().replace('\\', "/");
        // These are about calendars that `Temporal` does not have.
        let calendars = rel.starts_with("intl402/Temporal") && !o.filters.iter().any(|f| f.starts_with("intl402"));
        let ok = need.is_empty() || need.iter().any(|n| rel.contains(n.as_str()));
        if ok && !calendars && !rel.contains("_FIXTURE") {
            out.insert(rel);
        }
    };
    files.iter().for_each(|p| add(p, &[]));
    if o.filters.is_empty() || !contains.is_empty() {
        let mut all = Vec::new();
        collect_files(&base, &mut all);
        all.iter().for_each(|p| add(p, &contains));
    }
    out.into_iter().collect()
}

#[derive(Clone, PartialEq)]
pub enum Outcome {
    Pass,
    Skip,
    Fail(String),
}

struct Done {
    outcome: Outcome,
    ms: u32,
}

/// Runs `ids` in one child process. Returns the tests that were running when it died, or None
/// if it finished normally.
fn run_child(
    o: &Options,
    tests: &[String],
    ids: &[usize],
    jobs: usize,
    done: &mut [Option<Done>],
) -> std::io::Result<Option<(Vec<usize>, String)>> {
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.arg("--child")
        .args(["--jobs", &jobs.to_string()])
        .args(["--timeout", &o.timeout.as_secs_f64().to_string()])
        .arg(format!("--skip-features={}", o.skip.join(",")))
        .env("TEST262", &o.root)
        .env("LC_ALL", "en_US")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    if o.debugger {
        cmd.arg("--debugger");
    }
    if tests.len() <= 10 {
        cmd.arg("--show-output");
    } else {
        cmd.stderr(Stdio::null());
    }
    let mut child = cmd.spawn()?;
    let mut list = String::new();
    for &i in ids {
        list.push_str(&format!("{i}\t{}\n", tests[i]));
    }
    if let Some(mut stdin) = child.stdin.take() {
        // Fails only if the child is already dead, which shows below.
        let _ = stdin.write_all(list.as_bytes());
    }
    let mut running = BTreeSet::new();
    let mut finished = false;
    if let Some(out) = child.stdout.take() {
        let progress = std::io::IsTerminal::is_terminal(&std::io::stderr()) && ids.len() > 100;
        let mut count = 0;
        for line in BufReader::new(out).split(b'\n') {
            let line = line?;
            let line = String::from_utf8_lossy(&line);
            let mut f = line.splitn(5, '\t');
            let kind = f.next().unwrap_or("");
            let id = f.next().and_then(|s| s.parse::<usize>().ok());
            match (kind, id) {
                ("S", Some(id)) => {
                    running.insert(id);
                }
                ("R", Some(id)) if id < done.len() => {
                    running.remove(&id);
                    let ms = f.next().and_then(|s| s.parse().ok()).unwrap_or(0);
                    let outcome = match f.next() {
                        Some("P") => Outcome::Pass,
                        Some("K") => Outcome::Skip,
                        _ => Outcome::Fail(f.next().unwrap_or("").replace('\u{1}', "\n")),
                    };
                    done[id] = Some(Done { outcome, ms });
                    count += 1;
                    if progress && count % 256 == 0 {
                        eprint!("\r{count}/{} ", ids.len());
                    }
                }
                ("E", _) => {
                    finished = true;
                    // Hung threads may still be running.
                    let _ = child.kill();
                    break;
                }
                _ => {}
            }
        }
        if progress {
            eprint!("\r                    \r");
        }
    }
    let status = child.wait()?;
    Ok((!finished).then(|| (running.into_iter().collect(), status.to_string())))
}

fn run_all(o: &Options, tests: &[String]) -> std::io::Result<Vec<Option<Done>>> {
    let mut done: Vec<Option<Done>> = tests.iter().map(|_| None).collect();
    loop {
        let left: Vec<usize> = (0..tests.len()).filter(|&i| done[i].is_none()).collect();
        if left.is_empty() {
            return Ok(done);
        }
        let Some((suspects, status)) = run_child(o, tests, &left, o.jobs, &mut done)? else {
            continue;
        };
        if suspects.is_empty() {
            return Err(std::io::Error::other(format!("test process failed to start: {status}")));
        }
        // One of these crashed the process: run each alone to find out which.
        let crash = |s: &str| Done { outcome: Outcome::Fail(format!("crash: {s}")), ms: 0 };
        let mut found = false;
        for &i in &suspects {
            if let Some((_, status)) = run_child(o, tests, &[i], 1, &mut done)? {
                done[i] = Some(crash(&status));
                found = true;
            }
        }
        if !found && o.verbose {
            eprintln!("process died ({status}) but no single test reproduces it");
        }
    }
}

fn folder(path: &str, depth: usize) -> String {
    let parts: Vec<&str> = path.split('/').collect();
    parts[..depth.min(parts.len() - 1)].join("/")
}

fn report(o: &Options, tests: &[String], done: &[Option<Done>], elapsed: Duration) -> std::io::Result<bool> {
    let mut out = std::io::stdout().lock();
    let results = || tests.iter().zip(done).filter_map(|(t, d)| Some((t, d.as_ref()?)));
    let failures: Vec<(&String, &String)> = results()
        .filter_map(|(t, d)| match &d.outcome {
            Outcome::Fail(r) => Some((t, r)),
            _ => None,
        })
        .collect();

    let shown = if o.verbose { failures.len() } else { 40 };
    for (t, r) in failures.iter().take(shown) {
        if o.verbose {
            writeln!(out, "FAIL {t}\n     {}", r.replace('\n', "\n     "))?;
        } else {
            let line: String = r.lines().next().unwrap_or("").chars().take(140).collect();
            writeln!(out, "FAIL {t}: {line}")?;
        }
    }
    if failures.len() > shown {
        writeln!(out, "... and {} more (-v lists all)", failures.len() - shown)?;
    }

    // Folder summary, at the first depth that tells folders apart.
    let depth = (2..5)
        .find(|&d| tests.iter().map(|t| folder(t, d)).collect::<BTreeSet<_>>().len() > 1)
        .unwrap_or(2);
    let mut folders: BTreeMap<String, [usize; 3]> = BTreeMap::new();
    let mut total = [0usize; 3];
    for (t, d) in results() {
        let k = match d.outcome {
            Outcome::Pass => 0,
            Outcome::Fail(_) => 1,
            Outcome::Skip => 2,
        };
        folders.entry(folder(t, depth)).or_default()[k] += 1;
        total[k] += 1;
    }
    let line = |name: &str, [p, f, s]: [usize; 3]| {
        let pct = if p + f == 0 { 100.0 } else { 100.0 * p as f64 / (p + f) as f64 };
        // Never round a failure away.
        let pct = if f > 0 { pct.min(99.9) } else { pct };
        format!("{name:44} {p:6} pass {f:6} fail {s:6} skip {pct:6.1}%")
    };
    writeln!(out)?;
    let perfect = folders.values().filter(|c| c[1] == 0).count();
    for (name, c) in &folders {
        if c[1] > 0 || folders.len() <= 30 {
            writeln!(out, "{}", line(name, *c))?;
        }
    }
    if folders.len() > 30 && perfect > 0 {
        writeln!(out, "{perfect} folders without failures")?;
    }
    writeln!(out, "{} in {:.1}s", line("TOTAL", total), elapsed.as_secs_f64())?;

    if o.slow > 0 {
        let mut by_time: Vec<_> = results().map(|(t, d)| (d.ms, t)).collect();
        by_time.sort_by(|a, b| b.cmp(a));
        for (ms, t) in by_time.iter().take(o.slow) {
            writeln!(out, "{ms:7} ms  {t}")?;
        }
    }

    let mut good = failures.is_empty();
    if let Some(file) = &o.diff {
        let old = std::fs::read_to_string(file)?;
        let old: HashMap<&str, &str> =
            old.lines().map(|l| l.split_once('\t').unwrap_or((l, ""))).collect();
        let new: BTreeSet<&str> = failures.iter().map(|(t, _)| t.as_str()).collect();
        let fixed: Vec<&str> = results()
            .filter(|(t, d)| d.outcome == Outcome::Pass && old.contains_key(t.as_str()))
            .map(|(t, _)| t.as_str())
            .collect();
        let broken: Vec<&str> = new.into_iter().filter(|t| !old.contains_key(t)).collect();
        good = broken.is_empty();
        for (title, list) in [("FIXED", &fixed), ("REGRESSED", &broken)] {
            writeln!(out, "\n{title}: {}", list.len())?;
            let max = if o.verbose { list.len() } else { 40 };
            list.iter().take(max).try_for_each(|t| writeln!(out, "  {t}"))?;
        }
    }
    if let Some(file) = &o.save {
        let mut s = String::new();
        for (t, r) in &failures {
            s.push_str(&format!("{t}\t{}\n", r.lines().next().unwrap_or("").replace('\t', " ")));
        }
        std::fs::write(file, s)?;
    }
    Ok(good)
}

fn main() -> ExitCode {
    let o = match parse_args() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    if o.child {
        worker::child_main(o);
    }
    let start = Instant::now();
    let tests = find_tests(&o);
    if tests.is_empty() {
        eprintln!("no tests match");
        return ExitCode::from(2);
    }
    match run_all(&o, &tests).and_then(|done| report(&o, &tests, &done, start.elapsed())) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(2)
        }
    }
}
