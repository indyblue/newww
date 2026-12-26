//! Geometry, queries and incremental updates through the public API.

use nw_dom::{Document, MediaContext, NodeId, StyleEngine};
use nw_gfx::{Canvas, Color, FontContext, IRect, Rect, render};
use nw_layout::{LayoutEngine, PaintOptions, TextRange};
use std::cell::RefCell;

thread_local! {
    static FONTS: FontContext = FontContext::new();
}

struct Page {
    doc: Document,
    styles: StyleEngine,
    engine: RefCell<LayoutEngine>,
    media: MediaContext,
}

impl Page {
    fn new(html: &str) -> Page {
        let doc = Document::parse_html(&format!("<!doctype html><style>body{{margin:0;font:16px/20px monospace}}</style>{html}"));
        Self::of(doc)
    }
    fn of(doc: Document) -> Page {
        let engine = LayoutEngine::new(FONTS.with(|f| f.clone()));
        let mut styles = StyleEngine::new();
        styles.set_font_metrics(engine.metrics());
        let media = MediaContext { width: 400.0, height: 300.0, scale: 1.0, ..Default::default() };
        let mut p = Page { doc, styles, engine: RefCell::new(engine), media };
        p.update();
        p
    }
    fn update(&mut self) {
        self.engine.get_mut().update(&mut self.doc, &mut self.styles, &(), &self.media);
    }
    fn id(&self, id: &str) -> NodeId {
        self.doc.get_element_by_id(id).unwrap_or_else(|| panic!("no #{id}"))
    }
    fn text(&self, id: &str) -> NodeId {
        self.doc.descendants(self.id(id)).find(|n| self.doc.text(*n).is_some()).expect("text inside")
    }
    fn rect(&self, id: &str) -> (f32, f32, f32, f32) {
        let r = self.engine.borrow().bounding_rect(&self.doc, self.id(id));
        (r.x, r.y, r.w, r.h)
    }
    fn hit(&self, x: f32, y: f32) -> String {
        let h = self.engine.borrow().hit_test(&self.doc, &self.styles, x, y).expect("inside the viewport");
        let e = self.doc.element(h.node).expect("an element");
        e.id().map_or(e.local_name().to_string(), |i| i.to_string())
    }
    fn draw(&self, opts: &PaintOptions) -> Canvas {
        let list = self.engine.borrow().paint(&self.doc, &self.styles, &(), opts);
        let mut c = Canvas::new(self.media.width as u32, self.media.height as u32);
        render(&list, &mut c, 1.0, None);
        c
    }
}

#[test]
fn block_flow_and_margins() {
    let p = Page::new(
        "<div id=a style='height:10px;margin:20px 0'></div><div id=b style='margin:30px 0;padding:5px'><p id=c style='margin:7px;height:3px'></p></div>
         <div id=d style='margin:0 auto;width:50%;height:4px'></div>",
    );
    assert_eq!(p.rect("a"), (0.0, 20.0, 400.0, 10.0));
    assert_eq!(p.rect("b"), (0.0, 60.0, 400.0, 27.0));
    assert_eq!(p.rect("c"), (12.0, 72.0, 376.0, 3.0));
    assert_eq!(p.rect("d"), (100.0, 117.0, 200.0, 4.0));
}

#[test]
fn floats_and_positioning() {
    let p = Page::new(
        "<div id=f style='float:left;width:100px;height:50px'></div><div id=g style='float:right;width:350px;height:10px'></div>
         <div id=c style='clear:left;height:5px'></div>
         <div style='position:relative;height:100px'><i id=abs style='position:absolute;right:10px;bottom:20px;width:30px;height:40px'></i></div>
         <b id=fix style='position:fixed;inset:auto 0 0 auto;width:10px;height:10px'></b>",
    );
    assert_eq!(p.rect("g"), (50.0, 50.0, 350.0, 10.0));
    assert_eq!(p.rect("c"), (0.0, 50.0, 400.0, 5.0));
    assert_eq!(p.rect("abs"), (360.0, 95.0, 30.0, 40.0));
    assert_eq!(p.rect("fix"), (390.0, 290.0, 10.0, 10.0));
}

