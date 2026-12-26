//! What frames of large pages cost: `cargo run --release -p nw-layout --example bench [page...]`.
//! A page is `list`, `table`, `chat`, `text` or an HTML file.

use nw_dom::{Document, MediaContext, NodeId, StyleEngine};
use nw_gfx::{Canvas, FontContext, Image, render};
use nw_layout::{LayoutEngine, PaintOptions, Picture, Resources};
use std::sync::Arc;
use std::time::{Duration, Instant};

const CSS: &str = "body{margin:0;font:14px Arial,sans-serif;color:#1f2937;background:#f8fafc}
#main{overflow:auto;height:calc(100vh - 40px)}.row{padding:8px 12px}.row:hover{background:#eef2ff}.on{padding:12px}.hot{color:#b91c1c}
.card{display:flex;gap:12px;align-items:center;margin-bottom:6px;background:#fff;border:1px solid #e5e7eb;border-radius:8px;box-shadow:0 1px 3px #0002}
.name{font-weight:600;width:160px}.text{flex:1;min-width:0;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.badge{background:#dcfce7;color:#166534;border-radius:99px;padding:2px 8px;font-size:12px}
table{width:100%;border-collapse:collapse}td,th{padding:4px 8px;border-bottom:1px solid #e5e7eb;text-align:left}th{position:sticky;top:0;background:#fff}tr:nth-child(even){background:#f1f5f9}
.message{display:flex;gap:8px}.message img{border-radius:50%;width:32px;height:32px}.bubble{background:#fff;border-radius:12px;padding:8px;max-width:60%}.bubble p{margin:4px 0}";
const STEPS: [&str; 9] =
    ["nothing", "type in a field", "change a text", "change a color", "change a padding", "add or remove a row", "hover a row", "scroll 60px", "resize the window"];

fn page(name: &str) -> String {
    const WORDS: &str = "Some longer text about this item that may well need more than one line on a narrow screen. ";
    let rows = |n: usize, row: &dyn Fn(usize) -> String| (0..n).map(row).collect::<String>();
    let body = match name {
        "list" => rows(620, &|i| format!("<div class='row card'><span class=name>Person {i}</span><span class=text>{WORDS}</span><b>{}</b><span class=badge>Active</span></div>", i * 37 % 1000)),
        "table" => {
            let cells = |i: usize| (0..6).map(|c| format!("<td>{}", i * 37 % 1000 * (c + 1))).collect::<String>();
            format!("<table><thead><tr><th>Name{}</thead><tbody>{}</tbody></table>", "<th>Value".repeat(6), rows(10_000, &|i| format!("<tr class=row><td>Person {i}{}", cells(i))))
        }
        "chat" => rows(5000, &|i| format!("<div class='row message'><img src='{}.png'><div class=bubble><b>Person {}</b> <small>12:{:02}</small><p>{}</p></div></div>", i % 50, i % 50, i % 60, WORDS.repeat(i % 5 + 1))),
        "text" => rows(1700, &|i| format!("<h3>Chapter {i}</h3><p class=row>{}<a href='#{i}'>A link</a> and <code>code</code>.</p><ul><li>One<li>Two <em>and more</em></ul>", WORDS.repeat(12))),
        file => return std::fs::read_to_string(file).unwrap_or_else(|e| panic!("{file}: {e}")),
    };
    format!("<!doctype html><style>{CSS}</style><input id=field value='type here'><div id=main>{body}</div>")
}

struct Pictures(Arc<Image>);
impl Resources for Pictures {
    fn image(&self, _: &str) -> Option<Picture> {
        Some(Picture::Bitmap { image: self.0.clone(), density: 2.0 })
    }
}

fn main() {
    let names: Vec<String> = std::env::args().skip(1).filter(|a| !a.starts_with('-')).collect();
    let names = if names.is_empty() { ["list", "table", "chat", "text"].map(String::from).to_vec() } else { names };
    names.iter().for_each(|n| measure(n));
}

fn measure(name: &str) {
    let html = page(name);
    let t = Instant::now();
    let mut doc = Document::parse_html(&html);
    let parsed = t.elapsed();
    let mut styles = StyleEngine::new();
    let mut engine = LayoutEngine::new(FontContext::new());
    styles.set_font_metrics(engine.metrics());
    let mut media = MediaContext { width: 1280.0, height: 800.0, scale: 2.0, ..Default::default() };
    let res = Pictures(Arc::new(Image::from_rgba(64, 64, &[90; 64 * 64 * 4])));
    let opts = PaintOptions::default();
    let mut canvas = Canvas::new(2560, 1600);

    let root = doc.document_element().expect("an element");
    let elements: Vec<NodeId> = doc.descendants(root).filter(|n| doc.element(*n).is_some()).collect();
    // Something in the middle of the page with only text in it, and what it is in.
    let middle = elements.len() / 2;
    let text = *elements[middle..].iter().find(|n| doc.children(**n).count() == 1 && doc.children(**n).all(|c| doc.text(c).is_some_and(|t| t.trim().len() > 1))).expect("a text");
    let row = std::iter::successors(Some(text), |n| doc.parent(*n)).find(|n| doc.attr(*n, "class").is_some_and(|c| c.contains("row"))).unwrap_or(text);
    let list = doc.parent(row).expect("a parent");
    let field = doc.get_element_by_id("field").or(elements.iter().copied().find(|n| doc.element(*n).is_some_and(|e| e.local_name() == "input"))).unwrap_or(text);
    let main = doc.get_element_by_id("main").unwrap_or(root);
    doc.set_focused(Some(field), true);

    let mut last = Default::default();
    let mut frame = |doc: &mut Document, media: &MediaContext| {
        let t0 = Instant::now();
        engine.update(doc, &mut styles, &res, media);
        let t1 = Instant::now();
        let list = engine.paint(doc, &styles, &res, &opts);
        let t2 = Instant::now();
        let damage = list.damage(&last, media.scale);
        let t3 = Instant::now();
        for d in damage {
            render(&list, &mut canvas, media.scale, Some(d));
        }
        let t4 = Instant::now();
        last = list;
        [t1 - t0, t2 - t1, t3 - t2, t4 - t3, t4 - t0]
    };
    let show = |name: &str, times: [Duration; 5]| println!("{name:32}{}", times.map(|t| format!(" {:8.2}", t.as_secs_f64() * 1e3)).concat());
    println!("\n{name}: {:.1} MB, {} nodes, parsed in {parsed:.1?}", html.len() as f64 / 1e6, doc.node_count());
    println!("{:32} {:>8} {:>8} {:>8} {:>8} {:>8}", "median (ms)", "update", "paint", "damage", "render", "total");
    show("first frame", frame(&mut doc, &media));

    for step in STEPS {
        let mut times: Vec<[Duration; 5]> = Vec::new();
        let mut added = None;
        let (start, all) = (Instant::now(), Duration::from_secs(3));
        for i in 0..20 {
            let odd = i % 2 == 1;
            match step {
                "type in a field" => doc.set_value(field, &"typing ".repeat(i % 5 + 1)),
                "change a text" => doc.set_text_content(text, if odd { "short" } else { "another text" }),
                "change a color" => doc.set_attribute(row, "style", if odd { "" } else { "color:#b91c1c" }),
                "change a padding" => doc.set_attribute(row, "style", if odd { "" } else { "padding:20px" }),
                "add or remove a row" => match added.take() {
                    Some(n) => doc.remove(n),
                    None => {
                        let n = doc.clone_node(row, true);
                        doc.insert_before(list, n, Some(row));
                        added = Some(n);
                    }
                },
                "hover a row" => doc.set_hovered(Some(if odd { row } else { list })),
                "scroll 60px" => doc.set_scroll(main, 0.0, (i + 1) as f32 * 60.0),
                "resize the window" => media.width = if odd { 1280.0 } else { 1200.0 },
                _ => {}
            }
            times.push(frame(&mut doc, &media));
            if start.elapsed() > all && odd {
                break;
            }
        }
        show(step, std::array::from_fn(|k| {
            times.sort_by_key(|t| t[k]);
            times[times.len() / 2][k]
        }));
    }
}
