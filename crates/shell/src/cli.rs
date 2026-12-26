//! The command line.

use crate::main_process::{self, AppInfo};
use crate::ui;
use nw_js::Context;
use nw_inspect::{Inspector, TargetKind};
use nw_node::event_loop;
use std::io::{IsTerminal, Read};
use std::path::{Path, PathBuf};
use std::sync::mpsc::channel;

const HELP: &str = "\
newww - desktop apps from HTML, CSS and JavaScript

  newww [options] <app>       run an app folder (package.json with \"main\"), a script or a page
  newww                       try out JavaScript, Node's modules and windows line by line
  newww -e <code>             run a line of JavaScript; -p also prints its value
  newww --test [files]        run tests written with node:test, also those that open windows;
                              more with newww --test --help
  newww add [packages]        install npm packages into ./node_modules (no scripts are run);
                              -D adds to devDependencies, --prod leaves them out
  newww check [folder]        check types with the project's own TypeScript
  newww package <app> [dir]   make a folder that runs without newww installed
  newww types [dir]           write the type definitions for the newww module

Options:
  --headless                  no windows on screen; pages render in memory
  --shot <file.png>           save a picture of the first window once it settles, then quit
  --size <width>x<height>     window size for pages
  --watch                     reload windows, or restart the app, when its files change
  --inspect[=port]            let Chrome DevTools (chrome://inspect) and VS Code debug the main
                              process and the windows; the port is 9229 unless given
  --inspect-brk[=port]        the same, but wait for one of them before running the app
  --require <file.js>         run a script in the main process before the app, e.g. a test
  --help, --version
";

/// What the command line asks for.
#[derive(Default)]
struct Options {
    headless: bool,
    watch: bool,
    shot: Option<String>,
    size: Option<(f64, f64)>,
    require: Option<PathBuf>,
    /// Port for debuggers
    inspect: Option<u16>,
    /// Wait for a debugger first.
    inspect_brk: bool,
    /// Script to run instead of an app.
    script: Option<String>,
}

pub fn main() -> i32 {
    #[cfg(feature = "typescript")]
    nw_node::modules::set_transpiler(nw_transpile::transpile);
    let args: Vec<String> = std::env::args().collect();
    // Set for the children of an app, which would otherwise be the app again.
    if std::env::var_os("ELECTRON_RUN_AS_NODE").is_some_and(|v| !v.is_empty()) {
        return as_node(&args);
    }
    if let Some(app) = packaged_app() {
        return run(&app, true, &Options::default(), &args[1..]);
    }
    let mut o = Options::default();
    let mut rest = args[1..].iter().map(String::as_str).enumerate();
    while let Some((i, a)) = rest.next() {
        match a {
            "--help" | "-h" => print!("{HELP}"),
            "--version" | "-v" => println!("{}", env!("CARGO_PKG_VERSION")),
            "--headless" => {
                o.headless = true;
                continue;
            }
            "--watch" => {
                o.watch = true;
                continue;
            }
            "--shot" => {
                o.shot = rest.next().map(|a| a.1.to_string());
                o.headless = true;
                continue;
            }
            "--size" => {
                o.size = rest.next().and_then(|(_, s)| s.split_once('x')).and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)));
                continue;
            }
            "--require" => {
                o.require = rest.next().and_then(|a| Path::new(a.1).canonicalize().ok());
                if o.require.is_none() {
                    return fail("--require needs a script file");
                }
                continue;
            }
            _ if a.split('=').next().is_some_and(|n| n == "--inspect" || n == "--inspect-brk") => {
                let (name, port) = a.split_once('=').unwrap_or((a, ""));
                o.inspect = if port.is_empty() { Some(nw_inspect::DEFAULT_PORT) } else { port.parse().ok() };
                if o.inspect.is_none() {
                    return fail(format!("{name} needs a port number"));
                }
                o.inspect_brk = name == "--inspect-brk";
                continue;
            }
            "--ask" => return ask(&args[i + 2..]),
            "-e" | "-p" | "--eval" | "--print" => return evaluate(&args[i + 1..]),
            "--test" => return test(&args[i + 2..]),
            "add" => return add(&args[i + 2..]),
            "check" => return check(&args[i + 2..]),
            "package" => return crate::package::package(&args[i + 2..]),
            "types" => return write_types(args.get(i + 2).map_or(".", String::as_str)),
            _ if a.starts_with('-') => {
                eprintln!("newww: unknown option {a}\n\n{HELP}");
                return 2;
            }
            _ => return run(Path::new(a), false, &o, &args[i + 2..]),
        }
        return 0;
    }
    interactive(&o)
}

