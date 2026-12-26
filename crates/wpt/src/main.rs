//! Runs web-platform-tests in parallel: every worker is a child process that gets one test at a
//! time, and is replaced when a test crashes it or takes too long.

mod worker;

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitCode, Stdio};
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

const USAGE: &str = "\
usage: nw-wpt [options] [path filters, like css/css-flexbox]
  -v, --verbose    print why each test fails
  -j, --jobs N     processes (default: all cores)
  --save FILE      write the failures to FILE
  --diff FILE      show regressions and fixes against a saved list
  --png DIR        for reftests that fail: a picture with the test on the left, its reference on the right
Root: $WPT, or refs/wpt in this folder or a parent (scripts/fetch-refs.sh wpt).";

const TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Default)]
struct Options {
    root: PathBuf,
    verbose: bool,
    jobs: usize,
    save: Option<PathBuf>,
    diff: Option<PathBuf>,
    png: Option<PathBuf>,
    filters: Vec<String>,
}

fn parse_args() -> Result<Options, String> {
    let mut o = Options { jobs: std::thread::available_parallelism().map_or(4, |n| n.get()), ..Options::default() };
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut value = || args.next().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "-v" | "--verbose" => o.verbose = true,
            "-j" | "--jobs" => o.jobs = value()?.parse().map_err(|_| "bad number")?,
            "--save" => o.save = Some(value()?.into()),
            "--diff" => o.diff = Some(value()?.into()),
            "--png" => o.png = Some(value()?.into()),
            _ if a.starts_with('-') => return Err(USAGE.into()),
            _ => o.filters.push(a),
        }
    }
    let here = std::env::current_dir().map_err(|e| e.to_string())?;
    let found = || here.ancestors().map(|d| d.join("refs/wpt")).find(|d| d.join("resources/testharness.js").exists());
    o.root = std::env::var_os("WPT").map(PathBuf::from).or_else(found).ok_or("refs/wpt not found; run scripts/fetch-refs.sh wpt")?;
    Ok(o)
}

/// What is run without filters. Tests of the DOM get a server, see `worker.rs`.
const FOLDERS: &[&str] = &[
    "FileAPI", "IndexedDB", "css", "custom-elements", "dom", "domparsing", "encoding", "fetch", "html", "pointerevents", "selection", "shadow-dom", "uievents", "url", "web-animations",
    "webstorage", "xhr",
];

/// Paths of possible tests below `dir`, relative to the root.
fn find(root: &Path, dir: &Path, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let (path, name) = (e.path(), e.file_name().to_string_lossy().into_owned());
        if path.is_dir() {
            if !matches!(name.as_str(), "support" | "reference" | "references" | "resources" | ".git") {
                find(root, &path, out);
            }
        } else if [".html", ".any.js", ".window.js"].iter().any(|e| name.ends_with(e)) && !["-ref.", ".sub.", ".tentative.", "-manual.", ".https.", ".h2."].iter().any(|p| name.contains(p)) {
            out.extend(path.strip_prefix(root).ok().map(|p| p.to_string_lossy().into_owned()));
        }
    }
}

/// What came out of a test file.
#[derive(Debug, Default)]
struct Outcome {
    passed: u32,
    failed: u32,
    /// Why, one line per failure
    message: String,
}
impl Outcome {
    fn broken(message: &str) -> Outcome {
        Outcome { failed: 1, message: message.into(), ..Outcome::default() }
    }
}

