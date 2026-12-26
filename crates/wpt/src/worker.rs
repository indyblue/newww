//! Runs one test after another: a path on each line of the input, `passed\tfailed\tmessage` on each
//! line of the output.

use nw_dom::MediaContext;
use nw_gfx::{Canvas, FontContext};
use nw_js::Value;
use nw_web::{ConsoleLevel, Event, Options, Page, Shell};
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

const SIZE: (u32, u32) = (800, 600);
/// Then a test has to tell what it has so far. The parent waits longer before it kills us.
const PATIENCE: Duration = Duration::from_secs(3);
/// Answers for `/resources/testharnessreport.js`: sends the results with `alert`.
const REPORT: &str = r#"
setup({ output: false, explicit_timeout: true });
add_completion_callback((tests, status) => {
  const failed = tests.filter(t => t.status !== 0).map(t => `${t.name}: ${t.message ?? "did not run"}`);
  if (status.status !== 0) failed.push(`harness: ${status.message}`);
  alert(JSON.stringify([tests.length + (status.status !== 0) - failed.length, failed.length, failed.join("\n")]));
});
"#;
/// Whether a page is ready to have its picture taken. Only layout finds out which fonts it needs.
const READY: &str = "document.documentElement.offsetHeight >= 0 && document.readyState === 'complete' && document.fonts.status === 'loaded' && \
    !document.documentElement.classList.contains('reftest-wait') && [...document.images].every(i => i.complete)";
/// `[href, is it a mismatch]` of the references, then `[text, 0]` of the hints about fuzziness.
const LINKS: &str = "JSON.stringify([[...document.querySelectorAll('link[rel=match], link[rel=mismatch]')].map(l => l.rel + ' ' + l.href), \
    [...document.querySelectorAll('meta[name=fuzzy]')].map(m => m.content)].map(l => l.join('\\n')))";

/// Serves the test suite as if its root were the root of the file system.
struct Server {
    root: PathBuf,
    result: RefCell<Option<String>>,
}
impl Shell for Server {
    fn load(&self, url: &str) -> Result<Vec<u8>, String> {
        let path = nw_node::url::file_url_to_path(url).ok_or("unsupported URL scheme")?;
        if path == "/resources/testharnessreport.js" {
            return Ok(REPORT.into());
        }
        let data = std::fs::read(self.root.join(path.trim_start_matches('/'))).map_err(|e| e.to_string())?;
        if !path.ends_with(".xht") {
            return Ok(data);
        }
        // Read as HTML, which has no such sections.
        Ok(String::from_utf8_lossy(&data).replace("<![CDATA[", "").replace("]]>", "").into())
    }
    fn alert(&self, text: &str) {
        *self.result.borrow_mut() = Some(text.to_owned());
    }
}

struct Browser {
    server: Rc<Server>,
    fonts: FontContext,
    /// Pictures of references, which many tests share.
    pictures: HashMap<String, Rc<Canvas>>,
    png: Option<PathBuf>,
}

type Report = (u32, u32, String);

impl Browser {
    /// Loads a page and gives it time until `done` says so. Returns console errors with it.
    fn open(&self, url: &str, mut done: impl FnMut(&mut Page) -> bool) -> (Page, bool, String) {
        let media = MediaContext { width: SIZE.0 as f32, height: SIZE.1 as f32, ..MediaContext::default() };
        let mut page = Page::new(Options { shell: self.server.clone(), fonts: self.fonts.separate(), media, ..Options::default() });
        page.load(url);
        let (start, mut errors) = (Instant::now(), String::new());
        loop {
            let next = page.turn();
            if page.wants_frame() {
                page.run_frame();
            }
            for e in page.take_events() {
                if let Event::Console(ConsoleLevel::Error, text) = e {
                    errors.push_str(&text);
                    errors.push('\n');
                }
            }
            let finished = done(&mut page);
            if finished || start.elapsed() > PATIENCE {
                return (page, finished, errors);
            }
            if !page.wants_frame() {
                let wait = next.map_or(Duration::from_millis(1), |n| n.saturating_duration_since(Instant::now()));
                std::thread::sleep(wait.min(Duration::from_millis(1)));
            }
        }
    }

    /// Runs a test that reports its results itself.
    fn harness(&self, url: &str) -> Report {
        self.server.result.take();
        let (mut page, finished, errors) = self.open(url, |_| self.server.result.borrow().is_some());
        if !finished {
            // Makes the harness report what it has. Without one there is nothing to report.
            let _ = page.eval("timeout()");
        }
        let report = self.server.result.take();
        let Some(Value::Object(o)) = report.and_then(|r| page.eval(&format!("({r})")).ok()) else { return (0, 1, format!("no result\n{errors}")) };
        page.enter(|ctx| {
            let list = ctx.iterate_to_vec(&o.into())?;
            let number = |i: usize| list.get(i).and_then(Value::as_f64).unwrap_or(0.0) as u32;
            Ok((number(0), number(1), format!("{}\n{errors}", ctx.to_string(&list[2])?)))
        })
    }

    fn picture(&self, url: &str) -> Result<(Page, Rc<Canvas>), String> {
        let (mut page, finished, errors) = self.open(url, |p| p.eval(READY).is_ok_and(|v| v.truthy()));
        if !finished {
            return Err(format!("not ready: {url}\n{errors}"));
        }
        let mut canvas = Canvas::new(SIZE.0, SIZE.1);
        page.frame(&mut canvas, true);
        Ok((page, Rc::new(canvas)))
    }