/// Without an app: a console, or a script from a pipe.
fn interactive(o: &Options) -> i32 {
    let mut script = "require('repl')._main();".to_string();
    if !std::io::stdin().is_terminal() {
        let mut code = String::new();
        let _ = std::io::stdin().read_to_string(&mut code);
        if code.trim().is_empty() {
            print!("{HELP}");
            return 0;
        }
        script = format!("require('repl')._run({code:?});");
    }
    run(&std::env::current_dir().unwrap_or_default(), false, &Options { script: Some(script), headless: o.headless, ..Default::default() }, &[])
}

/// Runs a script without windows, like `node script.js args`.
fn as_node(args: &[String]) -> i32 {
    // Options are for V8 or the debugger.
    let start = args.iter().skip(1).take_while(|a| a.starts_with('-') && !matches!(a.as_str(), "-e" | "-p" | "--eval" | "--print")).count() + 1;
    let rest = &args[start..];
    match rest.first() {
        None => fail("ELECTRON_RUN_AS_NODE is set, which needs a script to run"),
        Some(a) if a.starts_with('-') => evaluate(rest),
        Some(script) => {
            let script = PathBuf::from(script);
            let argv = std::iter::once(program()).chain(rest.iter().cloned()).collect();
            let run = move || {
                let mut ctx = Context::new();
                ctx.set_stack_size(56 << 20);
                nw_node::install(&mut ctx, argv);
                if std::env::var_os("NEWWW_UTILITY").is_some() {
                    main_process::install_utility(&mut ctx);
                }
                nw_node::run_main(&mut ctx, &script);
                nw_node::run(&mut ctx)
            };
            match std::thread::Builder::new().stack_size(64 << 20).spawn(run).map(std::thread::JoinHandle::join) {
                Ok(Ok(code)) => code,
                _ => fail("the script crashed"),
            }
        }
    }
}
fn program() -> String {
    std::env::current_exe().unwrap_or_default().to_string_lossy().into_owned()
}

/// `-e code args` and `-p code args`.
fn evaluate(args: &[String]) -> i32 {
    let Some(code) = args.get(1) else { return fail(format!("{} needs code", args[0])) };
    let mut ctx = Context::new();
    let mut argv = vec![program()];
    argv.extend_from_slice(&args[2..]);
    nw_node::install(&mut ctx, argv);
    let print = args[0].contains('p');
    nw_node::eval(&mut ctx, &if print { format!("console.log((0, eval)({code:?}))") } else { code.clone() });
    nw_node::run(&mut ctx)
}

/// Test files are apps of their own, without windows on screen.
fn test(args: &[String]) -> i32 {
    let mut ctx = Context::new();
    nw_node::install(&mut ctx, vec![program()]);
    nw_node::run_tests(&mut ctx, args, &["--headless"]);
    nw_node::run(&mut ctx)
}

/// The app next to a packaged executable.
fn packaged_app() -> Option<PathBuf> {
    let app = std::env::current_exe().ok()?.parent()?.join("resources/app");
    app.join("package.json").exists().then_some(app)
}

fn fail(message: impl std::fmt::Display) -> i32 {
    eprintln!("newww: {message}");
    1
}

