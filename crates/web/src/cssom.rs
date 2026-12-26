//! Style sheets and rules as objects, for CSS-in-JS libraries, plus the `CSS` namespace.

use crate::bind::*;
use crate::shared::*;
use nw_dom::SheetId;
use nw_dom::media::MediaQueryList;
use nw_dom::stylesheet::{Origin, Rule, RuleError, StyleSheet};
use nw_js::{Args, Context, Host, JsResult, Object, Value};
use std::cell::Cell;
use std::rc::Rc;

/// A `CSSStyleSheet`. Constructed sheets are added to the engine when adopted.
struct Sheet {
    s: Rc<Shared>,
    id: Cell<SheetId>,
    owner: Option<Object>,
    constructed: bool,
}
impl Host for Sheet {
    fn trace(&self, t: &mut nw_js::heap::Tracer) {
        self.owner.iter().for_each(|o| t.object(o));
    }
}
impl Sheet {
    fn read<T>(&self, f: impl FnOnce(&StyleSheet) -> T) -> Option<T> {
        self.s.styles.borrow().sheet(self.id.get()).map(f)
    }
}

/// A rule, addressed by its indices. Like browsers' rule objects as long as earlier rules stay.
struct RuleRef {
    s: Rc<Shared>,
    sheet: SheetId,
    path: Vec<usize>,
}
impl Host for RuleRef {}
impl RuleRef {
    fn read<T>(&self, f: impl FnOnce(&Rule) -> T) -> Option<T> {
        self.s.styles.borrow().sheet(self.sheet)?.rule(&self.path).map(f)
    }
}

fn this<'a, T: Host>(ctx: &mut Context, v: &'a Value) -> JsResult<&'a T> {
    v.as_object().and_then(|o| o.host::<T>()).ok_or_else(|| ctx.type_error("Illegal invocation"))
}

/// `sheet` of `<style>` and `<link>`.
pub fn sheet(ctx: &mut Context, el: &Value, _: &[Value]) -> R {
    let h = this_element(ctx, el)?;
    h.s.styles.borrow_mut().sync_sheets(&mut h.s.doc_mut());
    let Some(id) = h.s.styles.borrow().sheet_of(h.id) else { return Ok(Value::Null) };
    if let Some(o) = &h.extra().sheet
        && let Some(sheet) = o.host::<Sheet>()
    {
        sheet.id.set(id);
        return Ok(o.into());
    }
    let new = Sheet { s: h.s.clone(), id: Cell::new(id), owner: el.as_object().cloned(), constructed: false };
    let o = ctx.new_host(new, h.s.proto("CSSStyleSheet"));
    h.extra().sheet = Some(o.clone());
    Ok(o.into())
}
/// `disabled` of `<style>`, a property of its sheet.
pub fn disabled(ctx: &mut Context, el: &Value, _: &[Value]) -> R {
    let sheet = sheet(ctx, el, &[])?;
    if sheet.is_null() { Ok(false.into()) } else { ctx.get_v(&sheet, "disabled") }
}
pub fn set_disabled(ctx: &mut Context, el: &Value, args: &[Value]) -> R {
    if let Value::Object(o) = sheet(ctx, el, &[])? {
        ctx.put(&o, "disabled", args.at(0).clone())?;
    }
    Ok(U)
}

/// `document.styleSheets`, a fresh array-like each time.
pub fn sheets(ctx: &mut Context, s: &Rc<Shared>) -> R {
    s.styles.borrow_mut().sync_sheets(&mut s.doc_mut());
    let owners: Vec<_> = s.styles.borrow().sheets().filter_map(|x| x.1).collect();
    let mut list = Vec::new();
    for o in owners {
        list.push(sheet(ctx, &s.wrap(o).into(), &[])?);
    }
    list_object(ctx, s, "StyleSheetList", list)
}
/// An array with the prototype `class`, which adds `item`.
fn list_object(ctx: &mut Context, s: &Shared, class: &str, list: Vec<Value>) -> R {
    let a = ctx.new_array(list);
    ctx.set_proto(&a, Some(s.proto(class)))?;
    Ok(a.into())
}

