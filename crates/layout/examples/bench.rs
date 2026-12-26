//! Frame costs for a page of about 5,000 nodes at 4K: `cargo run --release --example bench`.

use nw_dom::{Document, MediaContext, StyleEngine};
use nw_gfx::{Canvas, FontContext, render};
use nw_layout::{LayoutEngine, PaintOptions};
use std::time::{Duration, Instant};

const CSS: &str = "body{margin:0;font:14px Arial,sans-serif;color:#1f2937;background:#f8fafc}
.grid{display:grid;grid-template-columns:220px 1fr;height:100vh}.side{background:#111827;color:#d1d5db;padding:12px}
.main{overflow:auto;padding:16px}.row{display:flex;gap:12px;align-items:center;padding:8px 12px;margin-bottom:6px;background:#fff;border:1px solid #e5e7eb;border-radius:8px;box-shadow:0 1px 3px #0002}
.row.on{background:#eef2ff;padding:12px}.name{font-weight:600;width:160px}.text{flex:1;min-width:0;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.badge{background:#dcfce7;color:#166534;border-radius:99px;padding:2px 8px;font-size:12px}.hot{color:#b91c1c}";

fn main() {
    let mut html = format!("<!doctype html><style>{CSS}</style><div class=grid><div class=side>Menu<p id=clock>12:00</p></div><div class=main id=main><input id=field value='type here'>");
    for i in 0..620 {
        html += &format!("<div class=row id=r{i}><span class=name>Person {i}</span><span class=text id=t{i}>Some longer text about item {i} that may well be cut off</span><b>{}</b><span class=badge>Active</span></div>", i * 37 % 1000);
    }
    let mut doc = Document::parse_html(&html);
    let mut styles = StyleEngine::new();
    let mut engine = LayoutEngine::new(FontContext::new());
    styles.set_font_metrics(engine.metrics());
    let media = MediaContext { width: 1920.0, height: 1080.0, scale: 2.0, ..Default::default() };
    let t = Instant::now();
    engine.update(&mut doc, &mut styles, &(), &media);
    println!("{} nodes, first update {:.1?}", doc.node_count(), t.elapsed());
    let mut canvas = Canvas::new(3840, 2160);
    let opts = PaintOptions::default();
    let mut last = engine.paint(&doc, &styles, &(), &opts);
    render(&last, &mut canvas, 2.0, None);
    println!("{:32} {:>8} {:>8} {:>8} {:>8} {:>8}", "median of 40 (ms)", "update", "paint", "damage", "render", "total");

    let id = |d: &Document, s: &str| d.get_element_by_id(s).unwrap_or_else(|| panic!("{s}"));
    let main = id(&doc, "main");
    let field = id(&doc, "field");
    doc.set_focused(Some(field), true);
    type Step<'a> = (&'a str, Box<dyn Fn(&mut Document, usize)>);
    let steps: Vec<Step> = vec![
        ("nothing", Box::new(|_, _| {})),
        ("type in a field", Box::new(move |d, i| d.set_value(field, &"typing ".repeat(i % 5 + 1)))),
        ("change a text", Box::new(move |d, i| d.set_text_content(id(d, "t5"), if i % 2 == 0 { "short" } else { "another somewhat longer text" }))),
        ("toggle a color class", Box::new(move |d, i| d.set_attribute(id(d, "t7"), "class", if i % 2 == 0 { "text hot" } else { "text" }))),
        ("toggle a layout class", Box::new(move |d, i| d.set_attribute(id(d, "r3"), "class", if i % 2 == 0 { "row on" } else { "row" }))),
        ("append and remove a row", Box::new(move |d, i| {
            let r = id(d, "r9");
            if i % 2 == 0 {
                let c = d.clone_node(r, true);
                d.set_attribute(c, "id", "extra");
                d.insert_before(main, c, Some(r));
            } else {
                d.remove(id(d, "extra"));
            }
        })),
        ("hover a row", Box::new(move |d, i| d.set_hovered(Some(id(d, if i % 2 == 0 { "r4" } else { "r6" }))))),
        ("scroll 60px", Box::new(move |d, i| d.set_scroll(main, 0.0, i as f32 * 60.0))),
        ("change the body color", Box::new(move |d, i| {
            let b = d.body().unwrap_or(main);
            d.set_attribute(b, "style", if i % 2 == 0 { "color:#333" } else { "" });
        })),
    ];
    for (name, step) in &steps {
        let mut times: Vec<[Duration; 5]> = Vec::new();
        for i in 0..40 {
            step(&mut doc, i);
            let t0 = Instant::now();
            engine.update(&mut doc, &mut styles, &(), &media);
            let t1 = Instant::now();
            let list = engine.paint(&doc, &styles, &(), &opts);
            let t2 = Instant::now();
            let damage = list.damage(&last, 2.0);
            let t3 = Instant::now();
            for d in damage {
                render(&list, &mut canvas, 2.0, Some(d));
            }
            let t4 = Instant::now();
            last = list;
            times.push([t1 - t0, t2 - t1, t3 - t2, t4 - t3, t4 - t0]);
        }
        print!("{name:32}");
        for k in 0..5 {
            times.sort_by_key(|t| t[k]);
            print!(" {:8.2}", times[times.len() / 2][k].as_secs_f64() * 1e3);
        }
        println!();
    }
    let t = Instant::now();
    for i in 0..100 {
        engine.hit_test(&doc, &styles, 300.0 + i as f32, 500.0);
    }
    println!("hit test {:.3?}", t.elapsed() / 100);
    let t = Instant::now();
    for _ in 0..10 {
        render(&last, &mut canvas, 2.0, None);
    }
    println!("full 4K repaint {:.1?}", t.elapsed() / 10);
}