#[test]
fn hit_testing() {
    let p = Page::new(
        "<style>div{position:absolute;width:100px;height:100px}</style>
         <div id=low style='z-index:1'></div><div id=high style='left:50px;z-index:2'></div>
         <div id=none style='left:50px;z-index:3;pointer-events:none'></div>
         <div id=round style='left:200px;border-radius:50%'></div>
         <div id=rot style='left:300px;top:100px;width:40px;height:10px;transform:rotate(90deg)'></div>
         <div style='top:200px;overflow:hidden;width:50px;height:50px'><div id=wide style='width:300px'></div></div>",
    );
    assert_eq!(p.hit(10.0, 10.0), "low");
    assert_eq!(p.hit(60.0, 10.0), "high");
    assert_eq!(p.hit(250.0, 50.0), "round");
    assert_eq!(p.hit(202.0, 2.0), "html");
    assert_eq!(p.hit(320.0, 90.0), "rot");
    assert_eq!(p.hit(303.0, 105.0), "html");
    assert_eq!(p.hit(20.0, 220.0), "wide");
    assert_eq!(p.hit(120.0, 220.0), "html");
    let h = p.engine.borrow().hit_test(&p.doc, &p.styles, 60.0, 10.0).unwrap();
    assert_eq!((h.x, h.y), (10.0, 10.0));
}

#[test]
fn scrolling_and_sticky() {
    let mut p = Page::new(
        "<div id=s style='height:100px;overflow:auto;position:relative'><h1 id=h style='position:sticky;top:0;height:20px;margin:0'></h1><div id=x style='height:500px'></div></div>",
    );
    let s = p.id("s");
    assert_eq!(p.engine.borrow().scroll_size(&p.doc, s), (400.0, 520.0));
    p.doc.set_scroll(s, 0.0, 50.0);
    assert_eq!(p.rect("h").1, 0.0);
    assert_eq!(p.rect("x").1, -30.0);
    p.doc.set_scroll(s, 0.0, 9999.0);
    assert_eq!(p.engine.borrow().scroll_offset(&p.doc, s), (0.0, 420.0));
    assert_eq!(p.engine.borrow().scroll_range(&p.doc, s), (0.0, 420.0));
    // The scrollbar is on top of the sticky header.
    let hit = p.engine.borrow().hit_test(&p.doc, &p.styles, 396.0, 5.0).unwrap();
    assert_eq!(hit.node, s);
    assert!(hit.scrollbar.is_some_and(|b| b.vertical));
    p.doc.set_scroll(s, 0.0, 0.0);
    let at = p.engine.borrow().reveal(&p.doc, p.id("x"), Rect::new(0.0, 300.0, 10.0, 20.0), None);
    assert_eq!(at, [(s, 0.0, 220.0)]);
}

#[test]
fn text_positions() {
    let p = Page::new("<div id=t style='width:200px'>Hello <b>big</b> world, this wraps over lines</div>");
    let e = p.engine.borrow();
    let t = p.text("t");
    let mut last = -1.0;
    for i in 0..=5 {
        let r = e.caret_rect(&p.doc, (t, i)).expect("a caret");
        assert!(r.x > last && r.h > 10.0, "{i}: {r:?}");
        last = r.x;
        assert_eq!(e.position_at(&p.doc, &p.styles, r.x + 0.5, 10.0, None), Some((t, i)));
    }
    let end = *p.doc.children(p.id("t")).collect::<Vec<_>>().last().unwrap();
    let rects = e.range_rects(&p.doc, &TextRange { start: (t, 2), end: (end, 25) });
    assert!(rects.len() >= 4, "{rects:?}");
    assert!(rects.last().unwrap().y >= 20.0);
    // Below everything: the last line.
    assert!(e.position_at(&p.doc, &p.styles, 5.0, 250.0, None).is_some_and(|q| q.0 == end && q.1 > 10));
}

