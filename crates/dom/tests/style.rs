//! Cascade, selectors, invalidation and at-rules, checked through computed values.

use nw_dom::properties::LonghandId;
use nw_dom::*;

struct Page {
    doc: Document,
    engine: StyleEngine,
    media: MediaContext,
}

impl Page {
    fn new(html: &str) -> Self {
        let mut p = Self { doc: Document::parse_html(html), engine: StyleEngine::new(), media: MediaContext::default() };
        p.update();
        p
    }
    /// `<!doctype html>` with a style sheet and a body.
    fn css(css: &str, body: &str) -> Self {
        Self::new(&format!("<!doctype html><style>{css}</style><body>{body}"))
    }
    fn update(&mut self) -> StyleUpdate {
        self.engine.update(&mut self.doc, &self.media)
    }
    fn find(&self, selector: &str) -> NodeId {
        let list = selector::parse_selector(selector).unwrap();
        self.doc.query_selector(self.doc.root(), &list).unwrap_or_else(|| panic!("no {selector}"))
    }
    fn get(&self, selector: &str, name: &str) -> String {
        get_property_value(self.engine.style_of(self.find(selector)).unwrap_or_else(|| panic!("{selector} has no style")), name)
    }
    fn pseudo(&self, selector: &str, which: PseudoElement, name: &str) -> Option<String> {
        self.engine.pseudo_style(self.find(selector), which).map(|s| get_property_value(&s, name))
    }
    /// A full restyle from scratch must agree with the incremental one.
    fn check_consistent(&mut self) {
        let mut fresh = StyleEngine::new();
        let html = self.doc.outer_html(self.doc.document_element().unwrap());
        fresh.update(&mut self.doc, &self.media);
        for n in self.doc.descendants(self.doc.root()) {
            let (a, b) = (self.engine.style_of(n), fresh.style_of(n));
            assert_eq!(a.is_some(), b.is_some(), "{n:?} in {html}");
            if let (Some(a), Some(b)) = (a, b) {
                for &id in LonghandId::ALL {
                    assert_eq!(a.get(id), b.get(id), "{} of {n:?} in {html}", id.name());
                }
                assert_eq!(a.vars.entries(), b.vars.entries());
            }
        }
    }
}

const RED: &str = "rgb(255, 0, 0)";
const GREEN: &str = "rgb(0, 128, 0)";
const BLUE: &str = "rgb(0, 0, 255)";
const BLACK: &str = "rgb(0, 0, 0)";

/// Each case colors `#t`; the expected color proves the cascade order.
#[test]
fn cascade_order() {
    let cases: &[(&str, &str, &str)] = &[
        // Specificity and order.
        ("#t { color: green } p.a { color: red } p { color: red }", "class=a", GREEN),
        (".a { color: red } .b { color: green }", "class='b a'", GREEN),
        ("p.a { color: green } .a { color: red }", "class=a", GREEN),
        (":where(#t.a) { color: red } p { color: green }", "class=a", GREEN),
        (":is(#t, .x) { color: green } p.a.a { color: red }", "class=a", GREEN),
        ("p:not(#z) { color: green } p.a { color: red }", "class=a", GREEN),
        // Importance.
        (".a { color: green !important } #t { color: red }", "class=a", GREEN),
        (".a { color: red }", "class=a style='color: green'", GREEN),
        (".a { color: green !important }", "class=a style='color: red'", GREEN),
        (".a { color: red !important }", "class=a style='color: green !important'", GREEN),
        // Layers.
        ("@layer a, b; @layer b { p { color: green } } @layer a { #t { color: red } }", "", GREEN),
        ("p { color: green } @layer a { #t { color: red } }", "", GREEN),
        ("@layer a, b; @layer a { p { color: green !important } } @layer b { p { color: red !important } }", "", GREEN),
        ("@layer a { p { color: green !important } } p { color: red !important }", "", GREEN),
        ("@layer a { p { color: green } @layer b { #t { color: red } } }", "", GREEN),
        ("@layer a.b { p { color: red } } @layer a { @layer c { p { color: green } } } @layer a.b { p { color: red } }", "", GREEN),
        // Wide keywords.
        ("body { color: green } p { color: red } #t { color: inherit }", "", GREEN),
        ("body { color: red } #t { color: initial }", "", BLACK),
        ("body { color: green } p { color: unset }", "", GREEN),
        ("body { color: green } p { color: revert }", "", GREEN),
        ("body { color: green } p { all: unset }", "", GREEN),
        ("@layer a { p { color: green } } @layer b { p { color: revert-layer } }", "", GREEN),
        ("@layer a { p { color: red } } p { color: green } p { color: revert-layer }", "", RED),
        // Variables.
        ("p { --c: green; color: var(--c) }", "", GREEN),
        ("body { --c: green } p { color: var(--c) }", "", GREEN),
        ("p { color: var(--nope, green) }", "", GREEN),
        ("body { color: green } p { color: red; color: var(--nope) }", "", GREEN),
        ("p { --a: var(--b); --b: var(--a); color: var(--a, green) }", "", GREEN),
        ("p { --a: var(--a, red); color: var(--a, green) }", "", GREEN),
        ("p { --a: 0 128 0; color: rgb(var(--a) / var(--o, 1)) }", "", GREEN),
        ("p { --c: red } p { --c: green } p { color: var(--c) }", "", GREEN),
        ("body { --c: green; --d: var(--c) } p { --c: red; color: var(--d) }", "", GREEN),
        ("p { --c: initial; color: var(--c, green) }", "", GREEN),
        // Conditions.
        ("@media (min-width: 9999px) { p { color: red } } @media screen { p { color: green } }", "", GREEN),
        ("@supports (display: grid) { p { color: green } } @supports (display: nope) { p { color: red } }", "", GREEN),
        ("@supports not selector(:nope) { p { color: green } }", "", GREEN),
        // Nesting.
        ("body { color: red; p { color: green } }", "", GREEN),
        (".a { &#t { color: green } & { color: red } }", "class=a", GREEN),
        ("p { @media screen { color: green } }", "", GREEN),
        ("p { .z & { color: red } &.a { color: green } color: red }", "class=a", GREEN),
        ("body { > p { color: green } }", "", GREEN),
        ("p { color: red; &:hover { color: blue } color: green }", "", GREEN),
        // Invalid parts are skipped.
        ("p { color: green; color: nope; colr: red }", "", GREEN),
        ("p, :nope(x) { color: red }", "", BLACK),
        ("p, ::-webkit-nope { color: green }", "", GREEN),
        ("p { color: green } } p { color: red }", "", GREEN),
        // Colors.
        ("p { color: color-mix(in srgb, green, green) }", "", "color(srgb 0 0.50196 0)"),
        ("p { color: light-dark(green, red) }", "", GREEN),
        ("p { color: hsl(120 100% 25.1%) }", "", GREEN),
    ];
    for (css, attrs, want) in cases {
        let p = Page::css(css, &format!("<p id=t {attrs}>x"));
        assert_eq!(p.get("#t", "color"), *want, "{css}");
    }
}

