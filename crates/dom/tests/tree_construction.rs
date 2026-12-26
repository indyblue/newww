//! Runs html5lib tree-construction tests. The upstream repository dropped them in favour of
//! web-platform-tests, so point `NW_TREE_TESTS` at a directory of `.dat` files (from
//! html5lib-tests before commit 224991e, or WPT `html/syntax/parsing/resources`).
//! Skipped when none is found.

use nw_dom::{Document, NodeId, NodeKind, QualName, ns};
use std::path::{Path, PathBuf};

#[derive(Default)]
struct Case {
    data: String,
    fragment: Option<String>,
    script: Option<bool>,
    expected: String,
}

fn parse_cases(text: &str) -> Vec<Case> {
    let mut cases: Vec<Case> = Vec::new();
    let mut section = "";
    for line in text.split('\n') {
        match line {
            "#data" => {
                cases.push(Case::default());
                section = "data";
                continue;
            }
            "#errors" | "#new-errors" | "#document-fragment" | "#document" => {
                section = &line[1..];
                continue;
            }
            "#script-on" | "#script-off" => {
                cases.last_mut().unwrap().script = Some(line == "#script-on");
                continue;
            }
            _ => {}
        }
        let Some(case) = cases.last_mut() else { continue };
        match section {
            "data" => case.data = case.data.clone() + line + "\n",
            "document-fragment" => case.fragment = Some(line.to_owned()),
            "document" => case.expected = case.expected.clone() + line + "\n",
            _ => {}
        }
    }
    for c in &mut cases {
        c.data.pop();
        c.expected = c.expected.trim_end_matches('\n').to_owned();
    }
    cases
}

fn dump(doc: &Document, id: NodeId, depth: usize, out: &mut String) {
    let line = |out: &mut String, depth: usize, s: String| *out += &format!("\n| {}{s}", "  ".repeat(depth));
    for c in doc.children(id) {
        match &doc.node(c).kind {
            NodeKind::Doctype(d) if d.public_id.is_empty() && d.system_id.is_empty() => line(out, depth, format!("<!DOCTYPE {}>", d.name)),
            NodeKind::Doctype(d) => line(out, depth, format!("<!DOCTYPE {} \"{}\" \"{}\">", d.name, d.public_id, d.system_id)),
            NodeKind::Text(t) => line(out, depth, format!("\"{t}\"")),
            NodeKind::Comment(t) => line(out, depth, format!("<!-- {t} -->")),
            NodeKind::Element(e) => {
                let prefix = match *e.namespace() {
                    ns!(svg) => "svg ",
                    ns!(mathml) => "math ",
                    _ => "",
                };
                line(out, depth, format!("<{prefix}{}>", e.local_name()));
                let name = |n: &QualName| match n.ns {
                    ns!(xlink) => format!("xlink {}", n.local),
                    ns!(xml) => format!("xml {}", n.local),
                    ns!(xmlns) => format!("xmlns {}", n.local),
                    _ => n.local.to_string(),
                };
                let mut attrs: Vec<_> = e.attributes().iter().map(|a| format!("{}=\"{}\"", name(&a.name), a.value)).collect();
                attrs.sort();
                attrs.into_iter().for_each(|a| line(out, depth + 1, a));
                if let Some(content) = e.template_content() {
                    line(out, depth + 1, "content".into());
                    dump(doc, content, depth + 2, out);
                }
                dump(doc, c, depth + 1, out);
            }
            _ => {}
        }
    }
}

fn run(case: &Case) -> String {
    let scripting = case.script.unwrap_or(true);
    let mut doc = Document::new();
    let mut out = String::new();
    let root = match &case.fragment {
        None => {
            let root = doc.root();
            doc.parse_into(root, &case.data, scripting);
            root
        }
        Some(context) => {
            let (ns, local) = match context.split_once(' ') {
                Some(("svg", l)) => (ns!(svg), l),
                Some(("math", l)) => (ns!(mathml), l),
                _ => (ns!(html), context.as_str()),
            };
            let context = doc.create_element_ns(QualName::new(None, ns, local.into()));
            doc.parse_fragment_with(context, &case.data, scripting, false)
        }
    };
    dump(&doc, root, 0, &mut out);
    out.trim_start().to_owned()
}

fn find_tests() -> Option<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let candidates = [
        std::env::var_os("NW_TREE_TESTS").map(PathBuf::from),
        Some(root.join("refs/html5lib-tests/tree-construction")),
        Some(root.join("target-dom/html5lib-full/tree-construction")),
    ];
    candidates.into_iter().flatten().find(|p| p.is_dir())
}

#[test]
fn html5lib_tree_construction() {
    let Some(dir) = find_tests() else {
        eprintln!("skipped: no tree-construction tests found, see NW_TREE_TESTS");
        return;
    };
    let mut files: Vec<_> =
        std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "dat")).collect();
    files.sort();
    let (mut passed, mut failed) = (0, 0);
    for file in files {
        let text = String::from_utf8_lossy(&std::fs::read(&file).unwrap()).into_owned();
        for case in parse_cases(&text) {
            let got = std::panic::catch_unwind(|| run(&case)).unwrap_or_else(|_| "panic".into());
            if got == case.expected {
                passed += 1;
            } else {
                failed += 1;
                if failed <= 10 || std::env::var_os("NW_VERBOSE").is_some() {
                    eprintln!("--- {}\n{:?} in {:?}\nexpected:\n{}\ngot:\n{got}", file.display(), case.data, case.fragment, case.expected);
                }
            }
        }
    }
    eprintln!("tree-construction: {passed} passed, {failed} failed");
    // Known html5ever deviations; lower this when they get fixed upstream.
    assert!(failed <= 5, "{failed} failures");
}