#[test]
fn text_control_caret_and_selection() {
    let mut p = Page::new("<input id=i style='display:block;border:0;padding:0;outline:0;width:200px;height:20px;font:16px monospace;caret-color:red' value='abcdef'>");
    let i = p.id("i");
    p.doc.set_focused(Some(i), true);
    p.doc.set_selection(i, 3, 3, Default::default());
    p.update();
    let c = p.engine.borrow().caret_rect(&p.doc, (i, 3)).expect("a caret");
    assert!(c.x > 20.0 && c.x < 40.0, "{c:?}");
    let red = |p: &Page| {
        let c = p.draw(&PaintOptions::default());
        c.data.iter().any(|v| *v == Color::rgb(255, 0, 0).premul())
    };
    assert!(red(&p));
    p.doc.set_selection(i, 0, 0, Default::default());
    assert!(red(&p));
    p.doc.set_selection(i, 1, 3, Default::default());
    p.update();
    assert!(!red(&p));
    let r = p.engine.borrow().range_rects(&p.doc, &TextRange { start: (i, 1), end: (i, 3) });
    assert_eq!(r.len(), 1);
}

#[test]
fn fields_scroll_to_the_caret() {
    let mut p = Page::new("<input id=i style='width:100px' value='a value that is much longer than the field'><textarea id=t rows=2 cols=10>1\n2\n3\n4\n5</textarea>");
    let scroll = |p: &Page, n| p.engine.borrow().scroll_offset(&p.doc, n);
    for (id, at) in [("i", 42), ("t", 9)] {
        let n = p.id(id);
        p.doc.set_focused(Some(n), true);
        p.doc.set_selection(n, at, at, Default::default());
        p.update();
        let (c, b) = (p.engine.borrow().caret_rect(&p.doc, (n, at)).unwrap(), p.rect(id));
        assert!(scroll(&p, n) != (0.0, 0.0));
        assert!(c.x >= b.0 && c.x + 1.0 <= b.0 + b.2 && c.y >= b.1 && c.y + c.h <= b.1 + b.3, "{c:?} in {b:?}");
        p.doc.set_selection(n, 0, 0, Default::default());
        p.update();
        assert_eq!(scroll(&p, n), (0.0, 0.0));
        p.doc.set_selection(n, at, at, Default::default());
        p.update();
    }
    assert_eq!(scroll(&p, p.id("i")), (0.0, 0.0));
}

#[test]
fn offsets() {
    let p = Page::new(
        "<div id=o style='position:relative;border:3px solid;margin:10px;padding:5px;overflow:auto;height:50px'><div id=i style='width:40px;height:90px;border:1px solid'></div></div>",
    );
    let e = p.engine.borrow();
    let (o, i) = (p.id("o"), p.id("i"));
    assert_eq!(e.offset_parent(&p.doc, i), Some(o));
    assert_eq!(e.offset_box(&p.doc, i), Rect::new(5.0, 5.0, 42.0, 92.0));
    assert_eq!(e.client_box(&p.doc, o), Rect::new(3.0, 3.0, 374.0, 60.0));
    assert_eq!(e.scroll_size(&p.doc, o), (374.0, 102.0));
}

/// Everything a script or the painter can see.
fn snapshot(p: &Page) -> (Vec<String>, Vec<u32>) {
    let e = p.engine.borrow();
    let rects = p.doc.descendants(p.doc.root()).map(|n| format!("{:?}", e.client_rects(&p.doc, n))).collect();
    drop(e);
    (rects, p.draw(&PaintOptions::default()).data.to_vec())
}