#[test]
fn computed_values() {
    let cases: &[(&str, &str, &str)] = &[
        ("font-size: 20px; margin: 1em", "margin-top", "20px"),
        ("font-size: 2em", "font-size", "32px"),
        ("font-size: larger", "font-size", "19.2px"),
        ("width: calc(50% + 2rem - 10px)", "width", "calc(50% + 22px)"),
        ("width: min(100px, 5vw)", "width", "64px"),
        ("width: clamp(1rem, 2vw + 1rem, 3rem)", "width", "41.6px"),
        ("line-height: 1.5", "line-height", "1.5"),
        ("line-height: 150%", "line-height", "24px"),
        ("border: solid", "border-top-width", "3px"),
        ("border-width: 5px", "border-top-width", "0px"),
        ("border: 1px solid", "border-left-color", RED),
        ("display: inline; float: left", "display", "block"),
        ("display: inline-flex; position: absolute", "display", "flex"),
        ("float: left; position: fixed", "float", "none"),
        ("overflow-x: hidden", "overflow-y", "auto"),
        ("font-weight: bolder", "font-weight", "700"),
        ("margin-inline-start: 3px", "margin-left", "3px"),
        ("direction: rtl; margin-inline-start: 3px", "margin-right", "3px"),
        ("writing-mode: vertical-rl; margin-block-start: 3px", "margin-right", "3px"),
        ("margin-left: 1px; margin-inline-start: 3px", "margin-left", "3px"),
        ("margin-inline-start: 3px; margin-left: 1px", "margin-left", "1px"),
        ("inset: 1px 2px", "inset", "1px 2px"),
        ("background: var(--none, blue)", "background-color", BLUE),
        ("--p: 1px 2px; padding: var(--p)", "padding-left", "2px"),
        ("--p: 1px 2px; padding: var(--p); padding-left: 9px", "padding-left", "9px"),
        ("--w: 2em; font-size: 20px; width: var(--w)", "width", "40px"),
        ("transform: translateX(10px) scale(2)", "transform", "matrix(2, 0, 0, 2, 10, 0)"),
        ("transition: opacity 1s, color 2s", "transition-duration", "1s, 2s"),
        ("color: #ff000080", "color", "rgba(255, 0, 0, 0.5)"),
        ("box-shadow: 0 1px 2px", "box-shadow", "rgb(255, 0, 0) 0px 1px 2px 0px"),
        ("grid-template-columns: repeat(2, minmax(0, 1fr))", "grid-template-columns", "repeat(2, minmax(0px, 1fr))"),
        ("font-family: \"A B\", Inter, sans-serif", "font-family", "\"A B\", Inter, sans-serif"),
        ("opacity: 150%", "opacity", "1"),
        ("grid: none / 10px 1fr", "grid-template-columns", "10px 1fr"),
        ("grid: auto-flow dense 10px / none", "grid", "auto-flow dense 10px / none"),
        ("grid: 10px / auto-flow", "grid", "10px / auto-flow"),
        ("grid-template-areas: \"a ...\"", "grid-template-areas", "\"a .\""),
        ("z-index: calc(1 + 2)", "z-index", "3"),
        // Math functions stop at zero, other negative values are invalid.
        ("padding-top: 1px; padding-top: calc(1em - 20px)", "padding-top", "0px"),
        ("padding-top: 1px; padding-top: -4px", "padding-top", "1px"),
        ("width: 1px; width: calc(1px - 5px)", "width", "0px"),
        ("flex-grow: 1; flex-grow: calc(1 - 2)", "flex-grow", "0"),
        ("font: italic 12px/2 serif", "font-style", "italic"),
        ("width: 10cqw", "width", "128px"),
        ("aspect-ratio: 16 / 9", "aspect-ratio", "16 / 9"),
        ("padding-top: env(safe-area-inset-top, 5px)", "padding-top", "0px"),
    ];
    let mut wrong = Vec::new();
    for (style, name, want) in cases {
        let p = Page::css("body { color: red }", &format!("<div id=t style='{style}'>x"));
        let got = p.get("#t", name);
        if got != *want {
            wrong.push(format!("{style}: {name} is {got}, not {want}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn user_agent_styles() {
    let p = Page::new(
        "<!doctype html><title>t</title><body><h1>a</h1><section><b id=b>x</b></section><ul><li>1<ul id=u2><li></ul></ul><pre>x</pre><code>c</code>
         <table border=1 cellpadding=4 width=50% align=center><tr><th>h<td bgcolor=ff0000 align=right>d</table>
         <input><input type=checkbox><input type=hidden id=h><button>b</button><a href=#>l</a><a id=n>n</a><img width=10 height=20 hidden>
         <svg fill=red width=5><path id=p stroke-width=2 /></svg><font color=blue size=5>f</font><dialog>d</dialog><p dir=rtl align=center>p</p>",
    );
    for (selector, name, want) in [
        ("h1", "font-size", "32px"),
        ("h1", "margin-top", "21.44px"),
        ("h1", "font-weight", "700"),
        ("title", "display", ""),
        ("#b", "font-weight", "700"),
        ("body", "margin-left", "8px"),
        ("ul", "padding-left", "40px"),
        ("#u2", "margin-top", "0px"),
        ("#u2", "list-style-type", "circle"),
        ("li", "display", "list-item"),
        ("pre", "font-size", "13px"),
        ("pre", "white-space", "pre"),
        ("table", "display", "table"),
        ("table", "margin-left", "auto"),
        ("table", "width", "50%"),
        ("table", "border-top-style", "outset"),
        ("th", "text-align", "center"),
        ("th", "vertical-align", "middle"),
        ("td", "padding-left", "4px"),
        ("td", "background-color", RED),
        ("td", "border-top-width", "1px"),
        ("input", "font-size", "13.3333px"),
        ("input", "border-top-width", "2px"),
        ("input[type=checkbox]", "width", "13px"),
        ("button", "text-align", "center"),
        ("a", "color", "rgb(0, 0, 238)"),
        ("a", "text-decoration-line", "underline"),
        ("#n", "color", BLACK),
        ("svg", "fill", RED),
        ("svg", "width", "5px"),
        ("#p", "stroke-width", "2px"),
        ("#p", "fill", RED),
        ("font", "color", BLUE),
        ("font", "font-size", "24px"),
        ("p", "direction", "rtl"),
        ("p", "text-align", "-webkit-center"),
    ] {
        if want.is_empty() {
            assert!(p.engine.style_of(p.find(selector)).is_none(), "{selector} is inside display: none");
            continue;
        }
        assert_eq!(p.get(selector, name), want, "{selector} {name}");
    }
    for hidden in ["head", "#h", "img", "dialog"] {
        assert_eq!(p.get(hidden, "display"), "none", "{hidden}");
    }
}

/// Selectors that must match exactly the elements with class `y`.
#[test]
fn selectors_match() {
    let body =
        "<main id=m><p class='a y1' title='Hello World' lang=en-US>1</p><p class='b y2'>2<i class=y3></i></p><p class='c y4' data-x=foo-bar>3</p>
        <form><input class=y5 required value=v placeholder=p><input class=y6 disabled placeholder=q><input type=checkbox checked class=y7>
        <fieldset disabled><legend><input class=y8></legend><button class=y9></button></fieldset></form></main>";
    let p = Page::css("", body);
    for (selector, want) in [
        ("p", "1 2 4"),
        ("p:first-child", "1"),
        ("p:last-of-type", "4"),
        ("p:nth-child(2n+1)", "1 4"),
        ("p:nth-child(1 of .b)", "2"),
        ("p:nth-last-of-type(-n+2)", "2 4"),
        ("p + p", "2 4"),
        (".a ~ .c", "4"),
        ("main > p > i", "3"),
        ("p:has(i)", "2"),
        ("p:has(+ .c)", "2"),
        ("p:not(.a, .b)", "4"),
        ("[title='hello world' i]", "1"),
        ("[title~=World]", "1"),
        ("[data-x|=foo]", "4"),
        ("[data-x^=foo][data-x$=bar][data-x*='o-b']", "4"),
        (":lang(en)", "1"),
        ("i:empty", "3"),
        ("input:required", "5"),
        ("input:disabled", "6"),
        ("button:disabled", "9"),
        ("input:enabled", "5 7 8"),
        (":checked", "7"),
        (":placeholder-shown", "6"),
        ("i:only-child", "3"),
        (":root main i", "3"),
        ("P.b", "2"),
        ("input:is([required], [checked])", "5 7"),
        ("input:read-write", "5 8"),
    ] {
        let list = selector::parse_selector(selector).unwrap();
        let found = p.doc.query_selector_all(p.doc.root(), &list);
        let names: Vec<&str> = found.iter().filter_map(|n| p.doc.element(*n)?.classes().iter().find_map(|c| c.strip_prefix('y'))).collect();
        assert_eq!(names.join(" "), want, "{selector}");
    }
    assert!(selector::parse_selector("p:nope").is_err());
    let i = p.find("i");
    let closest = p.doc.closest(i, &selector::parse_selector("main > *").unwrap());
    assert_eq!(closest, Some(p.find(".b")));
}

#[test]
fn pseudo_elements() {
    let mut p = Page::css(
        "p::before { content: 'x' attr(title); color: red } p.off::before { content: none } p::after { color: red }
         *, ::before { box-sizing: border-box } ::selection { background: green } li::marker { color: blue }
         input::placeholder { color: red } .s::-webkit-scrollbar { width: 5px } .s { overflow: auto }",
        "<p title=T>a<p class=off>b<ul><li>c</ul><input><div class=s></div><div class=n></div>",
    );
    use PseudoElement::*;
    assert_eq!(p.pseudo("p", Before, "content").as_deref(), Some("\"x\" \"T\""));
    assert_eq!(p.pseudo("p", Before, "box-sizing").as_deref(), Some("border-box"));
    assert_eq!(p.pseudo("p", After, "color"), None);
    assert_eq!(p.pseudo(".off", Before, "color"), None);
    assert_eq!(p.pseudo("li", Marker, "color").as_deref(), Some(BLUE));
    assert_eq!(p.pseudo("p", Marker, "color"), None);
    assert_eq!(p.pseudo("input", Placeholder, "color").as_deref(), Some(RED));
    assert_eq!(p.pseudo("p", Selection, "background-color").as_deref(), Some(GREEN));
    assert_eq!(p.pseudo(".s", Scrollbar, "width").as_deref(), Some("5px"));
    // Removing the class generates the box.
    let off = p.find(".off");
    p.doc.set_attribute(off, "class", "");
    assert_eq!(p.update().changed, [(off, Damage::Rebuild)]);
    assert!(p.engine.pseudo_style(off, Before).is_some());
}

#[test]
fn incremental_restyle() {
    let mut p = Page::css(
        ".on { color: red } .dark .t { color: blue } .t + .u { width: 1px } a:hover i { color: green } p:first-child { height: 1px }
         p:empty { width: 9px } main:has(.flag) .t { opacity: 0.5 } p:nth-last-child(2) { top: 1px } .e { font-size: 2em } b { box-sizing: inherit }
         [data-k=v] ~ p { left: 2px }",
        "<main><p class=t>1</p><p class=u>2<b>x</b></p><a><i>3</i></a></main><section><p class=t>4</p></section>",
    );
    assert!(p.update().changed.is_empty(), "nothing to do");
    assert!(!p.engine.needs_update(&p.doc));

    let main = p.find("main");
    let changed = |p: &mut Page| {
        let u = p.update();
        p.check_consistent();
        u.changed.iter().map(|(n, d)| (p.doc.element(*n).unwrap().local_name().to_string(), *d)).collect::<Vec<_>>()
    };
    let tag = |s: &str, d| (s.to_owned(), d);

    // Only the descendants a rule names are touched.
    p.doc.set_attribute(main, "class", "dark");
    assert_eq!(changed(&mut p), [tag("p", Damage::Repaint)]);
    // Inherited color reaches the children.
    p.doc.set_attribute(main, "class", "on");
    assert_eq!(changed(&mut p).len(), 6);
    p.doc.set_attribute(main, "class", "e");
    assert_eq!(changed(&mut p).iter().map(|c| c.1).max(), Some(Damage::Relayout));
    p.doc.set_attribute(main, "class", "unused");
    changed(&mut p);
    p.doc.set_attribute(main, "class", "unused2");
    assert_eq!(changed(&mut p), []);

    // State on an ancestor.
    let i = p.find("i");
    p.doc.set_hovered(Some(i));
    assert_eq!(changed(&mut p), [tag("i", Damage::Repaint)]);
    p.doc.set_hovered(None);
    assert_eq!(changed(&mut p), [tag("i", Damage::Repaint)]);

    // Siblings and structure.
    let first = p.find("main > .t");
    p.doc.set_attribute(first, "class", "");
    changed(&mut p);
    p.doc.set_attribute(first, "class", "t");
    changed(&mut p);
    p.doc.remove(first);
    changed(&mut p);
    assert_eq!(p.get(".u", "height"), "1px");
    p.doc.insert_before(main, first, Some(p.find(".u")));
    changed(&mut p);
    let text = p.doc.children(first).next().unwrap();
    p.doc.remove(text);
    changed(&mut p);
    assert_eq!(p.get("main > .t", "width"), "9px");
    p.doc.append(first, text);
    changed(&mut p);

    // `:has()` looks down.
    let b = p.find("b");
    p.doc.set_attribute(b, "class", "flag");
    changed(&mut p);
    assert_eq!(p.get("main > .t", "opacity"), "0.5");
    p.doc.remove(b);
    changed(&mut p);
    assert_eq!(p.get("main > .t", "opacity"), "1");
    p.doc.append(first, b);
    changed(&mut p);

    // Attributes, inline style, and explicit inheritance of a non-inherited property.
    p.doc.set_attribute(first, "data-k", "v");
    changed(&mut p);
    assert_eq!(p.get(".u", "left"), "2px");
    p.doc.update_inline_style(first, |s| s.set("box-sizing", "border-box", false));
    changed(&mut p);
    assert_eq!(p.get("b", "box-sizing"), "border-box");

    // Hiding drops styles below, showing brings them back.
    p.doc.update_inline_style(main, |s| s.set("display", "none", false));
    assert_eq!(changed(&mut p), [tag("main", Damage::Rebuild)]);
    assert!(p.engine.style_of(b).is_none());
    assert_eq!(get_property_value(&p.engine.computed_style(&p.doc, b, None), "box-sizing"), "border-box");
    p.doc.set_attribute(b, "class", "on");
    p.doc.update_inline_style(main, |s| s.remove("display"));
    changed(&mut p);
    assert_eq!(p.get("b", "color"), RED);

    // Root font size reaches `rem` users without rematching.
    let html = p.doc.document_element().unwrap();
    p.doc.update_inline_style(b, |s| s.set("width", "2rem", false));
    p.doc.update_inline_style(html, |s| s.set("font-size", "10px", false));
    changed(&mut p);
    assert_eq!(p.get("b", "width"), "20px");
}

#[test]
fn media_and_sheets() {
    let mut p = Page::css(
        "@media (max-width: 600px) { p { color: red } } @media (prefers-color-scheme: dark) { p { opacity: 0.5 } } p { width: 10vw }
         :root { color-scheme: light dark } i { color: CanvasText }",
        "<p><i>x</i>",
    );
    assert_eq!((p.get("p", "color").as_str(), p.get("p", "width").as_str()), (BLACK, "128px"));
    p.media.width = 1000.0;
    p.update();
    assert_eq!(p.get("p", "width"), "100px");
    p.media.width = 500.0;
    p.media.dark = true;
    p.update();
    assert_eq!((p.get("p", "color").as_str(), p.get("p", "opacity").as_str()), (RED, "0.5"));
    assert_eq!(p.get("i", "color"), "rgb(255, 255, 255)");
    p.check_consistent();

    // CSSOM edits survive unrelated changes, and go when the text changes.
    let style = p.find("style");
    let id = p.engine.sheet_of(style).unwrap();
    p.engine.sheet_mut(id).unwrap().insert_rule(&[], 0, "p { height: 7px }").unwrap();
    p.update();
    assert_eq!(p.get("p", "height"), "7px");
    let body = p.doc.body().unwrap();
    p.doc.set_inner_html(body, "<p><i>y</i></p><style>p { top: 1px }</style>");
    p.update();
    assert_eq!((p.get("p", "height").as_str(), p.get("p", "top").as_str()), ("7px", "1px"));
    p.engine.sheet_mut(id).unwrap().disabled = true;
    p.update();
    assert_eq!(p.get("p", "height"), "auto");
    p.doc.set_text_content(style, "p { height: 8px }");
    p.update();
    assert_eq!(p.get("p", "height"), "8px");
    let added = p.engine.add_sheet(stylesheet::StyleSheet::parse("p { height: 9px }", stylesheet::Origin::Author));
    p.update();
    assert_eq!(p.get("p", "height"), "9px");
    p.engine.remove_sheet(added);
    p.update();
    assert_eq!(p.get("p", "height"), "8px");
}

#[test]
fn linked_sheets_and_imports() {
    let html = "<!doctype html><base href='app://x/a/'><link rel=stylesheet href=main.css><link rel=stylesheet href=late.css><p>x";
    let mut p = Page { doc: Document::parse_html(html), engine: StyleEngine::new(), media: MediaContext::default() };
    p.engine.set_loader(Box::new(|url| match url {
        "app://x/a/main.css" => Some("@import 'sub/two.css' layer(l) screen; p { color: red; background: url(i.png) }".into()),
        "app://x/a/sub/two.css" => {
            Some("p { width: 3px; background-image: url(j.png); mask-image: url(j.png) } @font-face { font-family: F; src: url(f.woff2) }".into())
        }
        _ => None,
    }));
    p.update();
    assert_eq!((p.get("p", "color").as_str(), p.get("p", "width").as_str()), (RED, "3px"));
    assert_eq!(p.get("p", "background-image"), "url(\"app://x/a/i.png\")");
    assert_eq!(p.get("p", "mask-image"), "url(\"app://x/a/sub/j.png\")");
    assert_eq!(&*p.engine.font_faces()[0].family, "F");
    assert_eq!(p.engine.take_missing_sheets(), ["app://x/a/late.css"]);
    p.engine.provide_sheet("app://x/a/late.css", "p { color: green }");
    p.update();
    assert_eq!(p.get("p", "color"), GREEN);
    assert!(p.engine.take_missing_sheets().is_empty());
}

#[test]
fn container_queries() {
    let mut p = Page::css(
        ".c { container: side / inline-size } @container (min-width: 300px) { p { color: red } } @container side (width < 300px) { p { color: green } }
         @container other (width > 0px) { p { color: blue } } p { width: 10cqw }",
        "<div class=c><p>x</p></div>",
    );
    assert_eq!(p.get("p", "color"), BLACK);
    let c = p.find(".c");
    p.engine.set_container_size(&mut p.doc, c, 400.0, 50.0);
    p.update();
    assert_eq!((p.get("p", "color").as_str(), p.get("p", "width").as_str()), (RED, "40px"));
    p.engine.set_container_size(&mut p.doc, c, 200.0, 50.0);
    p.update();
    assert_eq!((p.get("p", "color").as_str(), p.get("p", "width").as_str()), (GREEN, "20px"));
}

#[test]
fn registered_properties() {
    let p = Page::css(
        "@property --len { syntax: '<length>'; inherits: false; initial-value: 3px } @property --any { syntax: '*'; inherits: false }
         div { --len: 2em; --any: 1; width: var(--len) } p { width: var(--len); height: var(--any, 4px) } i { --len: red; width: var(--len) }",
        "<div><p>x</p><i></i></div>",
    );
    assert_eq!(p.get("div", "width"), "32px");
    assert_eq!((p.get("p", "width").as_str(), p.get("p", "height").as_str()), ("3px", "4px"));
    assert_eq!(p.get("i", "width"), "3px");
}

#[test]
fn transitions() {
    let mut p = Page::css(
        ".b { width: 0; color: red; transition: width 1s linear, color 1s linear 0.5s } .b.on { width: 100px; color: blue }
         .b::after { content: ''; opacity: 0; transition: opacity 1s linear } .b.on::after { opacity: 1 }",
        "<div class=b>x</div>",
    );
    let b = p.find(".b");
    let frame = |p: &mut Page, now: f64| {
        let running = p.engine.tick(&mut p.doc, now);
        p.update();
        // What the update made starts with the next frame.
        p.engine.tick(&mut p.doc, now);
        let events: Vec<String> = p
            .engine
            .take_animation_events()
            .iter()
            .map(|e| format!("{}{}:{}", e.kind.name(), if e.target.pseudo.is_some() { "::after" } else { "" }, e.name))
            .collect();
        (running, events.join(" "))
    };
    assert_eq!(frame(&mut p, 10.0), (false, String::new()));
    p.doc.set_attribute(b, "class", "b on");
    assert_eq!(frame(&mut p, 10.0).1, "transitionrun:color transitionrun:width transitionrun::after:opacity transitionstart:width transitionstart::after:opacity");
    assert_eq!(p.get(".b", "width"), "0px");
    frame(&mut p, 10.25);
    assert_eq!((p.get(".b", "width").as_str(), p.get(".b", "color").as_str()), ("25px", RED));
    assert_eq!(p.pseudo(".b", PseudoElement::After, "opacity").as_deref(), Some("0.25"));
    // An unrelated change does not disturb it.
    p.doc.set_attribute(b, "title", "x");
    p.doc.update_inline_style(b, |s| s.set("top", "1px", false));
    frame(&mut p, 10.5);
    assert_eq!(p.get(".b", "width"), "50px");
    // Going back takes as long as it took to get here.
    p.doc.set_attribute(b, "class", "b");
    frame(&mut p, 10.5);
    frame(&mut p, 10.75);
    assert_eq!(p.get(".b", "width"), "25px");
    let (_, events) = frame(&mut p, 11.0);
    assert!(events.contains("transitionend:width"), "{events}");
    assert_eq!(p.get(".b", "width"), "0px");
    assert!(!frame(&mut p, 12.0).0);
    assert_eq!(p.get(".b", "color"), RED);
    assert!(p.update().changed.is_empty());
}

#[test]
fn discrete_transitions() {
    let mut p = Page::css(
        "div { display: none; opacity: 0; transition: opacity 1s linear, display 1s allow-discrete }
         .on { display: block; opacity: 1 } @starting-style { .on { opacity: 0.5 } }",
        "<div>x</div>",
    );
    let div = p.find("div");
    let mut frame = |now: f64, class: &str| {
        p.engine.tick(&mut p.doc, now);
        p.doc.set_attribute(div, "class", class);
        p.update();
        p.engine.tick(&mut p.doc, now);
        p.update();
        (p.get("div", "display"), p.get("div", "opacity"))
    };
    let shown = |opacity: &str| ("block".to_string(), opacity.to_string());
    assert_eq!(frame(0.0, "").0, "none");
    assert_eq!(frame(1.0, "on"), shown("0.5"));
    assert_eq!(frame(1.5, "on"), shown("0.75"));
    assert_eq!(frame(2.5, "on"), shown("1"));
    // It stays visible until it has faded out.
    assert_eq!(frame(3.0, ""), shown("1"));
    assert_eq!(frame(3.75, ""), shown("0.25"));
    assert_eq!(frame(4.5, "").0, "none");
}

#[test]
fn keyframe_animations() {
    let mut p = Page::css(
        "@keyframes k { from { width: 0; transform: rotate(0deg) } 50% { width: 100px } to { transform: rotate(180deg) } }
         @property --a { syntax: '<angle>'; inherits: false; initial-value: 0deg } @keyframes v { to { --a: 90deg } }
         .k { width: 200px; animation: k 2s linear 2 forwards; color: red } .v { animation: v 1s linear infinite; rotate: var(--a) }
         .k.p { animation-play-state: paused } .k.i { width: 5px !important }",
        "<div class=k>x</div><div class=v></div>",
    );
    let k = p.find(".k");
    let step = |p: &mut Page, now: f64| {
        let r = p.engine.tick(&mut p.doc, now);
        p.update();
        r
    };
    assert_eq!(p.get(".k", "width"), "0px");
    step(&mut p, 0.0);
    assert!(step(&mut p, 0.5));
    assert_eq!((p.get(".k", "width").as_str(), p.get(".v", "rotate").as_str()), ("50px", "45deg"));
    // The last frame lacks a width, so it heads for the underlying one.
    step(&mut p, 1.5);
    assert_eq!(p.get(".k", "width"), "150px");
    p.doc.set_attribute(k, "class", "k p");
    step(&mut p, 1.5);
    step(&mut p, 9.0);
    assert_eq!(p.get(".k", "width"), "150px");
    p.doc.set_attribute(k, "class", "k i");
    step(&mut p, 9.0);
    assert_eq!(p.get(".k", "width"), "5px");
    p.doc.set_attribute(k, "class", "k");
    step(&mut p, 20.0);
    assert_eq!((p.get(".k", "width").as_str(), p.get(".k", "transform").as_str()), ("200px", "matrix(-1, 0, 0, -1, 0, 0)"));
    let names: Vec<_> = p.engine.take_animation_events().iter().map(|e| format!("{}:{}", e.kind.name(), e.name)).collect();
    assert!(names.contains(&"animationend:k".into()) && names.contains(&"animationiteration:v".into()), "{names:?}");
    p.doc.remove(p.find(".v"));
    step(&mut p, 21.0);
    assert!(!step(&mut p, 22.0));
}

/// Random DOM edits; incremental styles must always equal those of a fresh engine.
#[test]
fn random_edits_stay_consistent() {
    let css = "* { box-sizing: inherit } .a { color: red } .b .a { width: 1em } .a > .c { font-size: 1.1em } .c + .a { left: 1px } .d ~ div { top: 1px }
        div:first-child { height: 1px } div:nth-child(2n) .b { height: 2px } div:last-child:not(.a) { height: 3px } div:empty { opacity: 0.5 }
        .a:hover .b { right: 1px } .c:has(> .d) { bottom: 1px } .d:has(+ .a) .c { z-index: 1 } :is(.a, .b) .d { --x: 1px } .c { padding: var(--x, 2px) }
        [title] .a { margin: 1px } .b { display: flex } .d.a { display: none } div:nth-child(2 of .b) { margin-left: 5px } .a::before { content: 'x'; width: 1em }
        #i .c { order: 1 } .d { border: solid; border-color: inherit } div:only-child { flex-grow: 2 } .c:focus-within { flex-shrink: 3 }";
    let mut p = Page::css(css, "<div id=r></div>");
    let root = p.find("#r");
    let mut seed = 7u32;
    let mut pick = |n: usize| {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed >> 8) as usize % n
    };
    for step in 0..600 {
        for _ in 0..1 + pick(3) {
            let nodes: Vec<NodeId> = p.doc.descendants(root).collect();
            let any = |k: usize| if nodes.is_empty() { root } else { nodes[k % nodes.len()] };
            let (x, y) = (any(pick(999)), any(pick(999)));
            let classes = ["", "a", "b", "c", "d", "a b", "c d", "a c", "b d"][pick(9)];
            match pick(9) {
                0..3 if nodes.len() < 40 => {
                    let n = p.doc.create_element("div");
                    p.doc.set_attribute(n, "class", classes);
                    p.doc.append(if p.doc.contains(root, x) { x } else { root }, n);
                }
                3 if x != root && pick(3) == 0 => p.doc.remove(x),
                4 if p.doc.can_insert(y, x, None) && x != root => p.doc.append(y, x),
                5 => p.doc.set_hovered(Some(x)),
                6 => match p.doc.attr(x, "title") {
                    Some(_) => p.doc.remove_attribute(x, "title"),
                    None => p.doc.set_attribute(x, "title", ""),
                },
                7 if x != root => p.doc.set_attribute(x, "id", ["i", "j"][pick(2)]),
                8 => p.doc.set_focused(Some(x), true),
                _ => p.doc.set_attribute(x, "class", classes),
            }
        }
        p.update();
        // Not every time: the full pass also refreshes bookkeeping the incremental one relies on.
        if step % 4 == 3 {
            p.check_consistent();
        }
    }
}

#[test]
fn monospace_size() {
    let size = |css: &str| Page::css(css, "<p><code id=c>x</code></p>").get("#c", "font-size");
    for (css, want) in [
        ("", "13px"),
        ("body { font-size: 200% }", "26px"),
        ("body { font: 14px Arial }", "14px"),
        ("body { font: 14px Arial } p { font-size: 2em }", "28px"),
        ("body { font-size: 14px } p { font-size: medium }", "13px"),
        ("code { font-size: 1em }", "13px"),
        ("code { font-size: 12px }", "12px"),
        ("body { font-family: monospace } code { font-size: medium }", "13px"),
        ("body { font-family: monospace } code { font-family: serif }", "16px"),
        ("body { font-family: monospace } code { font: medium serif }", "16px"),
    ] {
        assert_eq!(size(css), want, "{css}");
    }
}

#[test]
fn rules_tell_where_they_are_from() {
    use nw_dom::source::{Lines, scan};
    let css = "@layer x { p { top: 1px } }\n  p, .a, i { color: red; &.a { left: 0 } }\n@media screen { .a { color: blue } }";
    let mut doc = Document::parse_html(&format!("<style>{css}</style><p class=a>x"));
    let mut styles = StyleEngine::new();
    styles.update(&mut doc, &MediaContext::default());
    let p = doc.query_selector(doc.root(), &nw_dom::selector::parse_selector("p").unwrap()).unwrap();
    let (all, lines) = (scan(css), Lines::new(css));
    let found = |styles: &StyleEngine, doc: &Document| {
        let rules = styles.matched_rules(doc, [(p, None)]).remove(0);
        assert!(rules[0].sheet.is_none());
        rules.into_iter().filter(|r| r.sheet.is_some()).map(|r| (r.path, r.selectors, r.rule.place)).collect::<Vec<_>>()
    };
    let rules = found(&styles, &doc);
    assert_eq!(rules.iter().map(|r| (&*r.0, &*r.1)).collect::<Vec<_>>(), [(&[0, 0][..], &[0][..]), (&[1], &[0, 1]), (&[2, 0], &[0]), (&[1, 0], &[0])]);
    let block = |i: usize| all.find(lines.byte(rules[i].2.unwrap()).unwrap()).unwrap();
    assert_eq!((&css[block(1).prelude.clone()], &css[block(3).prelude.clone()]), ("p, .a, i", "&.a"));

    let sheet = styles.all_sheets()[0].0.clone();
    assert_eq!(styles.source(&sheet).as_deref(), Some(css));
    styles.set_source(&sheet, ".a { color: lime }");
    styles.update(&mut doc, &MediaContext::default());
    assert_eq!((found(&styles, &doc).len(), styles.source(&sheet).as_deref()), (1, Some(".a { color: lime }")));
    styles.sheet_mut(sheet.id).unwrap().insert_rule(&[], 0, "p { top: 0 }").unwrap();
    assert_eq!(styles.source(&sheet), None);
}

#[test]
fn forced_states_stay() {
    use nw_dom::ElementState;
    let mut doc = Document::parse_html("<style>p:hover { color: red }</style><p>x<i>y");
    let find = |doc: &Document, s: &str| doc.query_selector(doc.root(), &nw_dom::selector::parse_selector(s).unwrap());
    let p = find(&doc, "p").unwrap();
    doc.force_state(p, ElementState::HOVER);
    doc.set_hovered(Some(p));
    doc.set_hovered(None);
    assert_eq!(find(&doc, "p:hover"), Some(p));
    let i = find(&doc, "i");
    doc.set_hovered(i);
    doc.force_state(p, ElementState::empty());
    assert_eq!(find(&doc, "p:hover"), Some(p));
    doc.set_hovered(None);
    assert_eq!(find(&doc, "p:hover"), None);
}

#[test]
fn quirks_mode_tables() {
    let body = "<style>body { font: italic 20px/2 serif }</style><center><table><tr><td id=c>x</table></center>";
    let old = Page::new(body);
    assert_eq!([old.get("#c", "text-align"), old.get("#c", "font-size"), old.get("#c", "font-style")], ["start", "16px", "normal"]);
    let new = Page::new(&format!("<!doctype html>{body}"));
    assert_eq!([new.get("#c", "text-align"), new.get("#c", "font-size"), new.get("#c", "font-style")], ["-webkit-center", "20px", "italic"]);
}

#[test]
fn direction_from_text() {
    let mut p = Page::css(
        "i:dir(rtl) { width: 1px }",
        "<div dir=auto><script>a</script><bdi>b</bdi> 1) <i>שלום</i> c</div><p dir=auto>a<bdi>ש</bdi></p><input dir=auto value=ש><ul dir=rtl><bdi>1</bdi><li>",
    );
    let dirs = |p: &Page| ["div", "i", "div bdi", "p", "p bdi", "input", "ul bdi", "li"].map(|s| p.get(s, "direction") == "rtl");
    assert_eq!(dirs(&p), [true, true, false, false, true, true, false, true]);
    assert_eq!(p.get("i", "width"), "1px");

    let (i, input, para) = (p.find("i"), p.find("input"), p.find("p"));
    let text = p.doc.node(i).first_child().unwrap();
    p.doc.set_text(text, "hello");
    p.doc.set_value(input, "a");
    let first = p.doc.create_text("ש");
    let before = p.doc.node(para).first_child();
    p.doc.insert_before(para, first, before);
    p.update();
    p.check_consistent();
    assert_eq!(dirs(&p), [false, false, false, true, true, false, false, true]);
    p.doc.set_attribute(para, "dir", "ltr");
    p.update();
    p.check_consistent();
    assert_eq!(p.get("p", "direction"), "ltr");
}
