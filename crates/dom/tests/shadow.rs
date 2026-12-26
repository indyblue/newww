//! Shadow trees: slots, the flat tree, scoped styles and their invalidation.

use nw_dom::*;

struct Page {
    doc: Document,
    engine: StyleEngine,
    /// Shadow roots with adopted sheets.
    adopted: Vec<NodeId>,
}
impl Page {
    fn new(html: &str) -> Self {
        let mut p = Self { doc: Document::parse_html(html), engine: StyleEngine::new(), adopted: vec![] };
        p.update();
        p
    }
    fn update(&mut self) -> usize {
        self.engine.update(&mut self.doc, &MediaContext::default()).changed.len()
    }
    /// An element by id in any tree.
    fn id(&self, id: &str) -> NodeId {
        let root = self.doc.root();
        self.doc.composed_descendants(root).find(|&n| self.doc.attr(n, "id") == Some(id)).unwrap_or_else(|| panic!("no #{id}"))
    }
    fn color(&self, engine: &StyleEngine, id: &str) -> &'static str {
        let Some(s) = engine.style_of(self.id(id)) else { return "none" };
        match &*get_property_value(s, "color") {
            "rgb(255, 0, 0)" => "red",
            "rgb(0, 128, 0)" => "green",
            "rgb(0, 0, 255)" => "blue",
            "rgb(0, 0, 0)" => "black",
            other => panic!("{other}"),
        }
    }
    /// Checks the updated styles, and that styling from scratch agrees.
    #[track_caller]
    fn colors(&mut self, expected: &[(&str, &str)]) {
        self.update();
        let mut fresh = StyleEngine::new();
        for &r in &self.adopted {
            let sheets = self.engine.adopted_sheets(r).iter().map(|&s| fresh.create_sheet(self.engine.sheet(s).unwrap().clone())).collect();
            fresh.adopt_sheets(&self.doc, r, sheets);
        }
        fresh.update(&mut self.doc, &MediaContext::default());
        for (id, color) in expected {
            assert_eq!(self.color(&self.engine, id), *color, "#{id}");
            assert_eq!(self.color(&fresh, id), *color, "#{id} from scratch");
        }
    }
}

#[test]
fn scoping() {
    let mut p = Page::new(
        "<!doctype html><style>p { color: red } .own { color: blue } x-a { color: green }</style>
         <x-a id=host><template shadowrootmode=open>
           <style>p { color: blue } :host { color: red } .own { color: red } ::slotted(.s) { color: red } ::slotted(b) { color: blue }</style>
           <p id=in>in</p><span id=plain>plain</span><slot id=def></slot><slot id=named name=n><i id=fallback>fallback</i></slot>
         </template><p id=light class=s>light</p><b id=bold>b</b><i id=text>inherits</i></x-a><p id=out>out</p>",
    );
    p.colors(&[
        ("out", "red"),
        ("in", "blue"),
        // The page's rule for the host beats `:host`.
        ("host", "green"),
        ("plain", "green"),
        // And its rules for slotted elements beat `::slotted()`.
        ("light", "red"),
        ("bold", "blue"),
        ("text", "green"),
        ("fallback", "green"),
    ]);
    // Moving into the named slot replaces its fallback content.
    let text = p.id("text");
    p.doc.set_attribute(text, "slot", "n");
    p.colors(&[("fallback", "none"), ("text", "green")]);
    assert_eq!(p.doc.assigned_slot(text), Some(p.id("named")));
    p.doc.set_attribute(text, "slot", "nowhere");
    p.colors(&[("fallback", "green"), ("text", "none")]);
}

#[test]
fn host_and_parts() {
    let mut p = Page::new(
        "<!doctype html><style>x-a::part(label) { color: red } x-a.on::part(label) { color: green } x-a::part(deep) { color: blue }</style>
         <x-a id=host><template shadowrootmode=open>
           <style>:host(.on) #i { color: blue } [part=label] { color: blue } #i:first-child { color: black }</style>
           <span id=label part=label>label</span><i id=i>i</i>
           <x-b id=inner exportparts='in: deep'><template shadowrootmode=closed><b id=b part=in>b</b></template></x-b>
         </template></x-a>",
    );
    p.colors(&[("label", "red"), ("i", "black"), ("b", "blue")]);
    let host = p.id("host");
    p.doc.set_attribute(host, "class", "on");
    p.colors(&[("label", "green"), ("i", "blue")]);
    p.doc.set_attribute(host, "class", "");
    p.colors(&[("label", "red"), ("i", "black")]);
    let b = p.id("b");
    p.doc.remove_attribute(b, "part");
    p.colors(&[("b", "black")]);
}