/// Runs an app folder, script or page. The first thread becomes the UI, a second one runs the
/// main process.
fn run(target: &Path, packaged: bool, o: &Options, args: &[String]) -> i32 {
    let Ok(target) = target.canonicalize() else { return fail(format!("cannot find '{}'", target.display())) };
    let entry = match Entry::find(&target) {
        _ if o.script.is_some() => Entry { name: "newww".into(), version: String::new(), script: None, page: None },
        Ok(e) => e,
        Err(e) => return fail(e),
    };
    let inspector = match o.inspect.map(Inspector::listen).transpose() {
        Ok(i) => i,
        Err(e) => return fail(format!("cannot listen for debuggers: {e}")),
    };
    let info = AppInfo {
        path: if target.is_dir() { target.clone() } else { target.parent().unwrap_or(&target).to_path_buf() },
        name: entry.name.clone(),
        version: entry.version.clone(),
        packaged,
        headless: o.headless,
        inspector: inspector.clone(),
    };
    if o.headless {
        crate::clipboard::use_private();
    }
    let mut argv = vec![program(), target.to_string_lossy().into_owned()];
    argv.extend_from_slice(args);
    let (handle, ui) = ui::channel_pair();
    let (code_tx, code) = channel();
    let prelude = prelude(&entry, &info.path, o);
    let before = o.require.clone();
    let wait = o.inspect_brk;
    let main = std::thread::Builder::new().name("main".into()).stack_size(64 << 20).spawn(move || {
        let mut ctx = Context::new();
        ctx.set_stack_size(56 << 20);
        nw_node::install(&mut ctx, argv);
        let target = inspector.map(|i| i.target(TargetKind::Node));
        if let Some(t) = &target {
            let file = entry.script.as_deref().unwrap_or(&info.path);
            t.describe(&entry.name, &format!("file://{}", file.display()));
            eprintln!("Debugger listening on {}", t.address());
            t.attach(&mut ctx);
        }
        main_process::install(&mut ctx, handle.clone(), info);
        if let Some(t) = target.as_ref().filter(|_| wait) {
            t.wait_for_client(&mut ctx);
        }
        if let Some(js) = prelude {
            event_loop::enter(&mut ctx, |ctx| ctx.eval(js.as_bytes(), "newww:prelude"));
        }
        if let Some(file) = &before {
            event_loop::enter(&mut ctx, |ctx| nw_node::require_from(ctx, file));
        }
        if let Some(script) = &entry.script {
            nw_node::run_main(&mut ctx, script);
        }
        let _ = code_tx.send(nw_node::run(&mut ctx));
        handle.quit();
    });
    if let Err(e) = main {
        return fail(e);
    }
    ui.run();
    crate::clipboard::close();
    // `process.exit` and crashes end the process on their own.
    code.recv().unwrap_or(0)
}

struct Entry {
    name: String,
    version: String,
    script: Option<PathBuf>,
    page: Option<PathBuf>,
}

impl Entry {
    fn find(target: &Path) -> Result<Entry, String> {
        let stem = target.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let mut e = Entry { name: stem, version: "0.0.0".into(), script: None, page: None };
        if !target.is_dir() {
            let page = target.extension().is_some_and(|x| x == "html" || x == "htm");
            *(if page { &mut e.page } else { &mut e.script }) = Some(target.into());
            return Ok(e);
        }
        let file = target.join("package.json");
        let main = if file.exists() {
            let text = std::fs::read(&file).map_err(|e| format!("cannot read {}: {e}", file.display()))?;
            let mut ctx = Context::new();
            let (name, version, main) = package_fields(&mut ctx, &text).map_err(|e| format!("{}: {e}", file.display()))?;
            e.name = name.unwrap_or(e.name);
            e.version = version.unwrap_or(e.version);
            main
        } else {
            None
        };
        match main {
            Some(m) if m.ends_with(".html") => e.page = Some(target.join(m)),
            Some(m) => e.script = Some(target.join(m)),
            None if target.join("index.js").exists() => e.script = Some(target.join("index.js")),
            None if target.join("index.html").exists() => e.page = Some(target.join("index.html")),
            None => return Err(format!("'{}' has no package.json, index.js or index.html", target.display())),
        }
        Ok(e)
    }
}

type Fields = (Option<String>, Option<String>, Option<String>);

