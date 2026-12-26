//! Times styling of a synthetic page against real stylesheets:
//! `cargo run --release --example style_bench -- file.css...`

use nw_dom::*;
use std::time::Duration;

/// CPU time of this thread, which other processes do not disturb.
fn cpu() -> Duration {
    let stat = std::fs::read_to_string("/proc/thread-self/schedstat").unwrap();
    Duration::from_nanos(stat.split(' ').next().unwrap().parse().unwrap())
}

fn main() {
    let css: String = std::env::args().skip(1).map(|p| std::fs::read_to_string(&p).expect(&p)).collect();
    // Class names straight from the sheet, so that plenty of rules apply.
    let mut classes: Vec<&str> =
        css.split('.').skip(1).map(|s| s.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-')).next().unwrap()).collect();
    classes.retain(|c| c.len() > 2 && c.starts_with(|c: char| c.is_ascii_alphabetic()));
    classes.sort_unstable();
    classes.dedup();
    let mut seed = 1u32;
    let mut pick = |n: usize| {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed >> 8) as usize % n
    };
    let mut html = String::from("<!doctype html><body>");
    for _ in 0..500 {
        html.push_str("<section class=group><div>");
        for tag in ["h2", "p", "span", "a", "button", "input", "ul", "li"] {
            let c: Vec<&str> = (0..5).map(|_| classes[pick(classes.len())]).collect();
            html.push_str(&format!("<{tag} class='{}'>text", c.join(" ")));
        }
        html.push_str("</ul></div></section>");
    }
    let t = cpu();
    let mut doc = Document::parse_html(&html);
    println!("parse html      {:8.2?}  {} nodes", (cpu() - t), doc.node_count());
    let mut engine = StyleEngine::new();
    let media = MediaContext::default();
    let t = cpu();
    engine.update(&mut doc, &media);
    println!("UA only         {:8.2?}", (cpu() - t));
    let t = cpu();
    let sheet = stylesheet::StyleSheet::parse(&css, stylesheet::Origin::Author);
    println!("parse css       {:8.2?}  {} KB", (cpu() - t), css.len() / 1024);
    engine.add_sheet(sheet);
    let t = cpu();
    let u = engine.update(&mut doc, &media);
    println!("full restyle    {:8.2?}  {} changed", (cpu() - t), u.changed.len());
    let body = doc.body().unwrap();
    let li = doc.get_elements_by_tag_name(body, "li")[250];
    // For attaching a profiler.
    while let Ok(what) = std::env::var("LOOP") {
        if what == "dark" {
            let on = doc.attr(body, "class") == Some("dark");
            doc.set_attribute(body, "class", if on { "" } else { "dark" });
            engine.update(&mut doc, &media);
            continue;
        }
        let id = engine.add_sheet(Default::default());
        engine.remove_sheet(id);
        engine.update(&mut doc, &media);
    }
    let mut time = |name: &str, doc: &mut Document, f: &mut dyn FnMut(&mut Document, usize)| {
        let t = cpu();
        let (mut n, mut i) = (0, 0);
        while i < 100 && (i < 4 || cpu() - t < Duration::from_millis(300)) {
            f(doc, i);
            n += engine.update(doc, &media).changed.len();
            i += 1;
        }
        println!("{name:15} {:8.2?}  {} changed", (cpu() - t) / i as u32, n / i);
    };
    time("idle", &mut doc, &mut |_, _| {});
    time("hover", &mut doc, &mut |d, i| d.set_hovered(Some(if i % 2 == 0 { li } else { body })));
    time("leaf class", &mut doc, &mut |d, i| d.set_attribute(li, "class", classes[i * 7 % classes.len()]));
    time("body class", &mut doc, &mut |d, i| d.set_attribute(body, "class", if i % 2 == 0 { "dark" } else { "" }));
    time("body color", &mut doc, &mut |d, i| d.set_attribute(body, "style", &format!("color: rgb({i} 0 0)")));
    time("insert 10", &mut doc, &mut |d, _| {
        (0..10).for_each(|_| {
            let n = d.clone_node(li, true);
            d.append(body, n);
        })
    });
}