struct Worker {
    child: Child,
    input: ChildStdin,
    output: Receiver<String>,
}
impl Worker {
    fn start(o: &Options) -> std::io::Result<Worker> {
        let mut c = Command::new(std::env::current_exe()?);
        c.arg("--worker").arg(&o.root).args(&o.png).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        let mut child = c.spawn()?;
        let (Some(input), Some(out)) = (child.stdin.take(), child.stdout.take()) else { return Err(std::io::ErrorKind::BrokenPipe.into()) };
        let (tx, output) = channel();
        std::thread::spawn(move || BufReader::new(out).lines().map_while(Result::ok).try_for_each(|l| tx.send(l)));
        Ok(Worker { child, input, output })
    }
    /// None if this is no test. An error is why the worker is of no more use.
    fn run(&mut self, test: &str) -> Result<Option<Outcome>, &'static str> {
        writeln!(self.input, "{test}").map_err(|_| "crashed")?;
        let line = self.output.recv_timeout(TIMEOUT).map_err(|e| match e {
            std::sync::mpsc::RecvTimeoutError::Timeout => "timeout",
            std::sync::mpsc::RecvTimeoutError::Disconnected => "crashed",
        })?;
        let mut parts = line.splitn(3, '\t');
        let mut number = || parts.next().and_then(|n| n.parse().ok()).unwrap_or(0);
        let (passed, failed) = (number(), number());
        let message = parts.next().unwrap_or("").replace('\u{1}', "\n");
        Ok((passed + failed > 0).then_some(Outcome { passed, failed, message }))
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        // It may be gone already.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn run_all(o: &Options, tests: &[String]) -> std::io::Result<BTreeMap<String, Outcome>> {
    let (todo, done) = (Mutex::new(tests.iter()), Mutex::new(BTreeMap::new()));
    let lock = std::sync::PoisonError::into_inner;
    std::thread::scope(|s| {
        let work = || -> std::io::Result<()> {
            let mut worker = Worker::start(o)?;
            loop {
                let Some(test) = todo.lock().unwrap_or_else(lock).next() else { return Ok(()) };
                let outcome = match worker.run(test) {
                    Ok(r) => r,
                    Err(why) => {
                        worker = Worker::start(o)?;
                        Some(Outcome::broken(why))
                    }
                };
                if let Some(r) = outcome {
                    done.lock().unwrap_or_else(|e| e.into_inner()).insert(test.clone(), r);
                }
            }
        };
        let threads: Vec<_> = (0..o.jobs.clamp(1, tests.len().max(1))).map(|_| s.spawn(work)).collect();
        threads.into_iter().try_for_each(|t| t.join().unwrap_or_else(|_| Err(std::io::ErrorKind::Other.into())))
    })?;
    Ok(done.into_inner().unwrap_or_else(|e| e.into_inner()))
}

fn report(o: &Options, results: &BTreeMap<String, Outcome>) -> std::io::Result<()> {
    let failures = || results.iter().filter(|r| r.1.failed > 0);
    if o.verbose {
        for (test, r) in failures() {
            println!("{test}: {} of {} failed\n    {}", r.failed, r.failed + r.passed, r.message.replace('\n', "\n    "));
        }
    }
    let mut folders: BTreeMap<String, [u32; 4]> = BTreeMap::new();
    for (test, r) in results {
        let folder = Path::new(test).parent().map(|p| p.iter().take(2).collect::<PathBuf>().to_string_lossy().into_owned()).unwrap_or_default();
        for name in [folder, "total".into()] {
            let f = folders.entry(name).or_default();
            *f = [f[0] + u32::from(r.failed == 0), f[1] + 1, f[2] + r.passed, f[3] + r.passed + r.failed];
        }
    }
    println!("{:<24} {:>14} {:>7} {:>16} {:>7}", "folder", "files", "", "checks", "");
    let share = |a: u32, b: u32| format!("{:.1}%", f64::from(a) * 100.0 / f64::from(b.max(1)));
    for (name, [a, b, c, d]) in folders {
        println!("{name:<24} {:>14} {:>7} {:>16} {:>7}", format!("{a}/{b}"), share(a, b), format!("{c}/{d}"), share(c, d));
    }
    if let Some(file) = &o.diff {
        let old = std::fs::read_to_string(file)?;
        let old: HashMap<&str, u32> = old.lines().filter_map(|l| l.split_once('\t')).map(|(t, n)| (t, n.parse().unwrap_or(1))).collect();
        for (test, r) in results {
            let before = old.get(test.as_str()).copied().unwrap_or(0);
            if before != r.failed {
                println!("{} {test}: {before} -> {} failed", if r.failed > before { "WORSE " } else { "better" }, r.failed);
            }
        }
    }
    if let Some(file) = &o.save {
        std::fs::write(file, failures().map(|(t, r)| format!("{t}\t{}\n", r.failed)).collect::<String>())?;
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    if args.first().is_some_and(|a| a.as_os_str() == "--worker") {
        worker::run(&args[1], args.get(2).map(PathBuf::as_path));
        return ExitCode::SUCCESS;
    }
    let run = || -> Result<(), String> {
        let o = parse_args()?;
        let mut tests = Vec::new();
        FOLDERS.iter().for_each(|f| find(&o.root, &o.root.join(f), &mut tests));
        tests.retain(|t| o.filters.is_empty() || o.filters.iter().any(|f| t.contains(f.as_str())));
        tests.sort();
        let start = Instant::now();
        let mut results = run_all(&o, &tests).map_err(|e| e.to_string())?;
        // The computer may just have been busy.
        let late: Vec<String> = results.iter().filter(|r| r.1.message == "timeout").map(|r| r.0.clone()).collect();
        results.extend(run_all(&o, &late).map_err(|e| e.to_string())?);
        report(&o, &results).map_err(|e| e.to_string())?;
        println!("{} files in {:.1} s", results.len(), start.elapsed().as_secs_f64());
        Ok(())
    };
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