fn rule_class(r: &Rule) -> &'static str {
    match r {
        Rule::Style(_) => "CSSStyleRule",
        Rule::Media { .. } => "CSSMediaRule",
        Rule::Supports { .. } => "CSSSupportsRule",
        Rule::Container { .. } => "CSSContainerRule",
        Rule::Layer { .. } => "CSSLayerBlockRule",
        Rule::LayerOrder(_) => "CSSLayerStatementRule",
        Rule::Import(_) => "CSSImportRule",
        Rule::FontFace(_) => "CSSFontFaceRule",
        Rule::Keyframes(_) => "CSSKeyframesRule",
        Rule::Property(_) => "CSSPropertyRule",
        Rule::Other(_) => "CSSRule",
    }
}
/// Rule classes with their `type` numbers.
const RULES: &[(&str, u32)] = &[
    ("CSSStyleRule", 1),
    ("CSSImportRule", 3),
    ("CSSMediaRule", 4),
    ("CSSFontFaceRule", 5),
    ("CSSKeyframesRule", 7),
    ("CSSSupportsRule", 12),
    ("CSSContainerRule", 0),
    ("CSSLayerBlockRule", 0),
    ("CSSLayerStatementRule", 0),
    ("CSSPropertyRule", 0),
];

fn rule_list(ctx: &mut Context, s: &Rc<Shared>, sheet: SheetId, path: &[usize]) -> R {
    let classes: Vec<_> = {
        let styles = s.styles.borrow();
        let rules = match path {
            [] => styles.sheet(sheet).map(|s| s.rules.as_slice()),
            p => styles.sheet(sheet).and_then(|s| s.rule(p)).and_then(|r| r.rules()),
        };
        rules.unwrap_or(&[]).iter().map(rule_class).collect()
    };
    let list = classes
        .into_iter()
        .enumerate()
        .map(|(i, class)| {
            let path = path.iter().copied().chain([i]).collect();
            ctx.new_host(RuleRef { s: s.clone(), sheet, path }, s.proto(class)).into()
        })
        .collect();
    list_object(ctx, s, "CSSRuleList", list)
}

fn insert(ctx: &mut Context, s: &Shared, sheet: SheetId, path: &[usize], args: &[Value]) -> R {
    let css = str_arg(ctx, args, 0)?;
    let index = u32_arg(ctx, args, 1)? as usize;
    let r = s.styles.borrow_mut().sheet_mut(sheet).map(|s| s.insert_rule(path, index, &css));
    s.restyle_soon();
    match r {
        Some(Ok(i)) => Ok(i.into()),
        Some(Err(RuleError::Syntax)) => Err(exception(ctx, "SyntaxError", &format!("Failed to parse the rule '{css}'."))),
        _ => Err(exception(ctx, "IndexSizeError", &format!("The index provided ({index}) is larger than the maximum index."))),
    }
}
fn delete(ctx: &mut Context, s: &Shared, sheet: SheetId, path: &[usize], args: &[Value]) -> R {
    let index = u32_arg(ctx, args, 0)? as usize;
    let r = s.styles.borrow_mut().sheet_mut(sheet).map(|s| s.delete_rule(path, index));
    s.restyle_soon();
    match r {
        Some(Ok(())) => Ok(U),
        _ => Err(exception(ctx, "IndexSizeError", &format!("The index provided ({index}) is larger than the maximum index."))),
    }
}
fn replace(ctx: &mut Context, v: &Value, args: &[Value]) -> R {
    let sheet = this::<Sheet>(ctx, v)?;
    let css = str_arg(ctx, args, 0)?;
    if !sheet.constructed {
        return Err(exception(ctx, "NotAllowedError", "Can't call replaceSync on non-constructed CSSStyleSheets."));
    }
    let new = StyleSheet::parse(&css, Origin::Author);
    if let Some(old) = sheet.s.styles.borrow_mut().sheet_mut(sheet.id.get()) {
        old.rules = new.rules;
    }
    sheet.s.restyle_soon();
    Ok(U)
}
fn new_sheet(ctx: &mut Context, args: &[Value], nt: Option<&Object>) -> R {
    let proto = ctor_proto(ctx, nt)?;
    let s = shared(ctx);
    let media = opt(ctx, args.at(0), "media")?;
    // Part of the engine from the start, but switched off until adopted.
    let mut sheet = StyleSheet { disabled: true, ..StyleSheet::parse("", Origin::Author) };
    if let Value::String(m) = media {
        sheet.media = MediaQueryList::parse(&m.to_string());
    }
    let id = s.styles.borrow_mut().add_sheet(sheet);
    Ok(ctx.new_host(Sheet { s, id: Cell::new(id), owner: None, constructed: true }, proto).into())
}

