//! Geometry, queries and incremental updates through the public API.

use nw_dom::{Document, MediaContext, NodeId, StyleEngine};
use nw_gfx::{Canvas, Color, FontContext, IRect, Rect, render};
use nw_layout::{LayoutEngine, Mark, PaintOptions, TextRange};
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
        self.draw_with(&(), opts)
    }
    fn draw_with(&self, res: &dyn nw_layout::Resources, opts: &PaintOptions) -> Canvas {
        let list = self.engine.borrow().paint(&self.doc, &self.styles, res, opts);
        let mut c = Canvas::new(self.media.width as u32, self.media.height as u32);
        render(&list, &mut c, 1.0, None);
        c
    }
}

#[test]
fn around_a_block_in_an_inline_box() {
    // The inline box is as wide as its line, also as a containing block.
    let p = Page::new("<div style='margin-left:10px'><code id=a style='position:relative'><span id=b style='display:block;margin-left:30px'>x<i id=c style='position:absolute;left:0;width:20px'>1</i></span></code></div>");
    assert_eq!(p.rect("a").0, 10.0);
    assert_eq!(p.rect("a").2, 390.0);
    assert_eq!(p.rect("b").0, 40.0);
    assert_eq!(p.rect("c").0, 10.0);
}

#[test]
fn fixed_tables_ignore_their_content() {
    let p = Page::new("<div style='width:200px'><table id=t style='table-layout:fixed;width:100%;border-spacing:0;white-space:nowrap'><tr><td id=a style='width:40%;padding:0'>a<td id=b style='padding:0'>content that is far too long for this column<td style='width:50px;padding:0'>c</table></div>");
    assert_eq!(p.rect("t").2, 200.0);
    assert_eq!(p.rect("a").2, 80.0);
    assert_eq!(p.rect("b").2, 70.0);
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
fn blocks_inside_padded_inlines() {
    let p = Page::new("<div style='font-size:16px;line-height:20px'><a style='padding:4px 10px'><div id=a style='height:30px'></div></a><div id=b style='height:5px'></div></div>");
    // The edges of the link make a line above and below.
    assert_eq!(p.rect("a"), (0.0, 20.0, 400.0, 30.0));
    assert_eq!(p.rect("b"), (0.0, 70.0, 400.0, 5.0));
}

#[test]
fn margins_collapse_through_inlines() {
    let p = Page::new(
        "<div id=a><a> <i><p id=b style='margin:10px 0 20px;height:5px'></p></i></a></div><div id=c><b><div id=d><p id=e style='margin:30px 0;height:5px'></p></div></b></div>
         <div id=f>x<b><p id=g style='margin:7px 0 9px;height:5px'></p></b>y</div>",
    );
    assert_eq!((p.rect("a"), p.rect("b")), ((0.0, 10.0, 400.0, 5.0), (0.0, 10.0, 400.0, 5.0)));
    assert_eq!((p.rect("c"), p.rect("d"), p.rect("e")), ((0.0, 45.0, 400.0, 5.0), (0.0, 45.0, 400.0, 5.0), (0.0, 45.0, 400.0, 5.0)));
    assert_eq!((p.rect("f"), p.rect("g")), ((0.0, 80.0, 400.0, 61.0), (0.0, 107.0, 400.0, 5.0)));
}

#[test]
fn pictures_fill_grid_tracks() {
    for (style, h, below) in [("width:100%;height:100%;min-height:0", 150.0, 185.0), ("width:100%;min-height:0", 210.0, 185.0), ("width:100%;height:100%", 210.0, 245.0)] {
        let p = Page::new(&format!("<div style='width:140px;height:220px;display:grid;grid-template-rows:auto 1fr auto;gap:5px'><i style='height:30px'></i><canvas id=c width=160 height=240 style='{style}'></canvas><i id=p style='height:30px'></i></div>"));
        assert_eq!((p.rect("c").3, p.rect("p").1), (h, below + 5.0), "{style}");
    }
}

#[test]
fn pages_break_where_asked() {
    let p = Page::new(
        "<style>i{display:block;height:20px;margin:10px 0}</style><section style='break-before:page'><i></i></section>
         <section><h1 style='break-before:page;margin:30px 0 0;height:10px;break-after:avoid;font-size:10px'></h1><i style='break-after:always'></i></section>
         <section><i style='break-inside:avoid'></i><div style='columns:2'><i style='break-before:page'></i></div><i style='float:left;break-before:page'></i><b style='break-after:page'>x</b></section>",
    );
    let (_, size, breaks) = p.engine.borrow().paint_whole(&p.doc, &p.styles, &(), &PaintOptions::default());
    assert_eq!(size.0, 400.0);
    // The heading is at 60, below its margin.
    assert_eq!(breaks.forced, [30.0, 110.0]);
    assert_eq!(breaks.whole, [(60.0, 100.0), (110.0, 130.0)]);
}

#[test]
fn columns_and_what_spans_them() {
    let check = |open: &str, close: &str| {
        let p = Page::new(&format!(
            "<style>i{{display:block;height:20px}}</style><div id=c style='columns:2;column-gap:20px;position:relative;left:7px;padding-top:3px'><i id=a></i>{open}<i id=b></i><h1 id=h style='column-span:all;margin:5px 0;height:10px'></h1><i id=d></i><i id=e></i>{close}<i id=f></i></div>"
        ));
        assert_eq!((p.rect("a"), p.rect("b")), ((7.0, 3.0, 190.0, 20.0), (217.0, 3.0, 190.0, 20.0)));
        assert_eq!(p.rect("h"), (7.0, 28.0, 400.0, 10.0));
        assert_eq!((p.rect("d"), p.rect("e"), p.rect("f")), ((7.0, 43.0, 190.0, 20.0), (7.0, 63.0, 190.0, 20.0), (217.0, 43.0, 190.0, 20.0)));
        assert_eq!(p.rect("c"), (7.0, 0.0, 400.0, 83.0));
        p
    };
    check("", "");
    // Also from inside of plain blocks.
    let p = check("<section id=s><div id=t>", "</div></section>");
    assert_eq!((p.rect("s"), p.rect("t")), ((7.0, 3.0, 400.0, 80.0), (7.0, 3.0, 400.0, 80.0)));
}

#[test]
fn cards_flip() {
    let html = |turn: &str| {
        format!(
            "<style>.s div{{position:absolute;inset:0;backface-visibility:hidden}}</style><div style='perspective:500px;width:100px;height:100px'>
             <div class=s style='position:relative;height:100px;transform-style:preserve-3d;transform:{turn}'><div id=front></div><div id=back style='transform:rotateY(180deg)'></div></div></div>"
        )
    };
    assert_eq!(Page::new(&html("none")).hit(30.0, 30.0), "front");
    assert_eq!(Page::new(&html("rotateY(180deg)")).hit(30.0, 30.0), "back");
    assert_eq!(Page::new(&html("rotateY(60deg)")).hit(50.0, 30.0), "front");
    let p = Page::new("<div id=a style='width:100px;height:100px;transform:perspective(200px) translateZ(100px)'></div>");
    assert_eq!(p.rect("a"), (-50.0, -50.0, 200.0, 200.0));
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
    assert_eq!(p.engine.borrow().scroll_range(&p.doc, s, true), ((0.0, 0.0), (0.0, 420.0)));
    // The scrollbar is on top of the sticky header.
    let hit = p.engine.borrow().hit_test(&p.doc, &p.styles, 396.0, 5.0).unwrap();
    assert_eq!(hit.node, s);
    assert!(hit.scrollbar.is_some_and(|b| b.vertical));
    p.doc.set_scroll(s, 0.0, 0.0);
    let at = p.engine.borrow().reveal(&p.doc, p.id("x"), Rect::new(0.0, 300.0, 10.0, 20.0), None);
    assert_eq!(at, [(s, 0.0, 220.0)]);
}

#[test]
fn smallest_sizes() {
    let p = Page::new(
        "<div style='display:flex;white-space:pre'><span id=a>ab </span><span id=b style='white-space:pre-wrap'>ab  </span><span id=c style='white-space:normal'>ab </span></div>
        <div style='display:grid;grid-template-columns:1fr 1fr;width:200px'><canvas id=d width=300 height=30 style='max-width:100%'></canvas><div id=e style='display:flex;flex-direction:column'><canvas width=300 height=30 style='width:100%'></canvas></div></div>",
    );
    let c = p.rect("c").2 / 2.0;
    assert_eq!(["a", "b"].map(|i| (p.rect(i).2 / c).round()), [3.0, 4.0]);
    assert_eq!(["d", "e"].map(|i| p.rect(i).2), [100.0, 100.0]);
    let p = Page::new("<div style='display:flex;width:80px'><div id=a><input style='width:100%'></div><b style='flex:none;width:20px'></b></div>");
    assert_eq!(p.rect("a").2, 60.0);
}

#[test]
fn empty_markers() {
    let p = Page::new("<style>li::marker{content:''}</style><ul style='margin:0'><li id=a>x");
    assert_eq!(p.rect("a").3, 20.0);
}

#[test]
fn items_with_content_keywords_as_limits() {
    let p = Page::new(
        "<style>.f{display:flex;width:100px} .f *{word-break:break-word} b{flex:none;width:90px}</style>
        <div class=f><b></b><div id=a style='display:flex'><i id=b style='min-width:max-content;padding:0 3px'><span>hello world foo</span></i></div></div>
        <div class=f><div id=c style='max-width:min-content;word-break:normal'>hello world</div></div><div style='width:max-content'><span id=d>hello</span></div>",
    );
    let letter = p.rect("d").2 / 5.0;
    let chars = |id| ((p.rect(id).2 - 6.0) / letter).round();
    assert_eq!([chars("a"), chars("b")], [15.0, 15.0]);
    assert_eq!((p.rect("c").2 / letter).round(), 5.0);
}

#[test]
fn clipped_and_isolated() {
    let p = Page::new(
        "<body style='margin:0;background:#fff'><div style='position:absolute;top:0;width:20px;height:20px;background:#000;clip:rect(5px,20px,20px,0)'></div>
        <div style='position:absolute;top:0;left:20px;width:20px;height:20px;background:#000;clip:rect(1px 1px 1px 1px)'></div><div style='width:9px;height:9px;margin:30px 0;background:#000;clip:rect(0,0,0,0)'></div>
        <div style='position:absolute;left:40px;top:0;width:20px;height:20px;isolation:isolate'><p style='margin:0;height:20px;background:#fff;mix-blend-mode:difference'></p></div>",
    );
    let at = |c: &nw_gfx::Canvas, x: u32, y: u32| c.data[(y * c.w + x) as usize] & 0xffffff;
    let c = p.draw(&Default::default());
    assert_eq!([at(&c, 10, 2), at(&c, 10, 10), at(&c, 30, 10), at(&c, 4, 34), at(&c, 50, 10)], [0xffffff, 0, 0xffffff, 0, 0xffffff]);
}

#[test]
fn svg_filters_on_boxes() {
    let p = Page::new(
        "<body style='margin:0;background:#fff'><svg width=0 height=0 style='position:absolute'><filter id=f color-interpolation-filters=sRGB><feColorMatrix values='0 0 0 0 0 0 0 0 0 1 0 0 0 0 0 0 0 0 1 0'/></filter></svg>
        <div style='width:20px;height:20px;background:#f00;filter:url(#f)'></div><svg style='display:block' width=20 height=20><g filter='url(#f)'><rect width=20 height=20 /></g></svg>",
    );
    let c = p.draw(&Default::default());
    assert_eq!([10, 30].map(|y| c.data[y * c.w as usize + 10] & 0xffffff), [0x00ff00; 2]);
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

const PROPS: &[(&str, &[&str])] = &[
    ("display", &["block", "inline", "inline-block", "flex", "inline-flex", "grid", "inline-grid", "table", "inline-table", "table-row", "table-cell", "table-caption", "list-item", "contents", "none", "flow-root"]),
    ("position", &["static", "relative", "absolute", "fixed", "sticky"]),
    ("float", &["left", "right", "none"]),
    ("clear", &["both", "left"]),
    ("width", &["0", "10px", "50%", "auto", "max-content", "min-content", "fit-content", "1e9px", "calc(100% - 500px)"]),
    ("height", &["0", "20px", "50%", "100%", "auto", "min-content"]),
    ("min-width", &["0", "80%", "min-content"]),
    ("max-width", &["0", "30px", "none"]),
    ("margin", &["-20px", "auto", "10%", "5px"]),
    ("padding", &["10%", "3px", "0"]),
    ("border", &["3px double red", "1px solid", "thick groove", "0"]),
    ("border-radius", &["50%", "9999px", "4px 0 8px"]),
    ("overflow", &["hidden", "auto", "scroll", "clip"]),
    ("white-space", &["pre", "nowrap", "pre-wrap", "break-spaces"]),
    ("word-break", &["break-all", "keep-all"]),
    ("text-align", &["justify", "center", "end"]),
    ("direction", &["rtl", "ltr"]),
    ("flex", &["1", "none", "0 0 50%"]),
    ("flex-wrap", &["wrap", "wrap-reverse"]),
    ("align-items", &["baseline", "center", "stretch"]),
    ("grid-template-columns", &["1fr 2fr", "repeat(auto-fill, minmax(0, 1fr))", "repeat(auto-fit, 10px)", "auto min-content"]),
    ("grid-column", &["span 3", "2 / -1", "-5"]),
    ("columns", &["3", "20px", "2 50px"]),
    ("column-span", &["all"]),
    ("line-height", &["0", "3", "1px"]),
    ("font-size", &["0", "1px", "40px"]),
    ("letter-spacing", &["-5px", "2px"]),
    ("transform", &["rotate(30deg)", "scale(0)", "translate(50%, 1e6px)", "matrix(1,1,1,1,0,0)"]),
    ("transform", &["rotateY(180deg)", "perspective(50px) rotateX(80deg) translateZ(30px)"]),
    ("transform-style", &["preserve-3d"]),
    ("perspective", &["100px"]),
    ("backface-visibility", &["hidden"]),
    ("opacity", &["0", "0.5"]),
    ("filter", &["blur(3px)", "drop-shadow(0 0 2px red)"]),
    ("clip-path", &["circle(10px)", "inset(60%)"]),
    ("background", &["linear-gradient(red, blue)", "radial-gradient(red 0, blue 0) 0 0/0 0", "conic-gradient(red, blue)", "red"]),
    ("box-shadow", &["0 0 10px red", "inset 0 0 1e4px blue"]),
    ("aspect-ratio", &["1", "16/9", "0/1"]),
    ("vertical-align", &["middle", "top", "-10px", "super"]),
    ("text-overflow", &["ellipsis"]),
    ("-webkit-line-clamp", &["1", "2"]),
    ("border-collapse", &["collapse"]),
    ("table-layout", &["fixed"]),
    ("z-index", &["-1", "5"]),
    ("inset", &["0", "auto 0 0 auto", "50%"]),
    ("text-indent", &["50px", "-20%"]),
    ("tab-size", &["0", "4"]),
];

fn seeded(default: u64) -> impl FnMut(usize) -> usize {
    let mut seed = std::env::var("SEED").map_or(default, |s| s.parse::<u64>().expect("a number"));
    move |n| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) as usize % n
    }
}

