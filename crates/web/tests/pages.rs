//! Runs `tests/js/*.js` in headless pages, each with the libraries it asks for in a first line
//! like `// uses vendor/preact.js name=commonjs-module.js`.

use nw_js::{Context, Object, Value};
use nw_web::{Composition, ConsoleLevel, DragKind, Event, FileRequest, Key, Modifiers, MouseButton, MouseKind, Notification, Options, Page, Shell};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

type Command = (Vec<Value>, Object);
#[derive(Default)]
struct Driver {
    commands: RefCell<Vec<Command>>,
    done: RefCell<Option<Vec<String>>>,
}

#[derive(Default)]
struct TestShell(RefCell<Vec<(String, Vec<u8>)>>);
impl Shell for TestShell {
    fn confirm(&self, text: &str) -> bool {
        text == "yes?"
    }
    fn prompt(&self, _: &str, default: &str) -> Option<String> {
        Some(format!("{default}!"))
    }
    fn clipboard_formats(&self) -> Vec<String> {
        self.0.borrow().iter().map(|c| c.0.clone()).collect()
    }
    fn clipboard_get(&self, mime: &str) -> Option<Vec<u8>> {
        self.0.borrow().iter().find(|c| c.0 == mime).map(|c| c.1.clone())
    }
    fn clipboard_set(&self, contents: Vec<(String, Vec<u8>)>) {
        *self.0.borrow_mut() = contents;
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
    Key { key: rest.to_owned(), code, modifiers: m, ..Default::default() }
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
        "compose" => {
            page.composition(Composition::Start, "");
            page.composition(Composition::Update, &text(1));
            page.composition(Composition::End, &text(2));
        }
        "resize" => page.resize(number(1) as f32, number(2) as f32, 1.0),
        "mouse" => {
            let kind = match &*text(1) {
                "down" => MouseKind::Down,
                "up" => MouseKind::Up,
                _ => MouseKind::Move,
            };
            page.mouse(kind, number(2), number(3), MouseButton::Left, Modifiers::default());
        }
        "wheel" => page.wheel(number(1), number(2), number(3), number(4), Modifiers::default()),
        _ => {
            let target = page.node(&args[1]).unwrap_or_else(|| panic!("{kind}: not a node: {:?}", args[1]));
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
                if level == ConsoleLevel::Error && !text.starts_with("Failed to load data:") {
                    problems.push(text);
                }
            }
        }
        if let Some(failures) = driver.done.take() {
            problems.extend(failures);
            return problems;
        }
        if start.elapsed() > Duration::from_secs(15) {
            problems.push(format!("timed out in {}", string(page, "currentTest")));
            return problems;
        }
        if idle && !page.wants_frame() {
            let wait = next.map_or(Duration::from_millis(1), |n| n.saturating_duration_since(Instant::now()));
            std::thread::sleep(wait.min(Duration::from_millis(2)));
        }
    }
}