/// `document.adoptedStyleSheets = [...]`
pub fn adopt(ctx: &mut Context, s: &Rc<Shared>, v: &Value) -> JsResult<()> {
    let list = ctx.iterate_to_vec(v)?;
    let mut ids = Vec::new();
    for v in &list {
        ids.push(this::<Sheet>(ctx, v)?.id.get());
    }
    let mut styles = s.styles.borrow_mut();
    for old in s.adopted.replace(ids.clone()) {
        if let Some(sheet) = styles.sheet_mut(old) {
            sheet.disabled = true;
        }
    }
    for id in ids {
        if let Some(sheet) = styles.sheet_mut(id) {
            sheet.disabled = false;
        }
    }
    drop(styles);
    s.restyle_soon();
    Ok(())
}

fn css_supports(ctx: &mut Context, _: &Value, args: &[Value]) -> R {
    let a = str_arg(ctx, args, 0)?;
    if args.len() > 1 {
        let v = string(ctx, &args[1])?;
        return Ok((a.starts_with("--") || nw_dom::stylesheet::supports(&a, &v)).into());
    }
    let matches = StyleSheet::parse(&format!("@supports {a} {{}}"), Origin::Author).rules.first().map(|r| matches!(r, Rule::Supports { matches: true, .. }));
    let plain = || {
        let (n, v) = a.split_once(':')?;
        Some(nw_dom::stylesheet::supports(n.trim(), v.trim()))
    };
    Ok((matches == Some(true) || plain() == Some(true)).into())
}
fn css_escape(ctx: &mut Context, _: &Value, args: &[Value]) -> R {
    let s = str_arg(ctx, args, 0)?;
    let mut out = String::new();
    let first_dash = s.starts_with('-');
    for (i, c) in s.chars().enumerate() {
        match c {
            '\0' => out.push('\u{fffd}'),
            c if c.is_control() || c.is_ascii_digit() && (i == 0 || i == 1 && first_dash) => out.push_str(&format!("\\{:x} ", c as u32)),
            '-' if s.len() == 1 => out.push_str("\\-"),
            c if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') || !c.is_ascii() => out.push(c),
            c => {
                out.push('\\');
                out.push(c);
            }
        }
    }
    Ok(js_str(&out))
}

/// Defines `item(i)` on list prototypes made with `list_object`.
fn list_class(ctx: &mut Context, s: &Shared, name: &'static str) {
    let array = ctx.intr(nw_js::I::ArrayP);
    let c = class(ctx, name, None, 0, illegal);
    let _ = ctx.set_proto(&c.1, Some(array));
    methods(
        ctx,
        &c.1,
        &[("item", 1, |ctx, this, args| {
            let i = u32_arg(ctx, args, 0)?;
            let v = ctx.get_v(this, i)?;
            Ok(if v.is_undefined() { Value::Null } else { v })
        })],
    );
    s.classes.borrow_mut().insert(name, c.1);
}