/// Everything a script or the painter can see.
fn snapshot(p: &Page) -> (Vec<String>, Vec<u32>) {
    let e = p.engine.borrow();
    let pixels = p.draw(&PaintOptions::default()).data.to_vec();
    let rects = p.doc.descendants(p.doc.root()).map(|n| format!("{:?} {:?}", e.client_rects(&p.doc, n), e.scroll_size(&p.doc, n))).collect();
    (rects, pixels)
}

/// What is left out because it is out of view makes no difference.
fn check_culling(p: &mut Page) {
    let root = p.doc.document_element().unwrap();
    p.doc.set_scroll(root, 0.0, 0.0);
    let opts = PaintOptions { scrollbars: false, ..Default::default() };
    let (part, e) = (p.draw(&opts), p.engine.borrow());
    let whole = e.paint_whole(&p.doc, &p.styles, &(), &opts).0;
    let mut c = Canvas::new(p.media.width as u32, p.media.height as u32);
    render(&whole, &mut c, 1.0, None);
    assert!(part.data == c.data, "culling");
}

#[test]
fn incremental_updates_match_a_fresh_layout() {
    let mut html = String::from("<style>.f{float:left;width:30px;height:25px;background:red}.x{display:flex;gap:4px}.x>*{flex:1}.g{display:grid;grid-template-columns:1fr 2fr}.t{display:table}.t>*{display:table-cell}.a{position:absolute;right:0;top:2px}.r{position:relative}.b{font-weight:bold;padding:3px}.i{display:inline-block;margin:4px}.n{display:none}.w{width:120px}.o{overflow:auto;height:30px}
        .c{counter-increment:k}.q::before{content:counter(k) open-quote}.z{border-collapse:collapse;border:3px solid}.h{color:red}.e{border:inherit;width:inherit;--v:3px}.e>*{margin:var(--v)}:checked{color:blue}
        .l::first-letter{color:green;font-size:24px}.u::first-letter{float:left;padding:2px}.k::first-line{text-transform:uppercase;letter-spacing:2px;color:gray}</style><div id=root>");
    for i in 0..12 {
        html += &format!("<div class='{}'><p>para {i} with <b>some</b> text</p><span>one <i>two</i></span><div>nested<div>deeper</div></div></div>", ["", "x", "g", "t"][i % 4]);
    }
    html += "<ol><li>one<li>two<ul><li>three</ul></ol><select><option>a<option>bb<option>ccc</select><select multiple><option>a<option>b</select>
        <input type=checkbox><input type=radio name=r><input type=radio name=r><input value=text><table class=z><tr><td>a<td>b<tr><td>c<td>d</table>";
    let mut p = Page::new(&(html + "</div>"));
    let mut rnd = seeded(7);
    let classes = ["f", "x", "g", "t", "a", "r", "b", "i", "n", "w", "o", "", "c", "q", "z", "h", "e", "l", "u", "k"];
    for step in 0..150 {
        let root = p.id("root");
        let all: Vec<NodeId> = p.doc.descendants(root).collect();
        let n = all[rnd(all.len())];
        let what = match rnd(7) {
            6 => {
                let e: Vec<NodeId> = all.iter().copied().filter(|&n| p.doc.element(n).is_some_and(|e| e.is("input") || e.is("option") || e.is("select"))).collect();
                let Some(&n) = e.get(rnd(e.len().max(1))) else { continue };
                if p.doc.element(n).unwrap().is("select") || p.doc.attr(n, "type").is_none() {
                    p.doc.set_value(n, ["", "a", "bb"][rnd(3)]);
                    "value".into()
                } else {
                    p.doc.set_checked_exclusive(n, rnd(2) == 0);
                    "checked".into()
                }
            }
            0 | 1 if p.doc.element(n).is_some() => {
                let c = format!("{} {}", classes[rnd(classes.len())], classes[rnd(classes.len())]);
                p.doc.set_attribute(n, "class", &c);
                format!("class {c}")
            }
            5 if p.doc.element(n).is_some() => {
                let (k, v) = PROPS[rnd(PROPS.len())];
                let s = format!("{k}:{};{}", v[rnd(v.len())], p.doc.attr(n, "style").unwrap_or(""));
                p.doc.set_attribute(n, "style", &s);
                format!("style {s}")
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
        let page = p.doc.document_element().unwrap();
        p.doc.set_scroll(page, 0.0, rnd(400) as f32);
        p.update();
        let got = snapshot(&p);
        let engine = std::mem::replace(&mut p.engine, RefCell::new(LayoutEngine::new(FONTS.with(|f| f.clone()))));
        let styles = std::mem::replace(&mut p.styles, StyleEngine::new());
        p.styles.set_font_metrics(p.engine.borrow().metrics());
        p.update();
        let want = snapshot(&p);
        assert_eq!(got.0, want.0, "step {step}: {what}");
        assert!(got.1 == want.1, "step {step}: {what}: pixels");
        check_culling(&mut p);
        (p.engine, p.styles) = (engine, styles);
        p.update();
    }
}

#[test]
fn first_letter_and_line() {
    let css = "<style>*{font:20px/20px monospace}#a::first-letter{float:left;font-size:40px;line-height:40px}#b::first-line{text-transform:uppercase;letter-spacing:4px}</style>";
    let w = Page::new(&format!("{css}<span id=x>x</span>")).rect("x").2;
    let p = Page::new(&format!("{css}<p id=a style='margin:0;height:40px'> \u{201c}Once <b>upon</b></p><p id=b style='margin:0;width:{}px'>stra\u{df}e one two</p>", 15.0 * w));
    let e = p.engine.borrow();
    let near = |a: f32, b: f32| assert!((a - b).abs() < 0.1, "{a} is not {b}");
    // The space, the quote and the O are in the float, the other letters beside it.
    let t = p.text("a");
    near(e.caret_rect(&p.doc, (t, 2)).unwrap().x, 2.0 * w);
    near(e.caret_rect(&p.doc, (t, 3)).unwrap().x, 4.0 * w);
    near(e.caret_rect(&p.doc, (t, 4)).unwrap().x, 5.0 * w);
    let rects = e.range_rects(&p.doc, &TextRange { start: (t, 1), end: (t, 5) });
    assert_eq!(rects.len(), 2);
    near(rects[1].w, 2.0 * w);
    assert_eq!(e.position_at(&p.doc, &p.styles, 2.1 * w, 5.0, None), Some((t, 2)));
    assert_eq!(e.position_at(&p.doc, &p.styles, 5.1 * w, 5.0, None), Some((t, 4)));
    // The first line is STRASSE ONE, one byte longer than its text in lower case.
    let t = p.text("b");
    let c = |at| e.caret_rect(&p.doc, (t, at)).unwrap();
    near(c(5).x, 6.0 * (w + 4.0));
    assert_eq!(c(9).y, c(0).y);
    assert_eq!(c(11).y, c(0).y + 20.0);
    near(c(12).x, w);

    // Widths from the content know which line is the first.
    let css = "<style>*{font:20px/20px monospace}p{width:max-content}p::first-line{letter-spacing:4px}.m{width:min-content}</style>";
    let p = Page::new(&format!("{css}<p id=a>one two<p id=b>one<br>second one<p id=c class=m>aa bbbbb<p id=d class=m>bbbbb aa"));
    let width = |id| p.rect(id).2;
    near(width("a"), 7.0 * (w + 4.0));
    near(width("b"), 10.0 * w);
    near(width("c"), 5.0 * w);
    near(width("d"), 5.0 * (w + 4.0));
}

#[test]
fn highlights() {
    let p = Page::new("<p id=a style='margin:0'>some <b>text</b> here</p>");
    let ends = |id: &str| p.doc.descendants(p.id(id)).filter(|n| p.doc.text(*n).is_some()).collect::<Vec<_>>();
    let t = ends("a");
    let (yellow, green) = (Color::rgb(255, 255, 0), Color::rgb(0, 200, 0));
    let range = |start, end| TextRange { start, end };
    let opts = PaintOptions { highlights: vec![(range((t[0], 2), (t[2], 3)), Mark::Colors(None, yellow)), (range((t[1], 0), (t[1], 2)), Mark::Colors(Some(green), Color::BLACK))], ..Default::default() };
    let c = p.draw(&opts);
    let w = p.rect("a").2 / 400.0 * 9.6;
    // At the top of the line there is only background.
    let at = |i: f32| c.data[400 + (i * w) as usize];
    let rgb = |c: Color| u32::from_le_bytes([c.r, c.g, c.b, 255]);
    assert_eq!([0.5, 1.9, 2.5, 4.5, 5.5, 6.5, 7.5, 11.5, 13.5].map(at), [Color::WHITE, Color::WHITE, yellow, yellow, Color::BLACK, Color::BLACK, yellow, yellow, Color::WHITE].map(rgb));
    assert!(c.data.contains(&rgb(green)) || c.data.iter().any(|p| p.to_le_bytes()[1] > 90 && p.to_le_bytes()[0] == 0));
    // Nothing is left of the text's own color.
    let all = PaintOptions { highlights: vec![(range((t[0], 0), (t[2], 5)), Mark::Colors(Some(Color::WHITE), Color::WHITE))], ..Default::default() };
    assert!(p.draw(&all).data.iter().all(|&p| p == rgb(Color::WHITE)));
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

/// Odd combinations of styles and contents must not panic or hang, only look odd.
#[test]
fn random_styles_do_not_panic() {
    let props = PROPS;
    let tags = ["div", "span", "p", "b", "table", "tr", "td", "ul", "li", "input", "textarea", "select", "button", "img", "svg", "fieldset", "legend", "br", "progress", "details", "summary", "ol", "caption", "col"];
    let texts = ["", " ", "word", "two words", "\n", "a\tb\n c", "שלום abc", "日本語テキスト", "👨‍👩‍👧 e\u{301}", "soft\u{ad}hyphen", "averyveryverylongword"];
    let mut rnd = seeded(7);
    for _ in 0..120 {
        let mut doc = Document::parse_html("<!doctype html><body>");
        let mut all = vec![doc.body().unwrap()];
        for _ in 0..25 {
            let e = doc.create_element(tags[rnd(tags.len())]);
            let style: String = (0..rnd(6))
                .map(|_| {
                    let (p, v) = props[rnd(props.len())];
                    format!("{p}:{};", v[rnd(v.len())])
                })
                .collect();
            doc.set_attribute(e, "style", &style);
            for a in ["alt", "value", "placeholder", "src"] {
                doc.set_attribute(e, a, texts[rnd(texts.len())]);
            }
            let t = doc.create_text(texts[rnd(texts.len())]);
            doc.append(e, t);
            let parent = all[rnd(all.len())];
            doc.append(parent, e);
            all.push(e);
        }
        let mut p = Page::of(doc);
        for _ in 0..3 {
            p.draw(&PaintOptions::default());
            let (x, y) = (rnd(400) as f32, rnd(300) as f32);
            let e = p.engine.borrow();
            e.hit_test(&p.doc, &p.styles, x, y);
            e.position_at(&p.doc, &p.styles, x, y, None);
            for &n in &all {
                e.bounding_rect(&p.doc, n);
                e.offset_box(&p.doc, n);
            }
            drop(e);
            let n = all[rnd(all.len())];
            p.doc.set_attribute(n, "style", &format!("{}:{}", props[rnd(props.len())].0, props[rnd(9)].1[0]));
            p.update();
        }
    }
}

#[test]
fn grid_items_with_auto_margins_fit_their_area() {
    let text = "some words ".repeat(20);
    let p = Page::new(&format!("<div style='display:grid;grid-template-columns:repeat(2,1fr)'><i>x</i><div id=a style='margin:0 auto;display:grid;grid-template-columns:repeat(2,1fr)'><p>{text}<p>{text}</div><i>x</i><div id=b style='margin:0 auto'>{text}</div><i>x</i><div id=c style='margin:0 auto;display:flex'><p>{text}<p>{text}</div></div>"));
    assert_eq!([p.rect("a").2, p.rect("b").2, p.rect("c").2], [200.0; 3]);
}

#[test]
fn flex_items_are_no_wider_than_their_column() {
    let text = "some words ".repeat(40);
    let boxes = ["flex", "grid"].map(|d| format!("<div id={d} style='display:{d}'><p>{text}</p></div>")).concat();
    let p = Page::new(&format!("<div style='display:flex;flex-direction:column;align-items:center;width:300px'>{boxes}<div id=c style='display:flex'>x</div></div>"));
    assert_eq!([p.rect("flex").2, p.rect("grid").2], [300.0; 2]);
    assert!(p.rect("c").2 < 30.0);
}

#[test]
fn masks_apply_to_backdrop_filters() {
    let p = Page::new("<body style='margin:0'><div style='position:absolute;inset:0;background:#fff'></div><div style='position:absolute;width:100px;height:100px;backdrop-filter:invert(1);mask-image:linear-gradient(#000 50%,transparent 50%)'></div>");
    let c = p.draw(&PaintOptions::default());
    let at = |x: u32, y: u32| c.data[(y * c.w + x) as usize] & 0xffffff;
    assert_eq!([at(10, 10), at(10, 90), at(110, 10)], [0, 0xffffff, 0xffffff]);
    let p = Page::new("<body style='margin:0;background:#fff'><div style='height:50px;background:#000'></div><div style='position:absolute;top:50px;width:100px;height:50px;backdrop-filter:blur(8px)'></div>");
    let c = p.draw(&PaintOptions::default());
    assert_eq!(c.data[(51 * c.w + 50) as usize] & 0xffffff, 0xffffff, "only what is behind the element");
}

#[test]
fn svg_parts_of_other_files() {
    struct Sprites;
    impl nw_layout::Resources for Sprites {
        fn image(&self, url: &str) -> Option<nw_layout::Picture> {
            let file = r##"<svg xmlns="http://www.w3.org/2000/svg" id="all" viewBox="0 0 20 20"><defs><linearGradient id="g"><stop stop-color="lime"/></linearGradient></defs>
                <symbol id="a" viewBox="0 0 2 2"><path fill="var(--c, #00f)" d="M0 0h2v2H0z"/></symbol><rect id="b" width="20" height="20" fill="url(#g)"/><g id="c"><use href="#a"/></g></svg>"##;
            (url == "s.svg").then(|| nw_layout::Picture::Svg(std::sync::Arc::new(nw_gfx::Svg::parse(file.as_bytes()).unwrap())))
        }
    }
    let uses = ["s.svg#a", "s.svg#b", "s.svg#c", "s.svg", "s.svg#none", "none.svg#a", "#s.svg"].map(|u| format!("<svg width=20 height=20><use href='{u}'/></svg>")).concat();
    let p = Page::new(&format!("<style>svg{{display:block;float:left}}</style>{uses}<svg width=20 height=20 style='--c:red'><use href='s.svg#a'/></svg>"));
    let c = p.draw_with(&Sprites, &PaintOptions::default());
    let colors: Vec<_> = (0..8).map(|i| c.data[(10 * c.w + i * 20 + 10) as usize] & 0xffffff).collect();
    let blank = c.data[(200 * c.w + 200) as usize] & 0xffffff;
    // Pixels are BGR.
    assert_eq!(colors, [0xff0000, 0x00ff00, 0xff0000, 0xff0000, blank, blank, blank, 0x0000ff]);
}

#[test]
fn pictures_limited_in_percent_do_not_hold_columns_open() {
    let img = "<img width=300 height=30 style='max-width:100%;height:auto'>";
    let p = Page::new(&format!(
        "<style>.g{{display:grid;grid-template-columns:1fr 1fr;width:200px}} .f{{display:flex;width:200px}}</style>
        <div class=g><i></i><div id=a>{img}</div></div><div class=g><i></i>{}</div>
        <div class=f><b style='flex:0 0 100px'></b><div id=c>{img}</div></div><div style='width:max-content'><div id=d>{img}</div></div>",
        img.replace("<img", "<img id=b"),
    ));
    assert_eq!([p.rect("a").2, p.rect("b").2, p.rect("c").2, p.rect("d").2], [100.0, 100.0, 100.0, 300.0]);
    let id = |i: &str| img.replace("<img", &format!("<img id={i}"));
    let p = Page::new(&format!(
        "<div style='display:grid;grid-template-columns:1fr 1fr;width:200px'><div id=a style='display:grid;grid-template-columns:repeat(4,1fr)'>{}</div></div>
        <div style='display:grid;grid-template-columns:1fr 1fr;width:800px'>{}</div><div style='display:grid;width:200px'>{}</div>",
        id("b").replace("style='", "style='grid-column:1/4;"), id("c"), id("d"),
    ));
    assert_eq!([p.rect("a").2, p.rect("b").2, p.rect("c").2, p.rect("d").2], [100.0, 75.0, 300.0, 200.0]);
}

#[test]
fn wrapping_flex_boxes_with_max_width_shrink() {
    let items = "<b style='width:50px'>x</b>".repeat(9);
    let p = Page::new(&format!("<div style='display:flex;width:300px'><i style='flex:none;width:100px'></i><div id=a style='width:100%;max-width:350px;display:flex;flex-wrap:wrap'>{items}</div></div>"));
    assert_eq!(p.rect("a").2, 200.0);
}

#[test]
fn wrapped_inline_boxes_share_their_pictures() {
    let p = Page::new("<body style='background:#fff'><div style='width:60px'><span id=s style='color:transparent;background:linear-gradient(#000,#000) left/4px 4px no-repeat,linear-gradient(#000,#000) right/4px 4px no-repeat'>aaaa bbbb cccc</span></div>");
    let c = p.draw(&PaintOptions::default());
    let dark = |y: u32| (0..100).filter(|x| (y * 20..y * 20 + 20).any(|y| c.data[(y * c.w + x) as usize] & 0xffffff == 0)).collect::<Vec<_>>();
    assert_eq!(dark(0), [0, 1, 2, 3]);
    assert!(dark(1).is_empty());
    assert!(dark(2).len() == 4 && dark(2)[0] > 20);
}

#[test]
fn hidden_text_counts_for_scrolling() {
    let long = "This is a long text here and more and more";
    let p = Page::new(&format!(
        "<style>div {{ width: 50px; overflow: hidden }}</style>
         <div id=a style='text-overflow:ellipsis;white-space:nowrap'><span id=b>{long}</span></div>
         <div id=c style='white-space:nowrap'><span id=d>{long}</span></div>
         <div id=e style='display:-webkit-box;-webkit-box-orient:vertical;-webkit-line-clamp:2'>{long}</div>
         <div id=f>{long}</div>"
    ));
    let size = |i: &str| p.engine.borrow().scroll_size(&p.doc, p.id(i));
    assert_eq!((size("a"), p.rect("b").2), (size("c"), p.rect("d").2));
    assert_eq!(size("e"), size("f"));
    assert!(p.rect("e").3 < p.rect("f").3 / 2.0);
}

#[test]
fn flex_items_with_sizes_of_their_own() {
    let p = Page::new(
        "<div style='display:flex;align-items:start'><canvas id=a width=20 height=20 style='width:30px;max-height:10px'></canvas><canvas id=b width=20 height=20 style='max-width:10px;height:30px'></canvas></div>
         <div style='display:flex;width:50px'><div id=c style='display:table;width:10px;max-width:10px'><i style='display:block;width:100px'></i></div></div>",
    );
    assert_eq!(["a", "b"].map(|i| (p.rect(i).2, p.rect(i).3)), [(30.0, 10.0), (10.0, 30.0)]);
    assert_eq!(p.rect("c").2, 100.0);
}

#[test]
fn controls_fill_the_space_between_insets() {
    let p = Page::new(
        "<style>div { position: relative; width: 200px; height: 100px } div > * { position: absolute; inset: 0; margin: 0; box-sizing: border-box }</style>
         <div><button id=a>x</button></div><div><input id=b></div><div><select id=c><option>x</select></div><div><textarea id=d></textarea></div><div><progress id=e></progress></div>",
    );
    assert_eq!(["a", "b", "c", "d"].map(|i| (p.rect(i).2, p.rect(i).3)), [(200.0, 100.0); 4]);
    assert_eq!((p.rect("e").2, p.rect("e").3), (160.0, 16.0));
}

#[test]
fn positioned_in_wrapped_inline_boxes() {
    let p = Page::new("<div style='width:60px;font-size:10px'><i style='display:inline-block;width:40px'></i><span style='position:relative'><i style='display:inline-block;width:20px'></i><br><i style='display:inline-block;width:30px'></i><b id=a style='position:absolute;left:100%;width:5px'></b><b id=b style='position:absolute;left:0;width:5px'></b></span></div>");
    assert_eq!((p.rect("a").0, p.rect("b").0), (40.0, 40.0));
}

#[test]
fn pictures_with_a_ratio_in_flex_boxes() {
    let p = Page::new(
        "<style>div{display:flex;width:100px} .c{flex-direction:column;width:auto;float:left;height:1px} canvas{flex:0 0 10px}</style>
        <div><canvas id=a width=100 height=100 style='width:100%'></canvas></div><div><canvas id=b width=100 height=100 style='width:50%'></canvas></div>
        <div class=c><canvas id=c width=100 height=100 style='width:60px;max-width:30px;height:100px'></canvas></div>
        <div class=c style='align-items:start'><canvas id=d width=20 height=50 style='flex:0 0 0%;height:500px;width:40px'></canvas></div>",
    );
    assert_eq!(["a", "b", "c", "d"].map(|i| (p.rect(i).2, p.rect(i).3)), [(100.0, 100.0), (50.0, 50.0), (30.0, 30.0), (40.0, 100.0)]);
}

#[test]
fn letters_join_across_fonts() {
    let p = Page::new("<span id=a>\u{640}\u{628}</span> <span id=b>\u{640}<b style='font-weight:normal'>\u{628}</b></span>");
    assert_eq!(p.rect("a").2, p.rect("b").2);
}

#[test]
fn clips_end_inside_faded_inline_boxes() {
    let p = Page::new(
        "<p style='margin:0'><span style='opacity:.5'>x<b style='display:inline-block;overflow:hidden;width:10px;height:10px;text-indent:99px'>word</b></span><i id=t style='display:inline-block;width:20px;height:20px;background:red'></i></p>",
    );
    let c = p.draw(&PaintOptions::default());
    let r = p.rect("t");
    assert_eq!(c.pixel(r.0 as u32 + 10, r.1 as u32 + 10), Color::rgb(255, 0, 0));
}

/// Spaces at the end of a line are then narrower than nothing.
#[test]
fn hanging_spaces_with_negative_letter_spacing() {
    let p = Page::new("<p id=a style='white-space:pre-wrap;letter-spacing:-30px;width:50px;margin:0'>a b   \nc   </p>");
    assert_eq!(p.rect("a").2, 50.0);
}
