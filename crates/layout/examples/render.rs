//! Renders a local page: `render file.html out.png [width height [scale]]`.
//! `-` as height uses the full height of the page.
//! Environment: `DARK=1` prefers dark colors, `FOCUS=id` focuses, `SCROLL=id:y,...` scrolls (`html` is the page),
//! `SELECT=id` selects an element's text.

use nw_dom::{Document, MediaContext, StyleEngine};
use nw_gfx::image::decode;
use nw_gfx::{Canvas, FontContext, Svg, render};
use nw_layout::{LayoutEngine, PaintOptions, Picture, Resources, TextRange};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

struct Files {
    base: PathBuf,
    cache: RefCell<HashMap<String, Option<Picture>>>,
}

impl Files {
    fn read(&self, url: &str) -> Option<Vec<u8>> {
        if url.starts_with("data:") {
            return nw_gfx::svg::data_url(url);
        }
        let p = url.strip_prefix("file://").unwrap_or(url);
        let p = p.split(['?', '#']).next().unwrap_or(p);
        std::fs::read(self.base.join(p)).ok()
    }
}

impl Resources for Files {
    fn image(&self, url: &str) -> Option<Picture> {
        if let Some(p) = self.cache.borrow().get(url) {
            return p.clone();
        }
        let pic = self.read(url).and_then(|b| {
            if let Ok(i) = decode(&b) {
                return Some(Picture::Bitmap { image: Arc::new(i), density: 1.0 });
            }
            Svg::parse(&b).ok().map(|s| Picture::Svg(Arc::new(s)))
        });
        self.cache.borrow_mut().insert(url.into(), pic.clone());
        pic
    }
    fn font(&self, url: &str) -> nw_layout::FontFile {
        self.read(url).map_or(nw_layout::FontFile::Missing, nw_layout::FontFile::Ready)
    }
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let [input, output, rest @ ..] = &a[..] else {
        eprintln!("usage: render file.html out.png [width height [scale]]");
        std::process::exit(2);
    };
    let num = |i: usize, d: f32| rest.get(i).and_then(|v| v.parse().ok()).unwrap_or(d);
    let (w, mut h, scale) = (num(0, 1280.0), num(1, 800.0), num(2, 1.0));
    let path = std::fs::canonicalize(input).expect("input file");
    let html = std::fs::read_to_string(&path).expect("readable input");
    let base = path.parent().expect("a file has a parent").to_path_buf();
    let dark = std::env::var_os("DARK").is_some();

    let t = Instant::now();
    let mut doc = Document::parse_html(&html);
    let parsed = t.elapsed();
    let mut styles = StyleEngine::new();
    styles.set_base_url(&format!("file://{}", path.display()));
    styles.set_loader(Box::new(|url| std::fs::read_to_string(url.strip_prefix("file://").unwrap_or(url)).ok()));
    let mut engine = LayoutEngine::new(FontContext::new());
    styles.set_font_metrics(engine.metrics());
    let files = Files { base, cache: Default::default() };
    let mut media = MediaContext { width: w, height: h, scale, dark, ..Default::default() };
    let t = Instant::now();
    styles.update(&mut doc, &media);
    let styled = t.elapsed();
    if let Some(f) = std::env::var("FOCUS").ok().and_then(|id| doc.get_element_by_id(&id)) {
        doc.set_focused(Some(f), true);
    }
    let t = Instant::now();
    engine.update(&mut doc, &mut styles, &files, &media);
    let laid = t.elapsed();
    if rest.get(1).is_some_and(|v| v == "-")
        && let Some(e) = doc.document_element()
    {
        h = engine.scroll_size(&doc, e).1.ceil();
        media.height = h;
        engine.update(&mut doc, &mut styles, &files, &media);
    }
    for s in std::env::var("SCROLL").unwrap_or_default().split(',') {
        let Some((id, y)) = s.split_once(':') else { continue };
        let e = if id == "html" { doc.document_element() } else { doc.get_element_by_id(id) };
        if let (Some(e), Ok(y)) = (e, y.parse()) {
            doc.set_scroll(e, 0.0, y);
        }
    }
    let selection = std::env::var("SELECT").ok().and_then(|id| {
        let e = doc.get_element_by_id(&id)?;
        let texts: Vec<_> = doc.descendants(e).filter(|n| doc.text(*n).is_some()).collect();
        Some(TextRange { start: (*texts.first()?, 2), end: (*texts.last()?, 6) })
    });
    let opts = PaintOptions { dark, selection, base: if dark { nw_gfx::Color::rgb(18, 18, 18) } else { nw_gfx::Color::WHITE }, ..Default::default() };
    let t = Instant::now();
    let list = engine.paint(&doc, &styles, &files, &opts);
    let painted = t.elapsed();
    let mut canvas = Canvas::new((w * scale) as u32, (h * scale) as u32);
    let t = Instant::now();
    render(&list, &mut canvas, scale, None);
    let rendered = t.elapsed();
    std::fs::write(output, canvas.to_png()).expect("writable output");
    eprintln!("parse {parsed:.1?}, style {styled:.1?}, layout {laid:.1?}, paint {painted:.1?} ({} commands), render {rendered:.1?}", list.len());
}
