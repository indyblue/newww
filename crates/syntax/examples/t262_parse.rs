//! Checks that test262 files parse, or fail to, as their front matter says.
//!
//!     cargo run --release -p nw-syntax --example t262_parse -- [-v] [folder or file]...
//!
//! Paths are relative to `refs/test262/test`; the default is everything. `--time FILE`
//! instead times parsing one file.

use std::panic::catch_unwind;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use nw_syntax::ast::ProgramKind;
use nw_syntax::{ParseOptions, line_col, parse_program};

/// Proposals and features this parser leaves out.
const SKIP_FEATURES: &[&str] = &[
    "decorators",
    "source-phase-imports",
    "source-phase-imports-module-source",
    "import-defer",
    "export-defer",
    "explicit-resource-management",
];

fn accept_regex(_: &[u16], _: &str) -> Result<(), String> {
    Ok(())
}

fn collect(path: &Path, out: &mut Vec<PathBuf>) {
    if path.is_dir() {
        let Ok(entries) = std::fs::read_dir(path) else {
            return;
        };
        for e in entries.flatten() {
            collect(&e.path(), out);
        }
    } else if path.extension().is_some_and(|e| e == "js")
        && !path.to_string_lossy().contains("_FIXTURE")
    {
        out.push(path.to_path_buf());
    }
}

/// Items of a front matter list, written `key: [a, b]` or as `- a` lines.
fn list<'a>(meta: &'a str, key: &str) -> Vec<&'a str> {
    let mut lines = meta.lines();
    let Some(first) = lines.find_map(|l| l.strip_prefix(key)) else {
        return Vec::new();
    };
    let inline = first.trim();
    if !inline.is_empty() {
        let items = inline.trim_matches(['[', ']']).split(',');
        return items.map(str::trim).collect();
    }
    lines
        .map_while(|l| l.trim().strip_prefix("- "))
        .map(str::trim)
        .collect()
}

enum Outcome {
    Pass,
    Skip,
    Fail(String),
}

fn check(path: &Path) -> Outcome {
    let Ok(src) = std::fs::read(path) else {
        return Outcome::Skip;
    };
    let text = String::from_utf8_lossy(&src);
    let meta = text
        .split_once("/*---")
        .and_then(|(_, rest)| rest.split_once("---*/"))
        .map_or("", |(meta, _)| meta)
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let flags = list(&meta, "flags:");
    if list(&meta, "features:")
        .iter()
        .any(|f| SKIP_FEATURES.contains(f))
    {
        return Outcome::Skip;
    }
    let negative = meta.contains("\nnegative:") && meta.contains("phase: parse");
    // Regex literal contents are checked by the callback, which is a stub here.
    let regex_test = ["literals/regexp", "built-ins/RegExp"];
    if negative
        && regex_test
            .iter()
            .any(|d| path.to_string_lossy().contains(d))
    {
        return Outcome::Skip;
    }
    let has = |flag: &str| flags.contains(&flag);
    let kind = if has("module") {
        ProgramKind::Module
    } else {
        ProgramKind::Script
    };
    let modes: &[bool] = if has("onlyStrict") {
        &[true]
    } else if has("noStrict") || has("raw") || has("module") {
        &[false]
    } else {
        &[false, true]
    };
    for &strict in modes {
        let result = match catch_unwind(|| {
            let mut opts = ParseOptions::new(kind, &accept_regex);
            opts.strict = strict;
            parse_program(&src, &opts).map(|_| ())
        }) {
            Ok(r) => r,
            Err(_) => return Outcome::Fail("panicked".into()),
        };
        match result {
            Err(e) if !negative => {
                let (line, col) = line_col(&src, e.pos);
                return Outcome::Fail(format!("{line}:{col}: {} (strict: {strict})", e.message));
            }
            Ok(()) if negative => {
                return Outcome::Fail(format!("should not parse (strict: {strict})"));
            }
            _ => {}
        }
    }
    Outcome::Pass
}

fn time(path: &str) {
    let src = std::fs::read(path).expect("readable file");
    let opts = ParseOptions::new(ProgramKind::Script, &accept_regex);
    for _ in 0..5 {
        let start = std::time::Instant::now();
        let result = parse_program(&src, &opts);
        let parsed = start.elapsed();
        let error = result
            .as_ref()
            .err()
            .map(|e| (line_col(&src, e.pos), e.message.clone()));
        drop(result);
        println!(
            "{} bytes: parse {parsed:?}, with drop {:?} {error:?}",
            src.len(),
            start.elapsed()
        );
    }
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "--time") {
        args.iter().skip(1).for_each(|f| time(f));
        return;
    }
    let verbose = args.iter().any(|a| a == "-v");
    args.retain(|a| a != "-v");
    if args.is_empty() {
        args.push(String::new());
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../refs/test262/test");
    let mut files = Vec::new();
    for a in &args {
        collect(&root.join(a), &mut files);
    }
    files.sort();
    let next = AtomicUsize::new(0);
    let skipped = AtomicUsize::new(0);
    let failures = Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..std::thread::available_parallelism().map_or(4, |n| n.get()) {
            let work = || {
                while let Some(path) = files.get(next.fetch_add(1, Ordering::Relaxed)) {
                    match check(path) {
                        Outcome::Pass => {}
                        Outcome::Skip => {
                            skipped.fetch_add(1, Ordering::Relaxed);
                        }
                        Outcome::Fail(why) => {
                            let name = path.strip_prefix(&root).unwrap_or(path);
                            let line = format!("{}: {why}", name.display());
                            if let Ok(mut f) = failures.lock() {
                                f.push(line);
                            }
                        }
                    }
                }
            };
            let spawned = std::thread::Builder::new()
                .stack_size(8 << 20)
                .spawn_scoped(s, work);
            spawned.expect("thread starts");
        }
    });
    let mut failures = failures.into_inner().unwrap_or_default();
    failures.sort();
    let shown = if verbose { failures.len() } else { 40 };
    for f in failures.iter().take(shown) {
        println!("{f}");
    }
    let skipped = skipped.into_inner();
    let ran = files.len() - skipped;
    let passed = ran - failures.len();
    println!(
        "{passed}/{ran} passed ({:.2}%), {} failed, {skipped} skipped",
        passed as f64 * 100.0 / ran.max(1) as f64,
        failures.len()
    );
    if !failures.is_empty() {
        std::process::exit(1);
    }
}