pub fn setup(ctx: &mut Context, s: &Rc<Shared>) {
    list_class(ctx, s, "StyleSheetList");
    list_class(ctx, s, "CSSRuleList");
    let base = class(ctx, "StyleSheet", None, 0, illegal);
    let c = class(ctx, "CSSStyleSheet", Some((&base.0, &base.1)), 0, new_sheet);
    let p = &c.1;
    let rules: nw_js::function::NativeFn = |ctx, v, _| {
        let sheet = this::<Sheet>(ctx, v)?;
        rule_list(ctx, &sheet.s, sheet.id.get(), &[])
    };
    getters(
        ctx,
        p,
        &[
            ("type", |_, _, _| Ok(js_str("text/css"))),
            ("ownerNode", |ctx, v, _| Ok(this::<Sheet>(ctx, v)?.owner.clone().map_or(Value::Null, Value::Object))),
            ("ownerRule", |_, _, _| Ok(Value::Null)),
            ("parentStyleSheet", |_, _, _| Ok(Value::Null)),
            ("title", |_, _, _| Ok(Value::Null)),
            ("href", |ctx, v, _| Ok(this::<Sheet>(ctx, v)?.read(|s| s.href.as_ref().map(|h| js_str(h))).flatten().unwrap_or(Value::Null))),
            ("media", |ctx, v, _| {
                let text = this::<Sheet>(ctx, v)?.read(|s| s.media.css_text().to_owned()).unwrap_or_default();
                let o = ctx.new_object();
                ctx.def(&o, "mediaText", text, nw_js::ALL);
                Ok(o.into())
            }),
            ("cssRules", rules),
            ("rules", rules),
        ],
    );
    accessors(
        ctx,
        p,
        &[(
            "disabled",
            |ctx, v, _| Ok(this::<Sheet>(ctx, v)?.read(|s| s.disabled).unwrap_or(false).into()),
            |ctx, v, args| {
                let sheet = this::<Sheet>(ctx, v)?;
                if let Some(x) = sheet.s.styles.borrow_mut().sheet_mut(sheet.id.get()) {
                    x.disabled = args.at(0).truthy();
                }
                sheet.s.restyle_soon();
                Ok(U)
            },
        )],
    );
    methods(
        ctx,
        p,
        &[
            ("insertRule", 1, |ctx, v, args| {
                let sheet = this::<Sheet>(ctx, v)?;
                insert(ctx, &sheet.s, sheet.id.get(), &[], args)
            }),
            ("deleteRule", 1, |ctx, v, args| {
                let sheet = this::<Sheet>(ctx, v)?;
                delete(ctx, &sheet.s, sheet.id.get(), &[], args)
            }),
            ("addRule", 1, |ctx, v, args| {
                let css = format!("{} {{ {} }}", str_arg(ctx, args, 0)?, str_arg(ctx, args, 1)?);
                let sheet = this::<Sheet>(ctx, v)?;
                let n = sheet.read(|s| s.rules.len()).unwrap_or(0);
                insert(ctx, &sheet.s, sheet.id.get(), &[], &[js_str(&css), n.into()])?;
                Ok((-1).into())
            }),
            ("replaceSync", 1, replace),
            ("replace", 1, |ctx, v, args| {
                let p = ctx.new_promise();
                match replace(ctx, v, args) {
                    Ok(_) => ctx.resolve_promise(&p, v.clone()),
                    Err(e) => ctx.reject_promise(&p, e),
                }
                Ok(p.into())
            }),
        ],
    );
    s.classes.borrow_mut().insert("CSSStyleSheet", c.1);

    let base = class(ctx, "CSSRule", None, 0, illegal);
    getters(
        ctx,
        &base.1,
        &[
            ("cssText", |ctx, v, _| Ok(js_str(&this::<RuleRef>(ctx, v)?.read(|r| r.css_text()).unwrap_or_default()))),
            ("parentStyleSheet", |ctx, v, _| {
                let r = this::<RuleRef>(ctx, v)?;
                let owner = r.s.styles.borrow().sheets().find(|x| x.0 == r.sheet).and_then(|x| x.1);
                match owner {
                    Some(o) => sheet(ctx, &r.s.wrap(o).into(), &[]),
                    None => Ok(Value::Null),
                }
            }),
            ("parentRule", |ctx, v, _| {
                let r = this::<RuleRef>(ctx, v)?;
                let Some((_, path)) = r.path.split_last().filter(|p| !p.1.is_empty()) else { return Ok(Value::Null) };
                let class = r.s.styles.borrow().sheet(r.sheet).and_then(|s| s.rule(path)).map(rule_class);
                let parent = RuleRef { s: r.s.clone(), sheet: r.sheet, path: path.to_vec() };
                Ok(class.map_or(Value::Null, |c| ctx.new_host(parent, r.s.proto(c)).into()))
            }),
            ("cssRules", |ctx, v, _| {
                let r = this::<RuleRef>(ctx, v)?;
                if r.read(|r| r.rules().is_some()) != Some(true) {
                    return Ok(U);
                }
                rule_list(ctx, &r.s, r.sheet, &r.path)
            }),
            ("conditionText", |ctx, v, _| {
                let text = this::<RuleRef>(ctx, v)?.read(|r| match r {
                    Rule::Media { query, .. } => Some(query.css_text().to_owned()),
                    Rule::Supports { condition, .. } => Some(condition.to_string()),
                    Rule::Container { condition, .. } => Some(condition.text.to_string()),
                    _ => None,
                });
                Ok(text.flatten().map_or(U, |t| js_str(&t)))
            }),
            ("name", |ctx, v, _| {
                let name = this::<RuleRef>(ctx, v)?.read(|r| match r {
                    Rule::Keyframes(k) => Some(k.name.to_string()),
                    Rule::Layer { name, .. } => Some(name.to_string()),
                    Rule::Property(p) => Some(p.name.to_string()),
                    _ => None,
                });
                Ok(name.flatten().map_or(U, |t| js_str(&t)))
            }),
        ],
    );
    methods(
        ctx,
        &base.1,
        &[
            ("insertRule", 1, |ctx, v, args| {
                let r = this::<RuleRef>(ctx, v)?;
                insert(ctx, &r.s, r.sheet, &r.path, args)
            }),
            ("deleteRule", 1, |ctx, v, args| {
                let r = this::<RuleRef>(ctx, v)?;
                delete(ctx, &r.s, r.sheet, &r.path, args)
            }),
        ],
    );
    for (name, ty) in RULES {
        let c = class(ctx, name, Some((&base.0, &base.1)), 0, illegal);
        ctx.def(&c.1, "type", *ty, nw_js::ALL);
        s.classes.borrow_mut().insert(name, c.1);
    }
    ctx.def(&base.1, "type", 0, nw_js::ALL);
    let style_rule = s.proto("CSSStyleRule");
    accessors(
        ctx,
        &style_rule,
        &[
            (
                "selectorText",
                |ctx, v, _| {
                    let text = this::<RuleRef>(ctx, v)?.read(|r| if let Rule::Style(r) = r { r.selector_text() } else { String::new() });
                    Ok(js_str(&text.unwrap_or_default()))
                },
                |ctx, v, args| {
                    let css = string(ctx, args.at(0))?;
                    let r = this::<RuleRef>(ctx, v)?;
                    if let Some(Rule::Style(x)) = r.s.styles.borrow_mut().sheet_mut(r.sheet).and_then(|s| s.rule_mut(&r.path)) {
                        x.set_selector_text(&css);
                    }
                    r.s.restyle_soon();
                    Ok(U)
                },
            ),
            (
                "style",
                |ctx, v, _| {
                    let r = this::<RuleRef>(ctx, v)?;
                    Ok(crate::style::of_rule(&r.s, r.sheet, r.path.clone()).into())
                },
                |ctx, v, args| {
                    let style = ctx.get_v(v, "style")?;
                    let css = string(ctx, args.at(0))?;
                    if let Value::Object(o) = style {
                        ctx.put(&o, "cssText", css)?;
                    }
                    Ok(U)
                },
            ),
        ],
    );
    s.classes.borrow_mut().insert("CSSRule", base.1);

    let css = ctx.new_object();
    methods(ctx, &css, &[("supports", 1, css_supports), ("escape", 1, css_escape)]);
    ctx.def(&ctx.global(), "CSS", css, nw_js::HIDDEN);
}