#[test]
fn important_and_layers() {
    let mut p = Page::new(
        "<!doctype html><style>@layer x { x-a { color: red } } x-a { color: red !important }</style>
         <x-a id=host><template shadowrootmode=open><style>:host { color: green !important }</style></template></x-a>",
    );
    p.colors(&[("host", "green")]);
}

#[test]
fn adopted_sheets_are_shared_and_cheap() {
    let mut p = Page::new("<!doctype html><p id=p>p</p>");
    let sheet = p.engine.create_sheet(stylesheet::StyleSheet::parse("p { color: red }", stylesheet::Origin::Author));
    let body = p.doc.body().unwrap();
    let mut first = None;
    for i in 0..50 {
        let host = p.doc.create_element("x-a");
        let root = p.doc.attach_shadow(host, ShadowOptions::default()).unwrap();
        let q = p.doc.create_element("p");
        p.doc.set_attribute(q, "id", &format!("q{i}"));
        p.doc.append(root, q);
        p.doc.append(body, host);
        p.engine.adopt_sheets(&p.doc, root, vec![sheet]);
        p.adopted.push(root);
        first.get_or_insert(root);
    }
    // Only what is new gets a style.
    assert_eq!(p.update(), 100);
    p.colors(&[("p", "black"), ("q0", "red"), ("q49", "red")]);
    p.engine.sheet_mut(sheet).unwrap().rules.clear();
    assert_eq!(p.update(), 50);
    p.colors(&[("q0", "black")]);
    p.engine.sheet_mut(sheet).unwrap().insert_rule(&[], 0, "p { color: blue }").unwrap();
    p.engine.adopt_sheets(&p.doc, first.unwrap(), vec![]);
    p.colors(&[("q0", "black"), ("q1", "blue"), ("p", "black")]);
}

#[test]
fn lifetime_and_structure() {
    let mut p = Page::new("<!doctype html><div id=h><b id=b></b></div>");
    let host = p.id("h");
    let count = p.doc.node_count();
    assert!(p.doc.attach_shadow(p.doc.body().unwrap(), ShadowOptions::default()).is_some());
    let root = p.doc.attach_shadow(host, ShadowOptions { clonable: true, ..Default::default() }).unwrap();
    assert!(p.doc.attach_shadow(host, ShadowOptions::default()).is_none());
    p.doc.set_inner_html(root, "<style>i:first-child { color: red } i { color: blue }</style><slot name=x></slot><i id=i>1</i>");
    p.doc.collect_garbage();
    // The body lost its content to a shadow root without slots.
    p.colors(&[("i", "none")]);
    let (html, slot) = (p.doc.document_element().unwrap(), p.doc.element_by_id_in(root, "i").unwrap());
    p.doc.append(html, host);
    p.colors(&[("i", "blue")]);
    assert_eq!((p.doc.get_element_by_id("i"), p.doc.root_of(slot)), (None, root));
    assert!(p.doc.is_connected(slot) && !p.doc.contains(host, slot));
    assert!(!p.doc.can_insert(root, host, None));
    // Structural selectors at the top of a shadow tree.
    let style = p.doc.node(root).first_child().unwrap();
    let (next, i) = (p.doc.node(style).next_sibling().unwrap(), p.id("i"));
    p.doc.insert_before(root, i, Some(style));
    p.colors(&[("i", "red")]);
    // Filling a slot is reported once.
    p.doc.take_slot_changes();
    let b = p.id("b");
    p.doc.set_attribute(b, "slot", "x");
    assert_eq!(p.doc.take_slot_changes(), [next]);
    assert!(p.doc.take_slot_changes().is_empty());
    let copy = p.doc.clone_node(host, true);
    assert_eq!(p.doc.inner_html(p.doc.shadow_root(copy).unwrap()), p.doc.inner_html(root));
    p.doc.adopt(copy);
    p.doc.retain(copy);
    p.doc.release(copy);
    p.doc.remove(host);
    p.update();
    p.doc.collect_garbage();
    assert!(p.doc.get(root).is_none() && p.doc.get(copy).is_none());
    assert!(p.doc.node_count() < count + 1);
}
