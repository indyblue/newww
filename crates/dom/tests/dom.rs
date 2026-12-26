use nw_dom::{Document, ElementState, MutationRecord, NodeFlags, NodeId};
use std::cmp::Ordering;

fn page(html: &str) -> Document {
    Document::parse_html(html)
}
fn id(doc: &Document, id: &str) -> NodeId {
    doc.get_element_by_id(id).unwrap_or_else(|| panic!("no #{id}"))
}

#[test]
fn insert_remove_replace_and_order() {
    let mut d = page("<ul id=u><li id=a>1</li><li id=b>2</li><li id=c>3</li></ul>");
    let (u, a, b, c) = (id(&d, "u"), id(&d, "a"), id(&d, "b"), id(&d, "c"));
    d.insert_before(u, c, Some(a));
    assert_eq!(d.children(u).collect::<Vec<_>>(), [c, a, b]);
    d.insert_before(u, a, Some(a));
    assert_eq!(d.children(u).collect::<Vec<_>>(), [c, a, b]);
    d.replace(b, a);
    assert_eq!(d.children(u).collect::<Vec<_>>(), [c, b]);
    assert!(!d.is_connected(a) && d.parent(a).is_none());
    assert_eq!(d.get_element_by_id("a"), None);
    assert_eq!(d.compare_order(c, b), Some(Ordering::Less));
    assert_eq!(d.compare_order(b, u), Some(Ordering::Greater));
    assert_eq!(d.compare_order(a, u), None);
    assert!(!d.can_insert(b, u, None));
    d.append(b, u);
    assert_eq!(d.parent(b), Some(u), "cycles are refused");
}

#[test]
fn fragments_inner_html_and_clone() {
    let mut d = page("<div id=x></div>");
    let x = id(&d, "x");
    d.set_inner_html(x, "<p class='a b' title=\"q&quot;\">a &amp; b<br></p><template><i>t</i></template>");
    let html = "<p class=\"a b\" title=\"q&quot;\">a &amp; b<br></p><template><i>t</i></template>";
    assert_eq!(d.inner_html(x), html);
    let copy = d.clone_node(x, true);
    assert_eq!(d.outer_html(copy), format!("<div id=\"x\">{html}</div>"));
    assert_eq!(id(&d, "x"), x);
    let row = d.create_element("tr");
    d.set_inner_html(row, "<td>1<td>2");
    assert_eq!(d.inner_html(row), "<td>1</td><td>2</td>");
    let mut other = Document::new();
    let moved = other.import_from(&d, x);
    assert_eq!(other.inner_html(moved), html);
}

#[test]
fn garbage_collection_respects_retain() {
    let mut d = page("<div id=x><p id=p><b>t</b></p></div>");
    let (x, p) = (id(&d, "x"), id(&d, "p"));
    let b = d.node(p).first_child().unwrap();
    d.retain(b);
    d.remove(p);
    assert_eq!(d.collect_garbage(), 0);
    assert!(d.get(p).is_some(), "a retained descendant keeps the tree");
    d.release(b);
    assert_eq!(d.collect_garbage(), 3);
    assert!(d.get(p).is_none() && d.get(b).is_none());
    let new = d.create_element("p");
    assert_ne!(new, p);
    d.append(x, new);
    d.retain(new);
    d.release(new);
    assert_eq!(d.collect_garbage(), 0, "connected nodes are never freed");
}

#[test]
fn normalize_and_text() {
    let mut d = page("<p id=p></p>");
    let p = id(&d, "p");
    for t in ["a", "", "b", "c"] {
        let t = d.create_text(t);
        d.append(p, t);
    }
    d.normalize(p);
    assert_eq!(d.children(p).count(), 1);
    assert_eq!(d.text_content(p), "abc");
    d.set_text_content(p, "z");
    assert_eq!(d.inner_html(p), "z");
}