    /// Compares a page with its references.
    fn reftest(&mut self, url: &str) -> Result<(), String> {
        let (mut page, canvas) = self.picture(url)?;
        let links = page.eval(LINKS).ok().and_then(|v| v.as_str().map(|s| s.to_string())).unwrap_or_default();
        drop(page);
        let links: Vec<String> = parse_strings(&links);
        let [links, hints] = &links[..] else { return Err("no references".into()) };
        let mut problems = String::new();
        let mut matches = None;
        for link in links.lines() {
            let Some((rel, href)) = link.split_once(' ') else { continue };
            let reference = match self.pictures.get(href) {
                Some(p) => p.clone(),
                None => {
                    let p = self.picture(href)?.1;
                    if self.pictures.len() > 40 {
                        self.pictures.clear();
                    }
                    self.pictures.insert(href.into(), p.clone());
                    p
                }
            };
            let (most, count) = difference(&canvas, &reference);
            let same = count == 0 || hints.lines().any(|h| allows(h, href, most, count));
            if rel == "mismatch" {
                if same {
                    problems.push_str(&format!("looks like {href}\n"));
                }
                continue;
            }
            // One match is enough.
            *matches.get_or_insert(false) |= same;
            if !same {
                problems.push_str(&format!("{count} pixels differ by up to {most} from {href}\n"));
                self.save(url, &canvas, &reference);
            }
        }
        if matches == Some(true) || problems.is_empty() { Ok(()) } else { Err(problems) }
    }
    fn save(&self, url: &str, test: &Canvas, reference: &Canvas) {
        let Some(dir) = &self.png else { return };
        let mut both = Canvas::new(2 * SIZE.0, SIZE.1);
        let rows = |c: &Canvas| c.data.chunks(SIZE.0 as usize).map(<[u32]>::to_vec).collect::<Vec<_>>();
        both.data = rows(test).into_iter().zip(rows(reference)).flat_map(|(a, b)| [a, b].concat()).collect();
        // Failing to write is no reason to stop, and shows.
        let _ = std::fs::write(dir.join(url.rsplit('/').next().unwrap_or(url)).with_extension("png"), both.to_png());
    }

    fn run(&mut self, test: &str) -> Report {
        let text = std::fs::read(self.server.root.join(test)).unwrap_or_default();
        let text = String::from_utf8_lossy(&text);
        let url = format!("file:///{test}");
        // Those need a browser that is driven from outside.
        if text.contains("/resources/testdriver.js") {
            return (0, 0, String::new());
        }
        if text.contains("/resources/testharness.js") {
            return self.harness(&url);
        }
        if !["match", "mismatch"].iter().any(|r| ["", "\"", "'"].iter().any(|q| text.contains(&format!("rel={q}{r}")))) {
            return (0, 0, String::new());
        }
        match self.reftest(&url) {
            Ok(()) => (1, 0, String::new()),
            Err(e) => (0, 1, e),
        }
    }
}

/// The strings of a JSON array of strings.
fn parse_strings(json: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut inside = false;
    let mut chars = json.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                inside = !inside;
                if inside {
                    out.push(String::new());
                }
            }
            _ if !inside => {}
            '\\' => {
                let c = chars.next().map_or('\\', |c| if c == 'n' { '\n' } else { c });
                out.last_mut().unwrap_or(&mut String::new()).push(c);
            }
            c => out.last_mut().unwrap_or(&mut String::new()).push(c),
        }
    }
    out
}

/// The largest difference in a channel and how many pixels differ.
fn difference(a: &Canvas, b: &Canvas) -> (u32, u32) {
    let mut r = (0, 0);
    for (a, b) in a.data.iter().zip(&b.data).filter(|(a, b)| a != b) {
        let most = a.to_le_bytes().iter().zip(b.to_le_bytes()).map(|(a, b)| a.abs_diff(b)).max().unwrap_or(0);
        r = (r.0.max(u32::from(most)), r.1 + 1);
    }
    r
}

/// Whether a hint like `ref.html:maxDifference=0-1;totalPixels=0-400` is about this reference and
/// allows the difference.
fn allows(hint: &str, href: &str, most: u32, count: u32) -> bool {
    let (file, ranges) = hint.rsplit_once(':').unwrap_or(("", hint));
    if !href.ends_with(file.trim().trim_start_matches("../")) {
        return false;
    }
    let max = |r: Option<&str>| -> u32 {
        let r = r.unwrap_or("");
        let r = r.rsplit_once('=').map_or(r, |r| r.1);
        r.rsplit_once('-').map_or(r, |r| r.1).trim().parse().unwrap_or(0)
    };
    let mut parts = ranges.split(';');
    most <= max(parts.next()) && count <= max(parts.next())
}

pub fn run(root: &Path, png: Option<&Path>) {
    let server = Rc::new(Server { root: root.into(), result: RefCell::new(None) });
    let mut browser = Browser { server, fonts: FontContext::new(), pictures: HashMap::new(), png: png.map(PathBuf::from) };
    for test in std::io::stdin().lock().lines().map_while(Result::ok) {
        let (passed, failed, message) = browser.run(&test);
        // `console.log` of a page must not get in the way, so there is one write for the line.
        let line = format!("{passed}\t{failed}\t{}\n", message.trim_end().replace('\n', "\u{1}"));
        if std::io::stdout().write_all(line.as_bytes()).and_then(|()| std::io::stdout().flush()).is_err() {
            return;
        }
    }
}