fn package_fields(ctx: &mut Context, text: &[u8]) -> Result<Fields, String> {
    let read = |ctx: &mut Context| {
        let g = ctx.global();
        let json = ctx.get(&g, "JSON")?;
        let v = ctx.invoke(&json, "parse", &[nw_js::JsStr::from_wtf8(text).into()])?;
        let mut field = |names: &[&str]| -> nw_js::JsResult<Option<String>> {
            for n in names {
                if let nw_js::Value::String(s) = ctx.get_v(&v, *n)? {
                    return Ok(Some(s.to_string()));
                }
            }
            Ok(None)
        };
        Ok((field(&["productName", "name"])?, field(&["version"])?, field(&["main"])?))
    };
    read(ctx).map_err(|e: nw_js::Value| ctx.describe_error(&e))
}

/// `alert`, `confirm` and `prompt` of a page, which wait for this process: `--ask kind text default`.
/// Exits with 0 for OK and prints the text entered.
fn ask(args: &[String]) -> i32 {
    let [kind, text, default] = args else { return 2 };
    let js = |s: &String| format!("{s:?}");
    let script = format!("process.getBuiltinModule('newww/dialog').answer({}, {}, {})", js(kind), js(text), js(default));
    run(&std::env::current_dir().unwrap_or_default(), false, &Options { script: Some(script), ..Default::default() }, &[])
}

/// Script run before the app, for what the options ask.
fn prelude(e: &Entry, dir: &Path, o: &Options) -> Option<String> {
    let mut js = o.script.clone().unwrap_or_default();
    if let Some(page) = &e.page {
        let (w, h) = o.size.unwrap_or((1024.0, 768.0));
        js += &format!(
            "const {{ app, BrowserWindow }} = require('newww'); app.whenReady().then(() => new BrowserWindow({{ width: {w}, height: {h}, title: {:?} }}).loadFile({:?}).catch((e) => {{ console.error(e.message); app.exit(1); }}));",
            e.name,
            page.to_string_lossy(),
        );
    }
    if o.watch {
        let main = e.script.as_deref().unwrap_or(dir).to_string_lossy();
        js += &format!("require('newww/watch').start({:?}, {main:?});", dir.to_string_lossy());
    }
    if let Some(shot) = &o.shot {
        js += &format!(
            "require('newww').app.once('browser-window-created', (_e, win) => win.webContents.once('did-finish-load', () => shoot(win).then(() => 0, (e) => (console.error(e), 1)).then(require('newww').app.exit)));
            async function shoot(win) {{
                await win.webContents.settle();
                require('fs').writeFileSync({shot:?}, (await win.capturePage()).toPNG());
            }}",
        );
    }
    (!js.is_empty()).then(|| format!("{{ const require = process.getBuiltinModule; {js} }}"))
}

fn add(args: &[String]) -> i32 {
    let args = args.to_vec();
    let work = move || nw_node::npm::add(Path::new("."), &args);
    match std::thread::Builder::new().stack_size(16 << 20).spawn(work).map(std::thread::JoinHandle::join) {
        Ok(Ok(Ok(()))) => 0,
        Ok(Ok(Err(e))) => fail(e),
        _ => fail("the installer failed"),
    }
}

const TYPES: &str = include_str!("../types/newww.d.ts");

/// Type checking with the TypeScript of the project.
fn check(args: &[String]) -> i32 {
    let mut ctx = Context::new();
    let mut argv = vec![program()];
    argv.extend_from_slice(args);
    nw_node::install(&mut ctx, argv);
    nw_node::eval(&mut ctx, &format!("const types = {TYPES:?};\n{}", include_str!("../js/check.js")));
    nw_node::run(&mut ctx)
}

fn write_types(dir: &str) -> i32 {
    let file = Path::new(dir).join("newww.d.ts");
    match std::fs::write(&file, TYPES) {
        Ok(()) => {
            println!("wrote {}", file.display());
            0
        }
        Err(e) => fail(format!("{}: {e}", file.display())),
    }
}