/// Slow files are split: they see `PART` and `PARTS`.
fn run_file(file: &Path, part: usize, parts: usize) -> Vec<String> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let read = |p: &Path| std::fs::read_to_string(p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    let code = read(file);
    let mut html = String::from("<!DOCTYPE html><html><head><title>Test</title>");
    let mut harness = false;
    if let Some(list) = code.lines().next().and_then(|l| l.strip_prefix("// uses ")) {
        html.push_str("<script>const modules = {}; const require = n => { const m = modules[n]; if (m.f) { const f = m.f; m.f = null; f(require, m, m.exports) } return m.exports };</script>");
        for path in list.split_whitespace() {
            harness |= path == "js/harness.js";
            match path.split_once('=') {
                // A CommonJS module.
                Some((name, path)) => {
                    let code = read(&dir.join(path));
                    html.push_str(&format!("<script>modules['{name}'] = {{ exports: {{}}, f(require, module, exports) {{{code}\n}} }};</script>"));
                }
                None => html.push_str(&format!("<script src=\"{path}\"></script>")),
            }
        }
    }
    if !harness {
        html.push_str("<script src=\"js/harness.js\"></script>");
    }
    html.push_str("</head><body></body></html>");
    let driver = Rc::new(Driver::default());
    let d = driver.clone();
    let options = Options {
        shell: Rc::new(TestShell::default()),
        headless: !["layout.js", "images.js", "scroll.js", "drag.js", "frame.js", "media.js", "audio.js"].iter().any(|f| file.ends_with(f)),
        preload: Some(Rc::new(move |ctx: &mut Context| install(ctx, &d))),
        ..Default::default()
    };
    let mut page = Page::new(options);
    let base = nw_node::url::path_to_file_url(dir.join("page.html").to_str().unwrap());
    page.load_html(&html, &base);
    let name = file.file_name().unwrap().to_string_lossy();
    if let Err(e) = page.eval_file(&format!("{code}\n;runTests();").replacen("PARTS", &parts.to_string(), 1).replacen("PART", &part.to_string(), 1), &name) {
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
    files.retain(|f| cfg!(feature = "audio") || !f.ends_with("audio.js"));
    files.retain(|f| f.extension().is_some_and(|e| e == "js") && !f.ends_with("harness.js") && f.to_string_lossy().contains(&filter));
    files.sort();
    // The JS heap belongs to a thread, so each file gets its own.
    let runs: Vec<_> = files
        .into_iter()
        .flat_map(|f| {
            let parts = if f.ends_with("hostile.js") { 8 } else { 1 };
            (0..parts).map(move |part| (f.clone(), part, parts))
        })
        .map(|(f, part, parts)| {
            let name = f.file_name().unwrap().to_string_lossy().into_owned();
            let run = move || run_file(&f, part, parts);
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

const SAMPLE: &str = r#"<!DOCTYPE html><title>Sample</title>
<style>
body { font: 16px sans-serif; margin: 20px; background: #f4f6fb }
button { background: #36c; color: white; border: 0; border-radius: 6px; padding: 8px 16px }
button:hover { background: #248 }
#box { width: 100px; height: 40px; background: red; transition: width 60ms linear }
#box.wide { width: 200px }
input { display: block; margin: 10px 0; width: 200px }
</style>
<button id=b>Count: <span>0</span></button><input id=i value="hello world"><div id=box></div>
<select id=s><option>One<option selected>Two<option disabled>Three</select>
<div id=scroll style="height:60px;overflow:auto"><div style="height:500px">tall</div></div>
<script>
const span = document.querySelector('span');
b.onclick = () => { span.textContent = +span.textContent + 1; box.classList.add('wide') };
box.ontransitionend = e => { document.title = 'done ' + e.propertyName + ' ' + box.offsetWidth };
</script>"#;

/// Layout, hit testing, painting and frames together.
#[test]
fn paints_and_reacts() {
    let mut page = Page::new(Options { media: nw_dom::MediaContext { width: 400.0, height: 400.0, ..Default::default() }, ..Default::default() });
    page.load_html(&SAMPLE.replace("<script>", "<script>for (const id of ['b','i','box','s','scroll']) window[id] = document.getElementById(id);"), "file:///sample.html");
    let mut canvas = nw_gfx::Canvas::new(400, 400);
    let settle = |page: &mut Page, canvas: &mut nw_gfx::Canvas| {
        let start = Instant::now();
        let mut damage = 0;
        while start.elapsed() < Duration::from_millis(1500) {
            page.turn();
            if !page.wants_frame() {
                break;
            }
            damage += page.frame(canvas, false).len();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!page.wants_frame(), "frames never stop");
        damage
    };
    assert_eq!(page.frame(&mut canvas, true).len(), 1);
    settle(&mut page, &mut canvas);
    let center = |page: &mut Page, id: &str| {
        let v = page.eval(&format!("(r => [r.x + r.width / 2, r.y + r.height / 2])({id}.getBoundingClientRect())")).ok().unwrap();
        let v = page.context().iterate_to_vec(&v).ok().unwrap();
        (v[0].as_f64().unwrap(), v[1].as_f64().unwrap())
    };
    let text = |page: &mut Page, code: &str| match page.eval(code) {
        Ok(v) => page.context().to_string(&v).ok().unwrap().to_string(),
        Err(e) => page.context().describe_error(&e),
    };
    let (x, y) = center(&mut page, "b");
    let none = Modifiers::default();
    for kind in [MouseKind::Move, MouseKind::Down, MouseKind::Up] {
        page.mouse(kind, x, y, MouseButton::Left, none);
    }
    assert_eq!(text(&mut page, "span.textContent"), "1");
    assert!(settle(&mut page, &mut canvas) > 0);
    assert_eq!(page.title(), "done width 200");
    if let Ok(path) = std::env::var("NW_PNG") {
        std::fs::write(path, canvas.to_png()).unwrap();
    }
    assert_eq!(page.frame(&mut canvas, false), vec![]);

    let (x, y) = center(&mut page, "i");
    page.mouse(MouseKind::Down, x - 99.0, y, MouseButton::Left, none);
    page.mouse(MouseKind::Up, x - 99.0, y, MouseButton::Left, none);
    page.key(&parse_key("X"), true);
    assert_eq!(text(&mut page, "i.value + i.selectionStart"), "Xhello world1");
    let (x, y) = center(&mut page, "s");
    page.take_events();
    page.mouse(MouseKind::Down, x, y, MouseButton::Left, none);
    let events = page.take_events();
    let select = events.iter().find_map(|e| match e {
        Event::Select { select, options, selected, .. } => Some((*select, options.len(), *selected)),
        _ => None,
    });
    let (id, n, selected) = select.expect("a drop-down");
    assert_eq!((n, selected), (3, Some(1)));
    page.select(id, Some(0));
    assert_eq!(text(&mut page, "s.value"), "One");
    let menu = |page: &mut Page, id: &str| {
        let (x, y) = center(page, id);
        page.take_events();
        page.mouse(MouseKind::Down, x, y, MouseButton::Right, none);
        page.mouse(MouseKind::Up, x, y, MouseButton::Right, none);
        page.take_events().into_iter().find_map(|e| if let Event::EditMenu { target, .. } = e { Some(*target) } else { None })
    };
    text(&mut page, "scroll.insertAdjacentHTML('beforebegin', '<p><a href=\"https://a.test/x y\">a <b id=lk>link</b></a></p><p id=no oncontextmenu=\"return false\">no</p>')");
    let m = menu(&mut page, "lk").unwrap();
    assert_eq!((&*m.link_url, &*m.link_text, m.media_type, m.is_editable), ("https://a.test/x%20y", "a link", "none", false));
    assert_eq!(menu(&mut page, "no"), None);
    text(&mut page, "i.focus(), i.select()");
    let m = menu(&mut page, "i").unwrap();
    assert_eq!(&*m.selection_text, "Xhello world");
    assert!(m.is_editable && m.can_undo && !m.can_redo && m.can_cut && m.can_paste);
    let (x, y) = center(&mut page, "scroll");
    page.wheel(x, y, 0.0, 50.0, none);
    assert_eq!(text(&mut page, "scroll.scrollTop"), "50");
    settle(&mut page, &mut canvas);
}

fn string(page: &mut Page, code: &str) -> String {
    match page.eval(code) {
        Ok(v) => page.context().to_string(&v).ok().unwrap().to_string(),
        Err(e) => page.context().describe_error(&e),
    }
}

/// Runs until the page has loaded, no frame is wanted and no timer is close.
fn settle(page: &mut Page) -> Vec<Event> {
    let start = Instant::now();
    let mut events = Vec::new();
    loop {
        let next = page.turn();
        if page.wants_frame() {
            page.run_frame();
        }
        events.extend(page.take_events());
        let busy = page.eval("document.readyState !== 'complete'").is_ok_and(|v| v.truthy());
        let soon = next.is_some_and(|n| n < Instant::now() + Duration::from_millis(120));
        if !page.wants_frame() && !busy && !soon && start.elapsed() > Duration::from_millis(20) {
            return events;
        }
        assert!(start.elapsed() < Duration::from_secs(5), "never settles");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[derive(Default)]
struct Desktop {
    shown: RefCell<Vec<Notification>>,
    closed: RefCell<Vec<u32>>,
    files: RefCell<Option<Vec<PathBuf>>>,
}
impl Shell for Desktop {
    fn notify(&self, n: &Notification) {
        self.shown.borrow_mut().push(n.clone());
    }
    fn close_notification(&self, id: u32) {
        self.closed.borrow_mut().push(id);
    }
    fn choose_files(&self, request: &FileRequest) -> Option<Vec<PathBuf>> {
        assert_eq!(*request, FileRequest { accept: vec![".txt".into(), "image/*".into()], multiple: true, directory: false, save: None });
        self.files.take()
    }
}

/// Notifications, dropped files and file inputs.
#[test]
fn desktop() {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join("note.txt");
    std::fs::write(&path, "hello").unwrap();
    let shell = Rc::new(Desktop::default());
    let mut page = Page::new(Options { shell: shell.clone(), ..Default::default() });
    page.load_html(
        r#"<body style='margin:0'><div id=a style='height:50px'></div><div id=b style='height:50px'>b</div><input id=f type=file accept='.txt, image/*' multiple>
<script>const log = []; for (const t of ['dragenter', 'dragover', 'dragleave', 'drop']) document.addEventListener(t, e => log.push(t + ' ' + e.target.id));
b.ondragover = e => e.preventDefault();
b.ondrop = async e => { const [x] = e.dataTransfer.files; log.push(e.dataTransfer.types + x.name + x.type + x.size + (x.path.length > 9), await x.text()) };
f.onchange = () => log.push('change ' + f.files.length + f.files[0].name); f.oncancel = () => log.push('cancel');
const n = new Notification('Hi', { body: 'there', tag: 't', data: 5 }); for (const t of ['show', 'click', 'close']) n['on' + t] = e => log.push(t + n.data);</script>"#,
        "file:///",
    );
    settle(&mut page);
    let log = |page: &mut Page| string(page, "log.splice(0).join()");
    let files = std::slice::from_ref(&path);
    let n = shell.shown.borrow()[0].clone();
    assert_eq!((n.title.as_str(), n.body.as_str(), n.tag.as_str()), ("Hi", "there", "t"));
    page.notification(n.id, true);
    page.eval("n.close()").ok().unwrap();
    settle(&mut page);
    assert_eq!(*shell.closed.borrow(), [n.id]);
    assert_eq!(log(&mut page), "show5,click5,close5");

    assert!(!page.drag_files(DragKind::Over, 10.0, 10.0, files));
    assert!(page.drag_files(DragKind::Over, 10.0, 60.0, files));
    assert_eq!(log(&mut page), "dragenter a,dragover a,dragenter b,dragleave a,dragover b");
    assert!(page.drag_files(DragKind::Drop, 10.0, 60.0, files));
    settle(&mut page);
    assert_eq!(log(&mut page), "Filesnote.txttext/plain5true,hello,drop b");
    assert!(!page.drag_files(DragKind::Drop, 10.0, 10.0, files));
    assert_eq!(log(&mut page), "dragenter a,dragover a,dragleave a");

    page.eval("f.click()").ok().unwrap();
    *shell.files.borrow_mut() = Some(vec![path]);
    page.eval("f.click()").ok().unwrap();
    assert_eq!(log(&mut page), "cancel,change 1note.txt");
    let form = "const o = document.createElement('form'); f.name = 'up'; f.before(o); o.append(f); new FormData(o).get('up').name";
    assert_eq!(string(&mut page, form), "note.txt");
    page.eval("f.value = ''").ok().unwrap();
    assert_eq!(string(&mut page, "f.files.length"), "0");
}

/// Files, events for the shell, navigation, storage and input methods.
/// Serves files over HTTP on this machine, each a little late.
/// A font whose only character, `a`, is as wide as two of its size.
fn tiny_font() -> Vec<u8> {
    let be = |v: &[i32]| v.iter().flat_map(|v| (*v as i16).to_be_bytes()).collect::<Vec<u8>>();
    let tables: [(&[u8; 4], Vec<u8>); 7] = [
        (b"cmap", be(&[0, 1, 3, 1, 0, 12, 4, 32, 0, 4, 4, 1, 0, 97, -1, 0, 97, -1, -96, 1, 0, 0])),
        (b"glyf", be(&[1, 0, 0, 1000, 1000, 2, 0, 0x0101, 0x0100, 0, 1000, 0, 0, 0, 1000])),
        (b"head", be(&[1, 0, 1, 0, 0, 0, 0x5F0F, 0x3CF5, 0, 1000, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1000, 1000, 0, 8, 2, 0, 0])),
        (b"hhea", be(&[1, 0, 800, -200, 0, 2000, 0, 0, 1000, 1, 0, 0, 0, 0, 0, 0, 0, 2])),
        (b"hmtx", be(&[500, 0, 2000, 0])),
        (b"loca", be(&[0, 0, 15])),
        (b"maxp", be(&[1, 0, 2, 3, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0])),
    ];
    let mut head = be(&[1, 0, tables.len() as i32, 64, 2, 48]);
    let mut body = Vec::new();
    for (tag, t) in &tables {
        head.extend_from_slice(*tag);
        for v in [0, 12 + 16 * tables.len() + body.len(), t.len()] {
            head.extend((v as u32).to_be_bytes());
        }
        body.extend(t);
        body.resize(body.len().next_multiple_of(4), 0);
    }
    head.extend(body);
    head
}

fn serve(files: &'static [(&'static str, &'static str)]) -> String {
    use std::io::{BufRead, BufReader, Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            std::thread::spawn(move || {
                let mut r = BufReader::new(stream);
                loop {
                    let mut lines = Vec::new();
                    loop {
                        let mut line = String::new();
                        if r.read_line(&mut line).unwrap_or(0) == 0 {
                            return;
                        }
                        if line.trim().is_empty() {
                            break;
                        }
                        lines.push(line.trim().to_owned());
                    }
                    let length = lines.iter().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:")?.trim().parse().ok());
                    let mut body = vec![0; length.unwrap_or(0)];
                    r.read_exact(&mut body).unwrap();
                    std::thread::sleep(Duration::from_millis(if lines[0].contains(".svg") { 1200 } else { 30 }));
                    let path = lines[0].split(' ').nth(1).unwrap().to_owned();
                    if path.ends_with(".ttf") {
                        let font = tiny_font();
                        r.get_mut().write_all(format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n", font.len()).as_bytes()).unwrap();
                        r.get_mut().write_all(&font).unwrap();
                        continue;
                    }
                    let (status, text) = match files.iter().find(|f| f.0 == path) {
                        _ if path == "/who" => {
                            let head = |name: &str| lines.iter().find_map(|l| Some(l.split_once(':').filter(|l| l.0.eq_ignore_ascii_case(name))?.1.trim())).unwrap_or("-");
                            let own = format!("http://{}", head("host"));
                            ("200 OK", format!("{} {}", head("referer").replace(&own, ""), head("origin").replace(&own, "own")))
                        }
                        _ if path == "/echo" => ("200 OK", format!("{} {}", lines[0], String::from_utf8_lossy(&body))),
                        Some(f) => ("200 OK", f.1.to_owned()),
                        None => ("404 Not Found", "nothing".to_owned()),
                    };
                    let head = format!("HTTP/1.1 {status}\r\ncontent-type: {}\r\nx-test: yes\r\ncontent-length: {}\r\n\r\n", if text.starts_with('<') { "text/html" } else { "text/plain" }, text.len());
                    r.get_mut().write_all((head + &text).as_bytes()).unwrap();
                }
            });
        }
    });
    base
}

/// Turns until a script says yes.
fn wait_for(page: &mut Page, what: &str) {
    let start = Instant::now();
    while string(page, what) != "true" {
        assert!(start.elapsed() < Duration::from_secs(20), "{what}: {}", string(page, "log.join()"));
        page.turn();
        if page.wants_frame() {
            page.run_frame();
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn web_fonts() {
    let base = serve(&[(
        "/",
        r#"<!DOCTYPE html><style>
@font-face { font-family: Used; src: url(old.eot) format("embedded-opentype"), url(used.ttf) format("truetype"), url(second.ttf); }
@font-face { font-family: Unused; src: url(unused.ttf); }
@font-face { font-family: Parts; src: url(no.ttf); unicode-range: U+400-4FF; }
@font-face { font-family: Parts; src: url(yes.ttf); unicode-range: U+0-FF; }
@font-face { font-family: Broken; src: url(broken); }
span { font: 50px Used, monospace } </style><span id=a>aa</span><span id=b style="font-family: Parts, monospace">a</span>
<script>window.log = []; window.first = [...document.fonts].length; const width = id => document.getElementById(id).getBoundingClientRect().width;
document.fonts.addEventListener('loadingdone', e => log.push('done ' + e.fontfaces.length));
document.fonts.ready.then(f => log.push('ready ' + width('a') + ' ' + width('b') + ' ' + (f === document.fonts)));</script>"#,
    )]);
    let mut page = Page::new(Options::default());
    page.load(&format!("{base}/"));
    wait_for(&mut page, "globalThis.log && log.some(l => l.startsWith('ready'))");
    assert_eq!(string(&mut page, "first + ':' + log.join()"), "5:done 2,ready 200 100 true");
    assert_eq!(
        string(&mut page, "[...document.fonts].map(f => f.family + ' ' + f.status + ' ' + f.unicodeRange).join()"),
        "Used loaded U+0-10FFFF,Unused unloaded U+0-10FFFF,Parts unloaded U+400-4FF,Parts loaded U+0-FF,Broken unloaded U+0-10FFFF"
    );
    string(&mut page, "log.length = 0; document.fonts.load('12px Unused').then(l => log.push(l.length, l[0].status)); document.fonts.load('12px Broken').catch(e => log.push(e.name)); 0");
    wait_for(&mut page, "log.length > 2 && log.includes('NetworkError')");
    assert_eq!(string(&mut page, "[document.fonts.check('12px Unused'), document.fonts.check('12px Broken'), document.fonts.check('12px Other')].join()"), "true,false,true");
    string(&mut page, "log.length = 0; const f = new FontFace('Mine', 'url(mine.ttf)', { weight: 'bold' }); log.push(f.status, f.weight); document.fonts.add(f); f.load().then(f => { b.style.fontFamily = 'Mine'; log.push(f.status, width('b')); document.fonts.delete(f); log.push(width('b') !== 100, document.fonts.has(f)) }); 0");
    wait_for(&mut page, "log.length > 5");
    assert_eq!(string(&mut page, "log.join()"), "unloaded,bold,loaded,100,true,false");
    string(&mut page, "log.length = 0; fetch('x.ttf').then(r => r.arrayBuffer()).then(b => { const f = new FontFace('Bytes', b); log.push(f.status, new FontFace('Bad', new ArrayBuffer(8)).status) }); 0");
    wait_for(&mut page, "log.length > 1");
    assert_eq!(string(&mut page, "log.join()"), "loaded,error");
}

#[test]
fn servers_hear_who_asks() {
    let base = serve(&[
        ("/?a", "<!DOCTYPE html><iframe src=/inner></iframe><script>window.log = []; const get = (...a) => fetch(...a).then(r => r.text()).then(t => log.push(t));</script>"),
        ("/inner", "<p>frame"),
        ("/quiet", "<meta name=referrer content=no-referrer><script>window.log = []; fetch('/who').then(r => r.text()).then(t => log.push(document.referrer, t))</script>"),
    ]);
    let mut page = Page::new(Options::default());
    page.load(&format!("{base}/?a#b"));
    wait_for(&mut page, "document.readyState === 'complete' && !!frames[0].document.body");
    assert_eq!(string(&mut page, "document.referrer + ' ' + frames[0].document.referrer.replace(location.origin, '')"), " /?a");
    let ask = "(async () => { await get('/who'); await get('/who', { method: 'POST' }); await get('/who', { referrerPolicy: 'origin' });
        const x = new XMLHttpRequest(); x.open('GET', '/who', false); x.send(); log.push(x.responseText); })(); 0";
    string(&mut page, ask);
    wait_for(&mut page, "log.length > 3");
    assert_eq!(string(&mut page, "log.join()"), "/?a -,/?a own,/ -,/?a -");
    // Another server only hears where we are from.
    let other = serve(&[]);
    string(&mut page, &format!("log.length = 0; get('{other}/who'); 0"));
    wait_for(&mut page, "log.length > 0");
    assert_eq!(string(&mut page, "log.join()"), format!("{base}/ {base}"));

    string(&mut page, "location.href = '/quiet'; 0");
    let to = page.take_events().into_iter().find_map(|e| if let nw_web::Event::Navigate(n) = e { Some(n.url) } else { None });
    page.load(&to.unwrap());
    wait_for(&mut page, "location.pathname === '/quiet' && log.length > 1");
    assert_eq!(string(&mut page, "log.join()"), format!("{base}/?a,- -"));
}

#[test]
fn scripts_see_the_page_up_to_themselves() {
    let base = serve(&[
        (
            "/",
            r#"<!DOCTYPE html><title>x</title><script>window.log = [document.body, document.scripts.length];
new MutationObserver(l => l.forEach(r => r.addedNodes.forEach(n => n.id && log.push('+' + n.id)))).observe(document, { childList: true, subtree: true });
customElements.define('x-a', class extends HTMLElement { connectedCallback() { log.push('x-a') } });</script>
<div id=a><x-a></x-a><script>document.write('<b id=b>one'); log.push(b.textContent); document.write(' two</b><i id=i>'); document.write('three</i>'); log.push(a.lastChild.textContent)</script>!</div>
<p id=p>text<script>document.write('<script src=w.js><\/script><script>log.push("inline " + p.lastChild.localName)<\/script>end'); log.push(document.scripts.length)</script></p>
<script defer src=d.js></script><script>
for (const n of [1, 2, 3]) { const s = document.createElement('script'); s.async = false; s.src = 'o' + n + '.js'; document.head.append(s) }</script><u id=u></u>"#,
        ),
        ("/w.js", "document.write('w1<script>document.write(\"w2\")<\\/script>w3'); log.push('w.js')"),
        ("/d.js", "document.write('ignored'); log.push('d.js ' + document.readyState); onload = () => log.push('load')"),
        ("/o1.js", "log.push(1)"),
        ("/o2.js", "log.push(2); { const s = document.createElement('script'); s.src = 'last.js'; document.head.append(s) }"),
        ("/o3.js", "log.push(3)"),
        ("/last.js", "log.push('last')"),
    ]);
    let mut page = Page::new(Options::default());
    page.load(&format!("{base}/"));
    wait_for(&mut page, "log.includes('load')");
    let log = string(&mut page, "log.filter(l => typeof l != 'number' || l > 3).join()");
    assert_eq!(log, ",x-a,+a,one,three,+b,+i,+p,4,w.js,inline script,+u,d.js interactive,last,load");
    assert_eq!(string(&mut page, "[1, 2, 3].map(n => log.lastIndexOf(n)).every((n, i, a) => !i || n > a[i - 1])"), "true");
    assert_eq!(string(&mut page, "a.innerText + '|' + p.innerText"), "one twothree!|textw1w2w3end");
}

#[test]
fn network() {
    let base = serve(&[
        ("/", r#"<!DOCTYPE html><title>net</title><script>window.log = []</script><link rel=stylesheet href="/a.css" onload="log.push('css')"><script>log.push(getComputedStyle(document.documentElement).color)</script>
<script src=one.js></script><script>log.push('inline'); Promise.resolve().then(() => log.push(document.currentScript.localName))</script><script type=module>import { x } from './m/a.js'; log.push(x); import('./m/late.js').then(m => log.push(m.default)); import('./m/none.js').catch(e => log.push(e.name));</script>
<script async src=async.js></script><script src=missing.js onerror="log.push('missing')"></script><img id=pic src=pic.svg#a><img src=pic.svg#b><script>onload = () => log.push('load ' + pic.naturalWidth)</script>"#),
        ("/a.css", "@import 'b.css';"),
        ("/b.css", ":root { color: rgb(1, 2, 3) }"),
        ("/one.js", "log.push('one ' + document.readyState)"),
        ("/async.js", "log.push('async')"),
        ("/m/a.js", "import './b.js'; import { y } from '/m/c.js'; export const x = 'module ' + y;"),
        ("/m/b.js", "log.push('b')"),
        ("/m/c.js", "import './b.js'; export const y = 'c';"),
        ("/m/late.js", "import './late2.js'; export default 'late'"),
        ("/m/late2.js", "log.push('late2')"),
        ("/pic.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" width="30" height="20"/>"#),
        ("/two", "<title>two</title>"),
        ("/old", "<meta charset=windows-1251><title>é</title>"),
    ]);
    let mut page = Page::new(Options::default());
    page.load(&format!("{base}/"));
    let (start, mut slowest) = (Instant::now(), Duration::ZERO);
    let mut events = Vec::new();
    while !events.iter().any(|e| matches!(e, Event::Loaded { .. })) {
        assert!(start.elapsed() < Duration::from_secs(20), "{events:?}");
        let t = Instant::now();
        page.turn();
        slowest = slowest.max(t.elapsed());
        events.extend(page.take_events());
        std::thread::sleep(Duration::from_millis(1));
    }
    // Late imports do not hold up the load event.
    while string(&mut page, "log.includes('late') && log.includes('TypeError')") != "true" {
        assert!(start.elapsed() < Duration::from_secs(20));
        page.turn();
        std::thread::sleep(Duration::from_millis(1));
    }
    let log = string(&mut page, "log.join()");
    let mut parts: Vec<_> = log.split(',').collect();
    // These may come at any time.
    for free in ["async", "css", "TypeError", "load 30"] {
        assert!(parts.contains(&free), "{log}");
        parts.retain(|p| *p != free);
    }
    assert_eq!(parts.join(","), "rgb(1, 2, 3),one loading,inline,script,missing,b,module c,late2,late", "{log}");
    assert!(slowest < Duration::from_millis(1000), "the page was stuck for {slowest:?}");

    page.eval(r#"out = null; (async () => {
        const x = new XMLHttpRequest(), log = [];
        for (const t of ['readystatechange', 'loadstart', 'load', 'loadend', 'error']) x.addEventListener(t, () => log.push(t[0] + x.readyState));
        x.open('POST', 'echo'); x.setRequestHeader('X-A', 'b'); x.send('body');
        await new Promise(r => (x.onloadend = r));
        log.push(x.status, x.responseText, x.getResponseHeader('X-Test'));
        const s = new XMLHttpRequest(); s.open('GET', 'm/b.js', false); s.send(); log.push(s.responseText.length);
        const j = new XMLHttpRequest(); j.responseType = 'json'; j.open('GET', 'data:application/json,{"a":1}'); j.send(); await new Promise(r => (j.onload = r)); log.push(j.response.a);
        const p = new XMLHttpRequest(); p.upload.onprogress = e => log.push(e.loaded + '/' + e.total); p.open('POST', 'echo'); p.send(new URLSearchParams({ a: 1 }));
        await new Promise(r => (p.onload = r)); log.push(p.responseText.slice(-3)); try { p.responseType = 'json'; } catch (e) { log.push(e.name); } p.abort(); log.push(p.status + p.responseText);
        log.push((await fetch('nothing')).status, await (await fetch('/one.js')).text().then(t => t.length));
        const u = URL.createObjectURL(new Blob(['log.push("blob")'], { type: 'text/javascript' })); await import(u); log.push(window.log.at(-1));
        out = log.join(' ');
    })().catch(e => (out = e.stack))"#).ok().unwrap();
    for _ in 0..200 {
        settle(&mut page);
        if string(&mut page, "String(out)") != "null" {
            break;
        }
    }
    assert_eq!(string(&mut page, "String(out)"), "r1 l1 r2 r3 r4 l4 l4 200 POST /echo HTTP/1.1 body yes 13 1 3/3 a=1 InvalidStateError 0 404 38 blob");

    // Back and forward across documents.
    let title = |page: &mut Page, want: &str| {
        let start = Instant::now();
        while page.title() != want {
            assert!(start.elapsed() < Duration::from_secs(10), "{} instead of {want}", page.title());
            page.turn();
            std::thread::sleep(Duration::from_millis(1));
        }
        settle(page);
    };
    page.eval("history.pushState({ a: [1] }, '', '#one')").ok().unwrap();
    assert!(page.can_go(-1) && !page.can_go(1));
    page.load(&format!("{base}/two"));
    title(&mut page, "two");
    assert_eq!(string(&mut page, "history.length + ' ' + history.state"), "3 null");
    page.eval("history.back()").ok().unwrap();
    title(&mut page, "net");
    assert_eq!(string(&mut page, "location.hash + JSON.stringify(history.state)"), r##"#one{"a":[1]}"##);
    page.eval("onpopstate = e => (window.popped = String(e.state))").ok().unwrap();
    page.go(-1);
    settle(&mut page);
    assert_eq!(string(&mut page, "location.hash + popped + history.length"), "null3");
    page.go(2);
    title(&mut page, "two");
    assert!(!page.can_go(1));
    page.load(&format!("{base}/old"));
    title(&mut page, "Г©");
}

#[test]
fn site() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("site");
    drop(std::fs::remove_dir_all(&dir));
    std::fs::create_dir_all(dir.join("css")).unwrap();
    let write = |name: &str, text: &str| std::fs::write(dir.join(name), text).unwrap();
    write("pic.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" width="30" height="20"/>"#);
    write("css/main.css", "@import 'more.css'; #a { width: 50px; background: url(../pic.svg) }");
    write("css/more.css", "#a { height: 7px }");
    write("lib.js", "export const order = []; order.push('lib');");
    write("one.js", "log.push('defer ' + document.readyState);");
    write(
        "index.html",
        r#"<!DOCTYPE html><title> The  title </title><link rel=stylesheet href="css/main.css">
<script>window.log = [window.pre]; document.addEventListener('DOMContentLoaded', () => log.push('dcl')); onload = () => log.push('load ' + pic.naturalWidth);</script>
<script defer src=one.js></script><script type=module>import { order } from './lib.js'; log.push('module ' + order);</script>
<div id=a></div><img id=pic src=pic.svg onload="log.push('img')"><input id=i><a id=l href="two.html?x#y">go</a><script>log.push('inline')</script>"#,
    );
    write("two.html", "<title>Two</title><script>document.title = localStorage.k + location.search + location.hash</script>");
    let url = |name: &str| nw_node::url::path_to_file_url(dir.join(name).to_str().unwrap());
    let storage = dir.join("storage.json");
    let options = || Options {
        storage: Some(storage.clone()),
        preload: Some(Rc::new(|ctx: &mut Context| {
            let g = ctx.global();
            ctx.def(&g, "pre", Value::int(5), nw_js::HIDDEN);
        })),
        ..Default::default()
    };
    let mut page = Page::new(options());
    page.load(&url("index.html"));
    let events = settle(&mut page);
    assert!(events.contains(&Event::Title("The title".into())), "{events:?}");
    assert!(events.contains(&Event::Loaded { url: url("index.html") }), "{events:?}");
    assert_eq!(string(&mut page, "log.join()"), "5,inline,defer interactive,module lib,dcl,img,load 30");
    assert_eq!(string(&mut page, "[a.offsetWidth, a.offsetHeight].join()"), "50,7");

    let font = "/usr/share/fonts/liberation/LiberationMono-Regular.ttf";
    if Path::new(font).exists() {
        std::fs::copy(font, dir.join("mono.ttf")).unwrap();
        page.insert_css("@font-face { font-family: Web; src: url(mono.ttf) } span { font: 20px Web, serif }");
        page.eval("document.body.insertAdjacentHTML('beforeend', '<span>iiii</span><br><span>mmmm</span>')").ok().unwrap();
        settle(&mut page);
        assert_eq!(string(&mut page, "new Set(Array.from(document.querySelectorAll('span'), s => s.offsetWidth)).size"), "1");
    }
    page.eval("localStorage.k = 'kept'; i.focus(); i.log = []; for (const t of ['compositionstart', 'compositionupdate', 'compositionend', 'input']) i.addEventListener(t, e => i.log.push(t + ':' + e.data))").ok().unwrap();
    page.composition(Composition::Start, "");
    page.composition(Composition::Update, "k");
    page.composition(Composition::Update, "ka");
    page.composition(Composition::End, "か");
    assert_eq!(string(&mut page, "i.value"), "か");
    assert_eq!(string(&mut page, "i.log.join()"), "compositionstart:,compositionupdate:k,input:k,compositionupdate:ka,input:ka,input:か,compositionend:か");
    page.eval("i.setSelectionRange(0, 1)").ok().unwrap();
    page.composition(Composition::Start, "");
    page.composition(Composition::Update, "x");
    page.composition(Composition::End, "");
    assert_eq!(string(&mut page, "i.value"), "");
    page.edit("undo");
    assert_eq!(string(&mut page, "i.value"), "か");
    assert!(settle(&mut page).iter().any(|e| matches!(e, Event::Caret(Some(_)))));

    page.eval("l.click()").ok().unwrap();
    let events = page.take_events();
    let Some(Event::Navigate(n)) = events.iter().find(|e| matches!(e, Event::Navigate(_))) else { panic!("{events:?}") };
    assert_eq!(n.url, url("two.html") + "?x#y");
    page.load(&n.url.clone());
    settle(&mut page);
    assert_eq!(page.title(), "kept?x#y");
    page.reload();
    assert_eq!(page.title(), "kept?x#y");
    drop(page);
    let mut page = Page::new(options());
    page.load(&url("two.html"));
    assert_eq!(page.title(), "kept");
    page.load(&url("none.html"));
    assert!(page.take_events().iter().any(|e| matches!(e, Event::LoadFailed { .. })));
}

#[test]
fn canvas_on_the_page() {
    let mut page = Page::new(Options { media: nw_dom::MediaContext { width: 100.0, height: 100.0, ..Default::default() }, ..Default::default() });
    page.load_html("<body style='margin:0'><canvas id=c width=20 height=20 style='display:block'></canvas><script>const d = c.getContext('2d'); d.fillStyle = '#f00'; d.fillRect(0, 0, 20, 20)</script>", "file:///");
    let mut canvas = nw_gfx::Canvas::new(100, 100);
    page.frame(&mut canvas, true);
    let red = canvas.data[5 * 100 + 5];
    let white = canvas.data[50 * 100 + 50];
    assert_ne!(red, white);
    page.turn();
    assert_eq!(page.frame(&mut canvas, false), vec![]);
    page.eval("d.clearRect(0, 0, 10, 10)").ok().unwrap();
    assert!(page.wants_frame());
    assert_eq!(page.frame(&mut canvas, false).len(), 1);
    assert_eq!((canvas.data[5 * 100 + 5], canvas.data[15 * 100 + 15]), (white, red));
}

/// Two frames of one pixel, red and blue, 50 ms each.
#[test]
fn animated_gif() {
    let frame = |lzw| [&[0x21, 0xF9, 4, 0, 5, 0, 0, 0, 0x2C, 0, 0, 0, 0, 1, 0, 1, 0, 0][..], &[2, 2, lzw, 1, 0]].concat();
    let gif = [b"GIF89a\x01\0\x01\0\x80\0\0\xff\0\0\0\0\xff!\xff\x0bNETSCAPE2.0\x03\x01\0\0\0", &frame(0x44)[..], &frame(0x4C), b";"].concat();
    let url: String = gif.iter().map(|b| format!("%{b:02x}")).collect();
    let mut page = Page::new(Options { media: nw_dom::MediaContext { width: 50.0, height: 50.0, ..Default::default() }, ..Default::default() });
    page.load_html(&format!("<body style='margin:0'><img id=i style='display:block' width=20 height=20 src='data:image/gif,{url}'>"), "file:///");
    let mut canvas = nw_gfx::Canvas::new(50, 50);
    let mut seen = Vec::new();
    let end = Instant::now() + Duration::from_secs(5);
    while seen.len() < 5 && Instant::now() < end {
        let next = page.turn();
        if page.wants_frame() {
            page.frame(&mut canvas, false);
            let px = canvas.data[5 * 50 + 5];
            if seen.last() != Some(&px) {
                seen.push(px);
            }
        } else {
            std::thread::sleep(next.map_or(Duration::from_millis(5), |n| n - Instant::now().min(n)).min(Duration::from_millis(20)));
        }
    }
    assert_eq!(seen[1..], [seen[1], seen[2], seen[1], seen[2]], "white, red, blue, red, blue");
    // Out of sight it costs nothing.
    page.eval("i.style.display = 'none'").ok().unwrap();
    page.frame(&mut canvas, false);
    assert_eq!(page.turn(), None);
}

/// `@page` and `break-*` in PDFs.
#[test]
fn pages_on_paper() {
    let mut page = Page::new(Options::default());
    page.load_html(
        "<style>@page { size: A5 landscape; margin: 0 1in } @media screen { @page { size: 1in } } body { margin: 0 } p { height: 200px; margin: 0; background: red }
         .new { break-before: page } .whole { break-inside: avoid }</style><p></p><p class=new></p><div class=whole><p></p><p></p></div>",
        "file:///",
    );
    let (width, height) = page.css_page_size((816.0, 1056.0));
    assert_eq!((width.round(), height.round()), (794.0, 559.0));
    let pdf = page.pdf(nw_gfx::PdfOptions { width, height, ..Default::default() }, true);
    std::fs::write(Path::new(env!("CARGO_TARGET_TMPDIR")).join("paper.pdf"), &pdf).unwrap();
    let text = String::from_utf8_lossy(&pdf);
    // Two paragraphs would fit below the first of the second page, but not the whole box.
    assert!(text.contains("/Count 3"), "{text}");
    assert!(text.contains("MediaBox[0 0 595.28 419.53]"));
    assert_eq!(string(&mut page, "const r = document.styleSheets[0].cssRules[0]; r.constructor.name + r.type"), "CSSPageRule6");

    // The first page has room for all, with the margins of the others it needs a second one.
    for (first, count) in [("", 2), ("@page :first { margin: 0 }", 1)] {
        page.load_html(&format!("<style>@page {{ margin: 100px }} {first} body {{ margin: 0 }} p {{ height: 150px; margin: 0; background: red }}</style><p></p><p></p>"), "file:///");
        let pdf = page.pdf(nw_gfx::PdfOptions { width: 400.0, height: 400.0, ..Default::default() }, true);
        assert!(String::from_utf8_lossy(&pdf).contains(&format!("/Count {count}")), "{first}");
    }
}

/// One canvas pixel per device pixel, as charts do it.
#[test]
fn canvas_at_device_scale() {
    let mut page = Page::new(Options { media: nw_dom::MediaContext { width: 50.0, height: 50.0, scale: 2.0, ..Default::default() }, ..Default::default() });
    page.load_html("<body style='margin:0'><canvas id=c style='display:block;width:20px;height:20px'></canvas><script>const r = devicePixelRatio; c.width = c.clientWidth * r; c.height = c.clientHeight * r; const d = c.getContext('2d'); d.fillRect(11, 0, 1, 40)</script>", "file:///");
    assert_eq!(string(&mut page, "[r, c.width, c.height].join()"), "2,40,40");
    let mut canvas = nw_gfx::Canvas::new(100, 100);
    page.frame(&mut canvas, true);
    let row: Vec<u32> = canvas.data[5 * 100 + 9..][..5].to_vec();
    let (white, black) = (row[0], row[2]);
    assert_ne!(white, black);
    assert_eq!(row, [white, white, black, white, white]);
}

const LIST: &str = r#"<!DOCTYPE html><style>
body { font: 15px sans-serif; margin: 0 } ul { list-style: none; margin: 0; padding: 0 }
li { display: flex; gap: 8px; align-items: center; padding: 6px 12px; border-bottom: 1px solid #ddd } li:hover { background: #eef }
li span { flex: 1 } li.done span { text-decoration: line-through; color: #888 } button { border: 0; border-radius: 4px }
</style><div id=app></div><script src="vendor/preact/preact.umd.js"></script><script src="vendor/preact/hooks.umd.js"></script><script>
const { h, render } = preact, { useState } = preactHooks;
const all = Array.from({ length: 1000 }, (_, i) => ({ id: i, text: 'Item number ' + i, done: i % 3 == 0 }));
function App() {
  const [items, set] = useState(all), [q, setQ] = useState('');
  window.set = set;
  return h('div', null, h('input', { id: 'q', value: q, onInput: e => setQ(e.target.value) }),
    h('ul', null, items.filter(t => t.text.includes(q)).map(t => h('li', { key: t.id, class: t.done ? 'done' : '' },
      h('input', { type: 'checkbox', checked: t.done, onChange: () => set(l => l.map(x => x == t ? { ...x, done: !x.done } : x)) }),
      h('span', null, t.text), h('button', null, 'Delete')))));
}
render(h(App), app);
</script>"#;

/// `cargo test --release -p nw-web -- --ignored --nocapture`
#[test]
#[ignore = "prints times"]
fn big_list() {
    let mut page = Page::new(Options { media: nw_dom::MediaContext { width: 800.0, height: 600.0, ..Default::default() }, ..Default::default() });
    let mut canvas = nw_gfx::Canvas::new(800, 600);
    let base = nw_node::url::path_to_file_url(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/page.html"));
    let mut step = |page: &mut Page, name: &str, f: &mut dyn FnMut(&mut Page)| {
        let ms = |t: Instant| t.elapsed().as_secs_f64() * 1e3;
        let start = Instant::now();
        f(page);
        page.turn();
        let script = ms(start);
        let t = Instant::now();
        page.eval("document.body.offsetHeight").ok().unwrap();
        let layout = ms(t);
        let t = Instant::now();
        while page.wants_frame() && t.elapsed() < Duration::from_secs(1) {
            page.frame(&mut canvas, false);
            page.turn();
        }
        println!("{name:<22} script {script:7.1}  layout {layout:7.1}  frame {:7.1} ms", ms(t));
    };
    step(&mut page, "load", &mut |p| p.load_html(LIST, &base));
    step(&mut page, "reverse", &mut |p| drop(p.eval("set(l => [...l].reverse())")));
    step(&mut page, "move first to last", &mut |p| drop(p.eval("set(l => [...l.slice(1), l[0]])")));
    step(&mut page, "toggle one", &mut |p| drop(p.eval("document.querySelectorAll('li input')[5].click()")));
    step(&mut page, "hover", &mut |p| p.mouse(MouseKind::Move, 300.0, 300.0, MouseButton::Left, Modifiers::default()));
    step(&mut page, "scroll", &mut |p| p.wheel(300.0, 300.0, 0.0, 100.0, Modifiers::default()));
    page.eval("q.focus()").ok().unwrap();
    for key in ["1", "2", "Backspace", "Backspace"] {
        step(&mut page, &format!("filter: {key}"), &mut |p| {
            let k = parse_key(key);
            p.key(&k, true);
            p.key(&k, false);
        });
    }
}

#[test]
fn windows_of_one_app() {
    let dir = std::env::temp_dir().join(format!("nw-web-{}", std::process::id()));
    let open = |url: &str| {
        let mut page = Page::new(Options { shell: Rc::new(TestShell::default()), storage: Some(dir.join("localStorage.json")), headless: true, ..Default::default() });
        page.load_html("<script>log = []; onstorage = e => log.push(e.key, e.oldValue, e.newValue, e.storageArea === localStorage); c = new BroadcastChannel('c'); c.onmessage = e => log.push(e.data.n);</script>", url);
        page
    };
    let (mut a, mut b, mut other) = (open("file:///a.html"), open("file:///b.html"), open("https://a.test/"));
    string(&mut a, "localStorage.k = 1, localStorage.k = 1, localStorage.setItem('k', 2), c.postMessage({ n: 7 }), sessionStorage.s = 1");
    for p in [&mut a, &mut b, &mut other] {
        settle(p);
    }
    assert_eq!(string(&mut a, "log.join()"), "");
    assert_eq!(string(&mut b, "log + '|' + localStorage.k + '|' + sessionStorage.length"), "k,,1,true,k,1,2,true,7|2|0");
    assert_eq!(string(&mut other, "log + '|' + localStorage.length"), "|0");
    a.load_html("<p>", "file:///c.html");
    assert_eq!(string(&mut a, "sessionStorage.s + localStorage.k"), "12");
    string(&mut b, "c.close(), c.name + (() => { try { c.postMessage(1) } catch (e) { return e.name } })()");
    drop((a, b, other));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn finds_text() {
    let mut page = Page::new(Options { media: nw_dom::MediaContext { width: 400.0, height: 300.0, ..Default::default() }, ..Default::default() });
    page.load_html(
        "<p>One f<b>is</b>h, two\n  FISH</p><div>fi</div><div>sh</div><p style='display:none'>fish</p><p style='visibility:hidden'>fish</p>
         <div style='height:2000px'></div><script>var a = 'fish'</script><p id=last>😀fish😀</p>",
        "file:///find.html",
    );
    page.turn();
    let mut find = |text: &str, forward: bool, case: bool| {
        let f = page.find(text, forward, case);
        page.turn();
        (f.matches, f.active, f.area)
    };
    let (n, active, first) = find("fish", true, false);
    assert_eq!((n, active), (3, 1));
    assert!(first.w > 10.0 && first.y > 0.0, "{first:?}");
    assert_eq!(find("fish", true, false).1, 2);
    let (_, active, last) = find("fish", true, false);
    assert_eq!(active, 3);
    assert!(last.y > 50.0 && last.bottom() <= 300.0, "scrolled there: {last:?}");
    assert_eq!(find("fish", true, false).1, 1, "starts over");
    assert_eq!(find("fish", false, false).1, 3);
    assert_eq!(find("two fish", true, false).0, 1);
    assert_eq!(find("FISH", true, true).0, 1);
    assert_eq!(find("sharks", true, false), (0, 0, Default::default()));
    find("sh😀", true, false);
    page.stop_find(true);
    let v = page.eval("getSelection() + '|' + (scrollY > 1000)").ok().unwrap();
    assert_eq!(page.context().to_string(&v).ok().unwrap().to_string(), "sh😀|true");

    // The values of controls, in order with the text around them.
    page.load_html(
        "<p>ab<input id=i value='x abc'>c</p><textarea id=t>first\nsecond Abc</textarea><input type=password value=abc><select><option>abc</select><input type=button value=abc><p>abc",
        "file:///find.html",
    );
    page.turn();
    let (one, two) = (page.find("abc", true, false), page.find("abc", true, false));
    assert_eq!((one.matches, one.active, two.active), (4, 1, 2));
    assert!(one.area.w > 10.0 && two.area.y > one.area.y + 10.0, "{one:?} {two:?}");
    let mut canvas = nw_gfx::Canvas::new(400, 300);
    page.frame(&mut canvas, true);
    let at = |canvas: &nw_gfx::Canvas, r: nw_gfx::Rect| canvas.data[(r.y as usize + 1) * 400 + r.x as usize + 1] & 0xFFFFFF;
    assert_eq!((at(&canvas, one.area), at(&canvas, two.area)), (0x3BEBFF, 0x3296FF));
    page.stop_find(true);
    let v = page.eval("document.activeElement.id + t.selectionStart + '-' + t.selectionEnd").ok().unwrap();
    assert_eq!(page.context().to_string(&v).ok().unwrap().to_string(), "t13-16");
    // The field a page has for this itself does not count.
    page.eval("i.value = 'abc'; i.focus()").ok().unwrap();
    assert_eq!(page.find("ab", true, false).matches, 4);
    assert_eq!(page.find("abc", true, false).matches, 3);

    // What fields show while they are empty, lists, and then frames.
    page.load_html(
        "<p>abc</p><input placeholder=abc><input placeholder=abc value=x><select size=2><option>one<option>abc</select><div style='height:900px'></div>
         <iframe style='border:0;width:200px;height:100px' srcdoc=\"<div style='height:500px'></div>abc\"></iframe>",
        "file:///find.html",
    );
    settle(&mut page);
    let all: Vec<_> = (0..5).map(|_| page.find("abc", true, false)).collect();
    assert_eq!(all.iter().map(|f| f.active).collect::<Vec<_>>(), [1, 2, 3, 4, 1]);
    assert_eq!((all[0].matches, page.find("abc", false, false).active), (4, 4));
    let area = all[3].area;
    assert!(area.w > 10.0 && area.y > 0.0 && area.bottom() < 300.0, "both scrolled there: {area:?}");
    page.frame(&mut canvas, true);
    assert_eq!(at(&canvas, area), 0x3296FF);
    page.stop_find(true);
}

#[test]
fn frames() {
    let base = serve(&[
        ("/", "<title>in</title><body style='margin:0;background:blue'><script>try { r = typeof parent.document } catch (e) { r = e.name } parent.postMessage(r + ' ' + origin, '*'); onclick = () => top.location = 'taken'</script><p>x"),
        ("/taken", "<title>taken</title>"),
    ]);
    let mut page = Page::new(Options { media: nw_dom::MediaContext { width: 300.0, height: 300.0, ..Default::default() }, ..Default::default() });
    let html = "<body style='margin:0'><script>log = []; onmessage = e => log.push(e.data, e.origin); onload = () => log.push('load')</script>
        <iframe id=a style='position:absolute;left:100px;top:0;width:100px;height:100px;border:0' src='BASE/'></iframe>
        <iframe id=b style='position:absolute;left:10px;top:150px;width:200px;height:100px;border:2px solid red;padding:3px'
          srcdoc=\"<body style='margin:0;background:lime;cursor:help;height:100px'><input id=i style='position:absolute;top:40px;left:0;border:0;padding:0'><select id=s style='position:absolute;top:70px;left:0;width:60px;height:20px'><option>1<option>2</select>\"></iframe>";
    page.load_html(&html.replace("BASE", &base), "file:///frames.html");
    let mut canvas = nw_gfx::Canvas::new(300, 300);
    let mut show = |page: &mut Page| {
        for _ in 0..5 {
            settle(page);
            page.frame(&mut canvas, false);
        }
        let at = |x: usize, y: usize| canvas.data[y * 300 + x] & 0xffffff;
        [at(150, 50), at(200, 160), at(11, 200), at(250, 50)]
    };
    let start = Instant::now();
    let mut events = Vec::new();
    while !events.iter().any(|e| matches!(e, Event::Loaded { .. })) {
        assert!(start.elapsed() < Duration::from_secs(10), "{events:?}");
        events.extend(settle(&mut page));
    }
    assert_eq!(string(&mut page, "log.join()"), format!("undefined {base},{base},load"));
    assert!(!events.iter().any(|e| matches!(e, Event::Title(t) if t == "in")));
    let [blue, lime, red, white] = show(&mut page);
    assert_eq!([lime, white], [0x00ff00, 0xffffff]);
    assert!(blue != red && blue != lime && red != lime && blue != white, "{blue:x} {red:x}");
    // `scrolling=no` keeps the user from scrolling, but not scripts.
    for (attribute, moved) in [("no", 0.0), ("", 30.0)] {
        page.eval(&format!("b.scrolling = '{attribute}'; b.contentDocument.body.style.height = '300px'; b.contentWindow.scrollTo(0, 0)")).ok().unwrap();
        show(&mut page);
        page.wheel(50.0, 200.0, 0.0, 30.0, Modifiers::default());
        std::thread::sleep(Duration::from_millis(300));
        show(&mut page);
        assert_eq!(page.eval("b.contentWindow.scrollY").ok().and_then(|v| v.as_f64()), Some(moved), "{attribute}");
    }
    page.eval("b.contentWindow.scrollTo(0, 0); b.contentDocument.body.style.height = '100px'").ok().unwrap();
    show(&mut page);
    // Only what changed is painted again.
    page.eval("b.contentDocument.body.style.background = 'white'").ok().unwrap();
    assert_eq!(show(&mut page)[1], 0xffffff);

    let click = |page: &mut Page, x: f64, y: f64| {
        for kind in [MouseKind::Move, MouseKind::Down, MouseKind::Up] {
            page.mouse(kind, x, y, MouseButton::Left, Modifiers::default());
        }
        settle(page)
    };
    let events = click(&mut page, 20.0, 200.0);
    assert!(events.contains(&Event::Cursor("text".into())), "{events:?}");
    let caret = events.iter().find_map(|e| if let Event::Caret(Some(r)) = e { Some(*r) } else { None }).expect("a caret");
    assert!((caret.x - 15.0).abs() < 2.0 && caret.y > 190.0 && caret.y < 220.0, "{caret:?}");
    page.mouse(MouseKind::Move, 200.0, 230.0, MouseButton::Left, Modifiers::default());
    assert!(settle(&mut page).contains(&Event::Cursor("help".into())));
    let events = click(&mut page, 20.0, 232.0);
    let Some(Event::Select { select, rect, options, .. }) = events.iter().find(|e| matches!(e, Event::Select { .. })) else { panic!("{events:?}") };
    assert_eq!((rect.x, rect.y, options.len()), (15.0, 225.0, 2));
    page.select(*select, Some(1));
    assert_eq!(string(&mut page, "b.contentDocument.getElementById('s').selectedIndex"), "1");

    // A frame of another site may take over the page only after a click.
    let events = click(&mut page, 150.0, 50.0);
    assert!(events.iter().any(|e| matches!(e, Event::Navigate(n) if n.url.ends_with("/taken"))), "{events:?}");
    // One that removes itself, and one that is gone with the page.
    page.eval("b.contentWindow.eval('frameElement.remove()'); c = document.createElement('iframe'); document.body.append(c); c.contentWindow.setTimeout(() => c.contentWindow.frameElement.remove())").ok().unwrap();
    settle(&mut page);
    assert_eq!(string(&mut page, "length + ' ' + c.contentWindow"), "1 null");
    page.load_html("<title>next</title>", "file:///next.html");
    settle(&mut page);
    assert_eq!(page.title(), "next");
}

#[test]
fn forms_are_sent() {
    let base = serve(&[("/", "<form id=f method=post action=/echo enctype=multipart/form-data><input name=a value='é \"1\"'><input type=file name=file></form><iframe name=in></iframe>")]);
    let mut page = Page::new(Options::default());
    page.load(&format!("{base}/"));
    wait_for(&mut page, "document.readyState === 'complete' && !!window.f");
    // Into a frame, with a file.
    assert_eq!(string(&mut page, "(() => { try { const t = new DataTransfer(); t.items.add(new File(['content'], 'x.txt', { type: 'text/x' })); f.file.files = t.files; f.target = 'in'; f.submit(); return 1 } catch (e) { return e.stack } })()"), "1");
    wait_for(&mut page, "!!frames[0].document.body?.textContent.includes('POST /echo')");
    let text = string(&mut page, "frames[0].document.body.textContent");
    for part in ["name=\"a\"\r\n\r\né \"1\"\r\n", "name=\"file\"; filename=\"x.txt\"\r\nContent-Type: text/x\r\n\r\ncontent\r\n"] {
        assert!(text.replace("\r\n", "\n").contains(&part.replace("\r\n", "\n")), "{text}");
    }
    // The page itself is up to the embedder.
    page.take_events();
    page.eval("f.target = ''; f.enctype = ''; f.submit(); f.submit()").ok().unwrap();
    let events = settle(&mut page);
    let sent = events.iter().find_map(|e| if let Event::Navigate(n) = e { Some(n.clone()) } else { None }).unwrap_or_else(|| panic!("{events:?}"));
    let post = sent.post.unwrap();
    assert_eq!((post.content_type.as_str(), std::str::from_utf8(&post.body).unwrap()), ("application/x-www-form-urlencoded", "a=%C3%A9+%221%22"));
    page.load_post(&sent.url, post);
    wait_for(&mut page, "document.body.textContent.includes('a=%C3%A9')");
}

#[test]
fn custom_highlights() {
    let mut page = Page::new(Options { media: nw_dom::MediaContext { width: 400.0, height: 100.0, ..Default::default() }, ..Default::default() });
    page.load_html(
        "<style>body { margin: 0; font: 20px/40px sans-serif; background: white; color: black } a { color: rgb(0, 0, 255) }
         ::highlight(find) { background: rgb(255, 255, 0) }
         ::highlight(over) { background: rgb(0, 255, 0) }
         ::highlight(error) { text-decoration: underline 4px rgb(255, 0, 0); text-underline-offset: 8px }</style>
         <p id=p style='margin: 0'>▄▄▄▄ ▄▄▄▄ <a id=a href=x>▄▄▄▄</a></p>
         <script>const range = (n, a, z) => { const r = new Range(); r.setStart(n, a); r.setEnd(n, z); return r };
         const box = r => { const b = r.getBoundingClientRect(); return b.x + b.width / 2 - 5 };
         const first = range(p.firstChild, 0, 4), link = range(a.firstChild, 0, 4), h = new Highlight(first, link);
         CSS.highlights.set('find', h); CSS.highlights.set('error', new Highlight(new StaticRange(link)));</script>",
        "file:///highlights.html",
    );
    let mut look = |script: &str| {
        page.eval(script).ok().unwrap();
        settle(&mut page);
        let mut canvas = nw_gfx::Canvas::new(400, 100);
        page.frame(&mut canvas, true);
        let [first, second, link] = ["first", "range(p.firstChild, 5, 9)", "link"].map(|r| page.eval(&format!("box({r})")).ok().and_then(|v| v.as_f64()).unwrap() as usize);
        // In the upper half of the text, which is empty, in the lower one, and below.
        let at = |x: usize, y: usize| canvas.data[y * 400 + x] & 0xFFFFFF;
        [at(first, 13), at(first, 25), at(second, 13), at(link, 13), at(link, 25), at(link, 37)]
    };
    // Blue comes first in the pixels.
    let (white, yellow, green, red, blue) = (0xFFFFFF, 0x00FFFF, 0x00FF00, 0x0000FF, 0xFF0000);
    assert_eq!(look("0"), [yellow, 0, white, yellow, blue, red]);
    assert_eq!(look("CSS.highlights.set('over', new Highlight(first)); CSS.highlights.delete('error')"), [green, 0, white, yellow, blue, white]);
    assert_eq!(look("h.priority = 1; first.setStart(p.firstChild, 5); first.setEnd(p.firstChild, 9)"), [yellow, 0, yellow, yellow, blue, white]);
    assert_eq!(string(&mut page, "[CSS.highlights.size, h.size, getComputedStyle(a, '::highlight(find)').backgroundColor].join()"), "2,2,rgb(255, 255, 0)");
}

/// Chooses in a folder, and lets pages write.
struct Picker(PathBuf);
impl Shell for Picker {
    fn choose_files(&self, r: &FileRequest) -> Option<Vec<PathBuf>> {
        match &r.save {
            Some(name) if name.is_empty() => None,
            Some(name) => Some(vec![self.0.join(name)]),
            None if r.directory => Some(vec![self.0.join("folder")]),
            None => Some(vec![self.0.join("read.txt")]),
        }
    }
    fn confirm(&self, text: &str) -> bool {
        text == "Let http://localhost save changes to “folder”?"
    }
}
#[test]
fn files_and_folders() {
    let dir = std::env::temp_dir().join(format!("nw-files-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("folder/inner")).unwrap();
    std::fs::write(dir.join("read.txt"), "read me").unwrap();
    std::fs::write(dir.join("folder/b.json"), "{}").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&dir, dir.join("folder/link")).unwrap();
    let shell = Rc::new(Picker(dir.clone()));
    let mut page = Page::new(Options { shell, storage: Some(dir.join("s/localStorage.json")), ..Default::default() });
    page.load_html(&format!("<script>{}</script>", include_str!("pages/files.js")), "http://localhost/x");
    wait_for(&mut page, "document.title !== ''");
    assert_eq!(string(&mut page, "document.title"), "done");
    assert_eq!(std::fs::read_to_string(dir.join("new.txt")).unwrap(), "HEllo there");
    assert_eq!(std::fs::read_to_string(dir.join("folder/inner/c")).unwrap(), "c");
    assert_eq!(std::fs::read(dir.join("s/FileSystem/http-localhost/data")).unwrap(), [1, 2, 9]);
    assert!(std::fs::read_dir(&dir).unwrap().flatten().all(|f| !f.file_name().to_string_lossy().ends_with(".swap")));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn databases_are_kept() {
    let dir = std::env::temp_dir().join(format!("nw-idb-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let run = |script: &str| {
        let mut page = Page::new(Options { storage: Some(dir.join("localStorage.json")), ..Default::default() });
        page.load_html(&format!("<script>const say = t => document.title = t;{script}</script>"), "http://localhost/x");
        wait_for(&mut page, "document.title !== ''");
        string(&mut page, "document.title")
    };
    let made = "const r = indexedDB.open('a/b', 3);
        r.onupgradeneeded = () => { const s = r.result.createObjectStore('s', { keyPath: ['x', 'y'] }); s.createIndex('z', 'z'); s.put({ x: 1, y: 2, z: 'é中' }); };
        r.onsuccess = () => {
            const tx = r.result.transaction('s', 'readwrite'), s = tx.objectStore('s');
            s.put({ x: 1, y: 3, z: 'q' }); s.put({ x: 1, y: 4, z: 'q' }); s.delete([1, 3]);
            tx.oncomplete = () => say('saved');
        };";
    assert_eq!(run(made), "saved");
    let file = dir.join("IndexedDB/http-localhost/a%2Fb.db");
    let whole = std::fs::read(&file).unwrap();
    let read = "indexedDB.databases().then(l => {
        const r = indexedDB.open(l[0].name);
        r.onsuccess = () => r.result.transaction('s').objectStore('s').index('z').getAll().onsuccess = e => say(l[0].version + JSON.stringify(e.target.result));
    });";
    assert_eq!(run(read), r#"3[{"x":1,"y":4,"z":"q"},{"x":1,"y":2,"z":"é中"}]"#);
    // Half a transaction at the end did not happen.
    std::fs::write(&file, &whole[..whole.len() - 3]).unwrap();
    assert_eq!(run(read), r#"3[{"x":1,"y":2,"z":"é中"}]"#);
    // As if the program had just started: only the list of the origin leads to the file.
    std::fs::write(dir.join("chosen.txt"), "text").unwrap();
    let name = "0123456789abcdef0123456789abcdef";
    std::fs::write(dir.join("IndexedDB/http-localhost/handles"), format!("{name} {}\n", dir.join("chosen.txt").display())).unwrap();
    let clone = |name: &str| run(&format!("const o = {{ [Symbol.for('newww.clone')]: () => ['files', '{name}', 'chosen.txt', 'file'] }};
        structuredClone(o).getFile().then(f => f.text()).then(say, e => say(e.name));"));
    assert_eq!([clone(name), clone("0")], ["text", "NotFoundError"]);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Nothing of a page stays once another one is loaded.
#[test]
fn pages_go_away() {
    let pages = [
        ("text", "<p>text</p>"),
        ("listeners", "<button id=b>x</button><script>b.onclick = () => b; b.addEventListener('click', e => (window.last = e)); b.click(); addEventListener('resize', () => b)</script>"),
        ("form", "<form id=f><input name=a value=1><select name=s><option>2</select></form><script>window.d = new FormData(f); f.elements; f.onsubmit = () => d</script>"),
        ("canvas", "<canvas id=c></canvas><script>const x = c.getContext('2d'); x.fillRect(0, 0, 9, 9); x.fillStyle = x.createLinearGradient(0, 0, 1, 1); window.x2 = x</script>"),
        ("elements", "<x-a></x-a><script>customElements.define('x-a', class extends HTMLElement { constructor() { super(); this.attachShadow({ mode: 'open' }).innerHTML = '<slot></slot>'; this.shadowRoot.me = this; } })</script>"),
        ("observers", "<div id=d></div><script>for (const [C, ...o] of [[MutationObserver, { childList: true }], [ResizeObserver], [IntersectionObserver]]) { const m = new C(() => m); m.observe(d, ...o); window[C.name + 1] = m }</script>"),
        ("styles", "<style>p { color: red }</style><p id=p>x<script>window.r = document.styleSheets[0].cssRules[0]; r.style.color = 'blue'; window.s = getComputedStyle(p); window.q = matchMedia('(width > 1px)'); q.onchange = () => q; p.animate([{ opacity: 0 }, { opacity: 1 }], 1000).onfinish = () => p</script>"),
        ("ranges", "<p id=p>text</p><script>getSelection().selectAllChildren(p); window.w = document.createTreeWalker(p, 4, () => 1); window.range = document.createRange(); range.setStart(p, 0); window.o = p.childNodes; o.me = o</script>"),
        ("timers", "<script>setInterval(() => window, 1e6); requestAnimationFrame(() => window); window.p = new Promise(() => {}); p.then(() => window); queueMicrotask(() => window)</script>"),
        ("data", "<script>const m = new Map([[1, window]]); m.set(m, m); window.b = new Blob(['x']); window.x = new XMLHttpRequest(); x.onload = () => x; window.c = new MessageChannel(); c.port1.onmessage = () => c; window.a = new AbortController(); a.signal.onabort = () => a; localStorage.a = 1</script>"),
        ("frame", "<iframe id=i srcdoc='<p>x<script>parent.inner = document</script>'></iframe><script>i.onload = () => (window.d = i.contentDocument)</script>"),
        ("module", "<script type=module>export const a = 1; const url = import.meta.url; window.f = () => import(url)</script>"),
        ("fetch", "<script>fetch('data:text/plain,x').then(r => r.text()).then(t => (window.t = t))</script>"),
    ];
    let mut page = Page::new(Options::default());
    let mut count = |some: &[(&str, &str)]| {
        for (_, html) in some.iter().chain(&[("", "")]) {
            page.load_html(html, "file:///page.html");
            settle(&mut page);
        }
        // What a page held goes with the collection after its own.
        nw_js::heap::collect();
        nw_js::heap::collect();
        nw_js::heap::live_objects() as i64
    };
    // What is made once does not count.
    let before = count(&pages);
    if count(&pages) != before {
        let left = pages.iter().map(|p| (p.0, -count(&[*p]) + count(&[*p])));
        panic!("objects left: {:?}", left.collect::<Vec<_>>());
    }
}

#[test]
fn errors_in_error_handlers() {
    let mut page = Page::new(Options::default());
    page.load_html(
        "<script>n = 0; onerror = () => { n++; throw new Error('again') }; addEventListener('error', () => { throw new Error('and again') });
         dispatchEvent(new ErrorEvent('error', { message: 'first' })); setTimeout(() => { throw new Error('second') })</script>",
        "file:///errors.html",
    );
    settle(&mut page);
    let n = page.eval("n").ok().and_then(|v| v.as_f64()).unwrap();
    assert!((2.0..6.0).contains(&n), "{n}");
}

#[test]
fn view_transitions() {
    let mut page = Page::new(Options { media: nw_dom::MediaContext { width: 200.0, height: 100.0, ..Default::default() }, ..Default::default() });
    page.load_html(
        "<!DOCTYPE html><style>body{margin:0;background:red} #a{position:absolute;left:0;top:0;width:40px;height:40px;background:lime;view-transition-name:box;view-transition-class:c d}
        #a.moved{left:100px} ::view-transition-group(*){animation-duration:100s;animation-delay:-50s;animation-play-state:paused;animation-timing-function:linear} ::view-transition-group(box){--mine:1} ::view-transition-old(*.d):only-child{--mine:2}</style>
        <div id=a></div><script>go = () => { t = document.startViewTransition(() => { a.classList.add('moved'); document.body.style.background = 'blue' }); t.ready.then(() => log = 'ready', e => log = e.name); t.finished.then(() => log += ' finished'); return 0 }; log = ''</script>",
        "file:///t.html",
    );
    let mut canvas = nw_gfx::Canvas::new(200, 100);
    let mut show = |page: &mut Page| {
        for _ in 0..4 {
            page.turn();
            if page.wants_frame() {
                page.run_frame();
            }
            page.frame(&mut canvas, false);
        }
        [(20, 20), (70, 20), (120, 20), (150, 80)].map(|(x, y)| canvas.data[y * 200 + x] & 0xffffff)
    };
    let (red, lime, blue) = (0x0000ff, 0x00ff00, 0xff0000);
    assert_eq!(show(&mut page), [lime, red, red, red]);
    page.eval("go()").ok().unwrap();
    let start = Instant::now();
    while string(&mut page, "log") != "ready" {
        assert!(start.elapsed() < Duration::from_secs(5), "{:?} {}", settle(&mut page), string(&mut page, "log + document.visibilityState + document.querySelectorAll('nw-transition *').length"));
        show(&mut page);
    }
    // Half of the way
    page.eval("q = s => document.querySelector(s)").ok().unwrap();
    let now = show(&mut page);
    let mixed = |c: u32| (c & 0xff, c >> 8 & 0xff, c >> 16);
    assert_eq!((now[0], now[2]), (now[3], now[3]), "{now:x?}");
    assert_eq!(now[1], lime, "{now:x?}");
    let (r, g, b) = mixed(now[3]);
    assert!(r.abs_diff(128) < 3 && b.abs_diff(128) < 3 && g == 0, "{now:x?}");
    let mine = "getComputedStyle(q('[nw-part=group][name=box]')).getPropertyValue('--mine') + getComputedStyle(q('[nw-part=old][name=box]')).getPropertyValue('--mine')";
    // Inherited from the group, as there are two pictures
    assert_eq!(string(&mut page, mine), "11");
    // Scripts can animate the parts.
    page.eval("document.documentElement.animate({ opacity: [0, 0] }, { duration: 1e6, pseudoElement: '::view-transition-group(box)' })").ok().unwrap();
    assert_eq!(show(&mut page)[1], now[3]);
    page.eval("t.skipTransition()").ok().unwrap();
    assert_eq!(show(&mut page), [blue, blue, lime, blue]);
    assert_eq!(string(&mut page, "log + ' ' + document.querySelectorAll('nw-transition').length"), "ready finished 0");
    // One that runs to its end
    page.eval("log = ''; document.head.append(Object.assign(document.createElement('style'), { textContent: '::view-transition-group(*){animation:.05s -nw-transition-move}' })); go()").ok().unwrap();
    while string(&mut page, "log") != "ready finished" {
        assert!(start.elapsed() < Duration::from_secs(20), "{}", string(&mut page, "log"));
        show(&mut page);
    }
}

/// What a page plays reaches the output.
#[cfg(feature = "audio")]
#[test]
fn sound_goes_to_the_shell() {
    use nw_web::nw_audio::{Open, Recorder};
    struct Loud(Recorder);
    impl Shell for Loud {
        fn sound(&self) -> Open {
            let r = self.0.clone();
            Box::new(move || r.sink())
        }
    }
    let heard = Recorder::default();
    let mut page = Page::new(Options { shell: Rc::new(Loud(heard.clone())), headless: true, ..Default::default() });
    let file = nw_node::url::path_to_file_url(concat!(env!("CARGO_MANIFEST_DIR"), "/../audio/tests/tones/tone.wav"));
    page.load_html(&format!("<script>a = new Audio('{file}'); a.volume = 0.5; a.onended = () => document.title = 'over'; a.play()</script>"), "file:///x.html");
    let start = Instant::now();
    while page.title() != "over" {
        assert!(start.elapsed() < Duration::from_secs(10));
        page.turn();
        std::thread::sleep(Duration::from_millis(2));
    }
    let all: Vec<f32> = heard.frames().iter().map(|f| f[0]).collect();
    let (top, ups) = (all.iter().copied().fold(0.0, f32::max), all.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count());
    assert!((0.055..0.07).contains(&top) && (218..=221).contains(&ups), "{top} {ups}");
    // It ends with the page.
    page.eval("a.loop = true; a.play(); c = new AudioContext(); o = c.createOscillator(); o.connect(c.destination); o.start()").ok().unwrap();
    let wait = |page: &mut Page, more: bool| {
        let before = heard.frames().len();
        for _ in 0..20 {
            page.turn();
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(heard.frames().len() > before, more);
    };
    wait(&mut page, true);
    page.load_html("another", "file:///y.html");
    std::thread::sleep(Duration::from_millis(30));
    wait(&mut page, false);
}