#[test]
fn mutation_records() {
    let mut d = page("<p id=p>x</p>");
    let p = id(&d, "p");
    let t = d.node(p).first_child().unwrap();
    d.record_mutations(true);
    d.set_attribute(p, "title", "a");
    d.set_text(t, "y");
    let i = d.create_element("i");
    d.append(p, i);
    let r = d.take_mutations();
    assert!(matches!(&r[0], MutationRecord::Attributes { old_value: None, name, .. } if &*name.local == "title"));
    assert!(matches!(&r[1], MutationRecord::CharacterData { old_value, .. } if old_value == "x"));
    assert!(matches!(&r[2], MutationRecord::ChildList { added, previous_sibling, .. } if added == &[i] && *previous_sibling == Some(t)));
    assert_eq!(r.len(), 3);
}

#[test]
fn state_and_forms() {
    let mut d = page(
        "<form><input id=r1 type=radio name=g checked><input id=r2 type=radio name=g>\
         <input id=t value=v><textarea id=ta>hey</textarea><select id=s><option>a<option value=2 id=o2>b</select>\
         <fieldset disabled><legend><input id=l></legend><input id=f></fieldset></form>",
    );
    let (r1, r2, t) = (id(&d, "r1"), id(&d, "r2"), id(&d, "t"));
    let checked = |d: &Document, n| d.element(n).unwrap().state().contains(ElementState::CHECKED);
    assert!(checked(&d, r1));
    d.set_checked_exclusive(r2, true);
    assert!(!checked(&d, r1) && checked(&d, r2));
    assert_eq!(d.value(t), "v");
    d.set_value(t, "né");
    assert_eq!((d.value(t).as_str(), d.element(t).unwrap().form().unwrap().selection_end), ("né", 2));
    d.reset_control(t);
    assert_eq!(d.value(t), "v");
    assert_eq!(d.value(id(&d, "ta")), "hey");
    let s = id(&d, "s");
    assert_eq!(d.value(s), "a");
    d.set_value(s, "2");
    assert_eq!(d.selected_option(s), Some(id(&d, "o2")));
    assert!(d.is_disabled(id(&d, "f")) && !d.is_disabled(id(&d, "l")));
    d.set_focused(Some(t), true);
    let form = d.form_owner(t).unwrap();
    assert!(d.element(form).unwrap().state().contains(ElementState::FOCUS_WITHIN));
    d.set_focused(None, false);
    assert!(d.element(form).unwrap().state().is_empty());
}

#[test]
fn layout_dirty_flags() {
    let mut d = page("<div id=a><p id=p>x</p></div><div id=b></div>");
    d.clear_all_layout_flags();
    assert!(!d.needs_relayout());
    let (v, p) = (d.version(), id(&d, "p"));
    let t = d.node(p).first_child().unwrap();
    d.set_text(t, "x");
    assert_eq!(d.version(), v, "setting the same text is free");
    d.set_text(t, "y");
    assert!(d.needs_relayout());
    assert!(d.node(p).flags().contains(NodeFlags::LAYOUT_DESCENDANT));
    assert!(!d.node(id(&d, "b")).flags().intersects(NodeFlags::LAYOUT_DIRTY | NodeFlags::LAYOUT_DESCENDANT));
    d.clear_all_layout_flags();
    assert!(!d.needs_relayout() && !d.node(p).flags().contains(NodeFlags::LAYOUT_DESCENDANT));
}

#[test]
fn removal_moves_hover_and_drops_focus() {
    let mut d = page("<div id=a><p id=p><i id=i>x</i></p></div>");
    let (a, p, i) = (id(&d, "a"), id(&d, "p"), id(&d, "i"));
    d.set_hovered(Some(i));
    d.set_focused(Some(i), false);
    d.remove(p);
    assert_eq!((d.hovered(), d.focused()), (Some(a), None));
    d.set_hovered(None);
    assert!(d.element(a).unwrap().state().is_empty());
}