#[test]
fn incremental_updates_match_a_fresh_layout() {
    let mut html = String::from("<style>.f{float:left;width:30px;height:25px;background:red}.x{display:flex;gap:4px}.x>*{flex:1}.g{display:grid;grid-template-columns:1fr 2fr}.t{display:table}.t>*{display:table-cell}.a{position:absolute;right:0;top:2px}.r{position:relative}.b{font-weight:bold;padding:3px}.i{display:inline-block;margin:4px}.n{display:none}.w{width:120px}.o{overflow:auto;height:30px}</style><div id=root>");
    for i in 0..12 {
        html += &format!("<div class='{}'><p>para {i} with <b>some</b> text</p><span>one <i>two</i></span><div>nested<div>deeper</div></div></div>", ["", "x", "g", "t"][i % 4]);
    }
    let mut p = Page::new(&(html + "</div>"));
    let mut seed = 7u64;
    let mut rnd = |n: usize| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) as usize % n
    };
    let classes = ["f", "x", "g", "t", "a", "r", "b", "i", "n", "w", "o", ""];
    for step in 0..150 {
        let root = p.id("root");
        let all: Vec<NodeId> = p.doc.descendants(root).collect();
        let n = all[rnd(all.len())];
        let what = match rnd(5) {
            0 | 1 if p.doc.element(n).is_some() => {
                let c = format!("{} {}", classes[rnd(12)], classes[rnd(12)]);
                p.doc.set_attribute(n, "class", &c);
                format!("class {c}")
            }
            2 => {
                let t: Vec<NodeId> = all.iter().copied().filter(|n| p.doc.text(*n).is_some()).collect();
                let s = ["", "x", "longer text than before ", "two words"][rnd(4)];
                p.doc.set_text(t[rnd(t.len())], s);
                format!("text {s:?}")
            }
            3 if all.len() > 40 => {
                p.doc.remove(n);
                "remove".into()
            }
            _ => {
                let e = p.doc.create_element(["div", "span", "p"][rnd(3)]);
                let t = p.doc.create_text("new");
                p.doc.append(e, t);
                let parent = if p.doc.element(n).is_some() { n } else { p.doc.parent(n).unwrap() };
                p.doc.insert_before(parent, e, None);
                "insert".into()
            }
        };
        p.update();
        let got = snapshot(&p);
        let version = std::mem::replace(&mut p.engine, RefCell::new(LayoutEngine::new(FONTS.with(|f| f.clone()))));
        p.update();
        let want = snapshot(&p);
        assert_eq!(got.0, want.0, "step {step}: {what}");
        assert!(got.1 == want.1, "step {step}: {what}: pixels");
        p.engine = version;
        p.update();
    }
}

#[test]
fn partial_repaint_matches() {
    let p = Page::new(
        "<div style='box-shadow:0 0 20px 5px #0008;margin:40px;border-radius:12px;height:100px;background:linear-gradient(red,blue)'>some text <b style='filter:blur(2px)'>blurred</b>
         <i style='opacity:.5;text-shadow:2px 2px 3px red'>italic</i><div style='backdrop-filter:blur(5px);position:absolute;inset:60px 100px'></div></div>",
    );
    let list = p.engine.borrow().paint(&p.doc, &p.styles, &(), &PaintOptions::default());
    let mut full = Canvas::new(400, 300);
    render(&list, &mut full, 1.0, None);
    let mut parts = Canvas::new(400, 300);
    for y in 0..6 {
        for x in 0..5 {
            render(&list, &mut parts, 1.0, Some(IRect { x0: x * 80, y0: y * 50, x1: x * 80 + 80, y1: y * 50 + 50 }));
        }
    }
    let far = full.data.iter().zip(&parts.data).filter(|(a, b)| a.to_le_bytes().iter().zip(b.to_le_bytes()).any(|(a, b)| a.abs_diff(b) > 1)).count();
    assert_eq!(far, 0);
}
