//! Runs `tests/js/*.js` in headless pages, each with the libraries it asks for in a first line
//! like `// uses vendor/preact.js`.

use nw_js::{Context, Object, Value};
use nw_web::{ConsoleLevel, Event, Key, Modifiers, MouseButton, MouseKind, Options, Page, Shell};
use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

type Command = (Vec<Value>, Object);
#[derive(Default)]
struct Driver {
    commands: RefCell<Vec<Command>>,
    done: RefCell<Option<Vec<String>>>,
}

#[derive(Default)]
struct TestShell(RefCell<String>);
impl Shell for TestShell {
    fn confirm(&self, text: &str) -> bool {
        text == "yes?"
    }
    fn prompt(&self, _: &str, default: &str) -> Option<String> {
        Some(format!("{default}!"))
    }
    fn clipboard_read(&self) -> String {
        self.0.borrow().clone()
    }
    fn clipboard_write(&self, text: &str) {
        *self.0.borrow_mut() = text.to_owned();
    }
}

fn install(ctx: &mut Context, driver: &Rc<Driver>) {
    let g = ctx.global();
    let d = driver.clone();
    let f = ctx.new_closure("__input", 0, move |ctx, _, args| {
        let p = ctx.new_promise();
        d.commands.borrow_mut().push((args.to_vec(), p.clone()));
        Ok(p.into())
    });
    ctx.def(&g, "__input", f, nw_js::HIDDEN);
    let d = driver.clone();
    let f = ctx.new_closure("__done", 1, move |ctx, _, args| {
        let mut out = Vec::new();
        for v in ctx.iterate_to_vec(&args[0])? {
            out.push(ctx.to_string(&v)?.to_string());
        }
        *d.done.borrow_mut() = Some(out);
        Ok(Value::Undefined)
    });
    ctx.def(&g, "__done", f, nw_js::HIDDEN);
}

fn parse_key(text: &str) -> Key {
    let mut m = Modifiers::default();
    let mut rest = text;
    while let Some((name, r)) = rest.split_once('+').filter(|(a, b)| !a.is_empty() && !b.is_empty()) {
        match name {
            "Shift" => m.shift = true,
            "Control" => m.ctrl = true,
            "Alt" => m.alt = true,
            "Meta" => m.meta = true,
            _ => break,
        }
        rest = r;
    }
    let mut chars = rest.chars();
    let code = match (chars.next(), chars.next()) {
        (Some(' '), None) => "Space".to_owned(),
        (Some(c), None) if c.is_ascii_alphabetic() => format!("Key{}", c.to_ascii_uppercase()),
        (Some(c), None) if c.is_ascii_digit() => format!("Digit{c}"),
        (Some(_), None) => String::new(),
        _ => rest.to_owned(),
    };
    Key { key: rest.to_owned(), code, modifiers: m, repeat: false }
}

fn perform(page: &mut Page, args: &[Value]) {
    let kind = args[0].as_str().unwrap().to_string();
    let number = |i: usize| args.get(i).and_then(|v| v.as_f64()).unwrap_or(0.0);
    let text = |i: usize| args[i].as_str().map(|s| s.to_string()).unwrap_or_default();
    match kind.as_str() {
        "key" => {
            let k = parse_key(&text(1));
            page.key(&k, true);
            page.key(&k, false);
        }
        "edit" => drop(page.edit(&text(1))),
        "resize" => page.resize(number(1) as f32, number(2) as f32, 1.0),
        _ => {
            let target = page.node(&args[1]).expect("a node");
            let mut mouse = |kind| page.mouse_at(target, kind, MouseButton::Left, Modifiers::default());
            match kind.as_str() {
                "move" => mouse(MouseKind::Move),
                "down" => mouse(MouseKind::Down),
                "up" => mouse(MouseKind::Up),
                _ => {
                    mouse(MouseKind::Move);
                    for _ in 0..number(2) as u32 {
                        mouse(MouseKind::Down);
                        mouse(MouseKind::Up);
                    }
                }
            }
        }
    }
}

/// Runs a page until its tests are done. Returns failures and unexpected console errors.
fn run(page: &mut Page, driver: &Driver) -> Vec<String> {
    let start = Instant::now();
    let mut problems = Vec::new();
    loop {
        let next = page.turn();
        if page.wants_frame() {
            page.run_frame();
        }
        let commands = driver.commands.take();
        let idle = commands.is_empty();
        for (args, promise) in commands {
            perform(page, &args);
            page.enter(|ctx| {
                ctx.resolve_promise(&promise, Value::Undefined);
                Ok(())
            });
        }
        for e in page.take_events() {
            if let Event::Console(level, text) = e {
                println!("{text}");
                if level == ConsoleLevel::Error {
                    problems.push(text);
                }
            }
        }
        if let Some(failures) = driver.done.take() {
            problems.extend(failures);
            return problems;
        }
        if start.elapsed() > Duration::from_secs(10) {
            problems.push("timed out".into());
            return problems;
        }
        if idle && !page.wants_frame() {
            let wait = next.map_or(Duration::from_millis(1), |n| n.saturating_duration_since(Instant::now()));
            std::thread::sleep(wait.min(Duration::from_millis(2)));
        }
    }
}

fn run_file(file: &Path) -> Vec<String> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let read = |p: &Path| std::fs::read_to_string(p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    let code = read(file);
    let mut html = String::from("<!DOCTYPE html><html><head><title>Test</title>");
    let mut script = |path: &str| html.push_str(&format!("<script src=\"{path}\"></script>"));
    if let Some(list) = code.lines().next().and_then(|l| l.strip_prefix("// uses ")) {
        list.split_whitespace().for_each(&mut script);
    }
    script("js/harness.js");
    html.push_str("</head><body></body></html>");
    let driver = Rc::new(Driver::default());
    let d = driver.clone();
    let options = Options {
        shell: Rc::new(TestShell::default()),
        preload: Some(Rc::new(move |ctx: &mut Context| install(ctx, &d))),
        ..Default::default()
    };
    let mut page = Page::new(options);
    let base = nw_node::url::path_to_file_url(dir.join("page.html").to_str().unwrap());
    page.load_html(&html, &base);
    let name = file.file_name().unwrap().to_string_lossy();
    if let Err(e) = page.eval_file(&format!("{code}\n;runTests();"), &name) {
        return vec![page.context().describe_error(&e)];
    }
    run(&mut page, &driver)
}

/// Only files whose name contains `NW_TEST`, if that is set.
#[test]
fn js_files() {
    let filter = std::env::var("NW_TEST").unwrap_or_default();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/js");
    let mut files: Vec<_> = std::fs::read_dir(dir).unwrap().map(|f| f.unwrap().path()).collect();
    files.retain(|f| f.extension().is_some_and(|e| e == "js") && !f.ends_with("harness.js") && f.to_string_lossy().contains(&filter));
    files.sort();
    // The JS heap belongs to a thread, so each file gets its own.
    let runs: Vec<_> = files
        .into_iter()
        .map(|f| {
            let name = f.file_name().unwrap().to_string_lossy().into_owned();
            let run = move || run_file(&f);
            (name, std::thread::Builder::new().stack_size(16 << 20).spawn(run).unwrap())
        })
        .collect();
    let mut failed = false;
    for (name, t) in runs {
        let problems = t.join().unwrap_or_else(|_| vec!["panicked".into()]);
        for p in &problems {
            eprintln!("FAIL {name}: {p}");
        }
        failed |= !problems.is_empty();
    }
    assert!(!failed);
}
