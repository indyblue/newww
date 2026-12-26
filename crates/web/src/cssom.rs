//! Style sheets and rules as objects, for CSS-in-JS libraries, plus the `CSS` namespace.

use crate::bind::*;
use crate::shared::*;
use nw_dom::{NodeId, SheetId};
use nw_dom::media::MediaQueryList;
use nw_dom::stylesheet::{Keyframe, Origin, Rule, RuleError, StyleSheet};
use nw_js::{Args, Context, Host, JsResult, Object, Value};

use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// A `CSSStyleSheet`.
struct Sheet {
    s: Rc<Shared>,
    id: SheetId,
    owner: Option<Object>,
    constructed: bool,
    rules: RuleList,
    _hold: Option<Rc<()>>,
}
impl Host for Sheet {
    fn trace(&self, t: &mut nw_js::heap::Tracer) {
        self.owner.iter().chain(&*self.rules.borrow()).for_each(|o| t.object(o));
    }
    fn clear(&self) {
        self.rules.take();
    }
}
impl Sheet {
    fn read<T>(&self, f: impl FnOnce(&StyleSheet) -> T) -> Option<T> {
        self.s.styles.borrow().sheet(self.id).map(f)
    }
}

/// `cssRules` of a sheet or rule once it was asked for. It follows all changes.
type RuleList = RefCell<Option<Object>>;

struct RuleRef {
    s: Rc<Shared>,
    sheet: Object,
    /// The rule around it.
    parent: Option<Object>,
    /// Among the rules of its parent. `GONE` after its removal.
    index: Cell<usize>,
    rules: RuleList,
    style: RefCell<Option<Object>>,
}
const GONE: usize = usize::MAX;
impl Host for RuleRef {
    fn trace(&self, t: &mut nw_js::heap::Tracer) {
        t.object(&self.sheet);
        self.parent.iter().chain(&*self.rules.borrow()).chain(&*self.style.borrow()).for_each(|o| t.object(o));
    }
    fn clear(&self) {
        self.rules.take();
        self.style.take();
    }
}
impl RuleRef {
    fn place(&self) -> Option<Place> {
        let mut p = place(self.parent.as_ref().unwrap_or(&self.sheet))?;
        p.path.push(Some(self.index.get()).filter(|i| *i != GONE)?);
        Some(p)
    }
    fn read<T>(&self, f: impl FnOnce(&Rule) -> T) -> Option<T> {
        let p = self.place()?;
        self.s.styles.borrow().sheet(p.sheet)?.rule(&p.path).map(f)
    }
}

/// Where a sheet or rule is.
pub struct Place {
    pub sheet: SheetId,
    pub path: Vec<usize>,
}
/// `None` for rules that were removed.
pub fn place(o: &Object) -> Option<Place> {
    match o.host::<Sheet>() {
        Some(s) => Some(Place { sheet: s.id, path: vec![] }),
        None => o.host::<RuleRef>()?.place(),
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
        && o.host::<Sheet>().is_some_and(|sheet| sheet.id == id)
    {
        return Ok(o.into());
    }
    let hold = h.s.styles.borrow_mut().hold_sheet(id);
    let new = Sheet { s: h.s.clone(), id, owner: el.as_object().cloned(), constructed: false, rules: RuleList::default(), _hold: hold };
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

/// `styleSheets` of a document or shadow root, a fresh array-like each time.
pub fn sheets(ctx: &mut Context, s: &Rc<Shared>, root: NodeId) -> R {
    s.styles.borrow_mut().sync_sheets(&mut s.doc_mut());
    let owners = s.styles.borrow().sheet_owners(root);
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
        Rule::StartingStyle(_) => "CSSStartingStyleRule",
        Rule::Layer { .. } => "CSSLayerBlockRule",
        Rule::LayerOrder(_) => "CSSLayerStatementRule",
        Rule::Import(_) => "CSSImportRule",
        Rule::FontFace(_) => "CSSFontFaceRule",
        Rule::Keyframes(_) => "CSSKeyframesRule",
        Rule::Keyframe(_) => "CSSKeyframeRule",
        Rule::Property(_) => "CSSPropertyRule",
        Rule::Page(_) => "CSSPageRule",
        Rule::Other(_) => "CSSRule",
    }
}
/// Rule classes with their `type` numbers.
const RULES: &[(&str, u32)] = &[
    ("CSSStyleRule", 1),
    ("CSSImportRule", 3),
    ("CSSMediaRule", 4),
    ("CSSFontFaceRule", 5),
    ("CSSPageRule", 6),
    ("CSSKeyframesRule", 7),
    ("CSSKeyframeRule", 8),
    ("CSSSupportsRule", 12),
    ("CSSContainerRule", 0),
    ("CSSStartingStyleRule", 0),
    ("CSSLayerBlockRule", 0),
    ("CSSLayerStatementRule", 0),
    ("CSSPropertyRule", 0),
];

/// `cssRules` of a sheet or rule, always the same object.
fn rule_list(ctx: &mut Context, v: &Value) -> R {
    let (s, sheet, parent, list) = match this::<RuleRef>(ctx, v) {
        Ok(r) => (&r.s, &r.sheet, v.as_object(), &r.rules),
        Err(_) => {
            let sheet = this::<Sheet>(ctx, v)?;
            (&sheet.s, v.as_object().expect("a host"), None, &sheet.rules)
        }
    };
    let classes: Vec<_> = {
        let styles = s.styles.borrow();
        let p = place(parent.unwrap_or(sheet));
        let rules = p.and_then(|p| if p.path.is_empty() { styles.sheet(p.sheet).map(|s| &*s.rules) } else { styles.sheet(p.sheet)?.rule(&p.path)?.rules() });
        rules.unwrap_or(&[]).iter().map(rule_class).collect()
    };
    let known = list.borrow().clone();
    let list = match known {
        Some(l) => l,
        None => {
            let l = ctx.new_array(vec![]);
            ctx.set_proto(&l, Some(s.proto("CSSRuleList")))?;
            list.borrow_mut().insert(l).clone()
        }
    };
    // Changes by scripts are already in it.
    if list.array_len() != Some(classes.len() as u32) {
        for (i, class) in classes.iter().enumerate() {
            let rule = new_rule(ctx, s, sheet, parent, i, class);
            ctx.put(&list, i as u32, rule)?;
        }
        ctx.put(&list, "length", classes.len())?;
    }
    Ok(list.into())
}
fn new_rule(ctx: &mut Context, s: &Rc<Shared>, sheet: &Object, parent: Option<&Object>, index: usize, class: &'static str) -> Object {
    let rule = RuleRef { s: s.clone(), sheet: sheet.clone(), parent: parent.cloned(), index: Cell::new(index), rules: RuleList::default(), style: RefCell::default() };
    ctx.new_host(rule, s.proto(class))
}
/// Moves the rules in a list from `from` on by `by`.
fn shift(ctx: &mut Context, list: &Object, from: usize, by: isize) -> JsResult<()> {
    let len = list.array_len().unwrap_or(0) as usize;
    let mut each: Vec<usize> = (from..len).collect();
    if by > 0 {
        each.reverse();
    }
    for i in each {
        let v = ctx.get_v(&list.clone().into(), i as u32)?;
        let to = i.wrapping_add_signed(by);
        if let Some(r) = v.as_object().and_then(|o| o.host::<RuleRef>()) {
            r.index.set(to);
        }
        ctx.put(list, to as u32, v)?;
    }
    Ok(())
}

fn index_error(ctx: &mut Context, index: usize) -> Value {
    exception(ctx, "IndexSizeError", &format!("The index provided ({index}) is larger than the maximum index."))
}
/// `insertRule` of a sheet or rule.
fn insert(ctx: &mut Context, v: &Value, args: &[Value]) -> R {
    let css = str_arg(ctx, args, 0)?;
    let index = u32_arg(ctx, args, 1)? as usize;
    // Rules get objects before the change so that these can follow it.
    let Value::Object(list) = rule_list(ctx, v)? else { return Ok(U) };
    let o = v.as_object().expect("a host");
    let s = shared(ctx);
    let Some(p) = place(o) else { return Err(index_error(ctx, index)) };
    let r = s.styles.borrow_mut().sheet_mut(p.sheet).map(|s| s.insert_rule(&p.path, index, &css));
    s.restyle_soon();
    match r {
        Some(Ok(i)) => {
            shift(ctx, &list, i, 1)?;
            let rules = o.host::<RuleRef>();
            let path = [&p.path[..], &[i]].concat();
            let class = s.styles.borrow().sheet(p.sheet).and_then(|s| s.rule(&path)).map_or("CSSRule", rule_class);
            let rule = new_rule(ctx, &s, rules.map_or(o, |r| &r.sheet), rules.map(|_| o), i, class);
            ctx.put(&list, i as u32, rule)?;
            Ok(i.into())
        }
        Some(Err(RuleError::Syntax)) => Err(exception(ctx, "SyntaxError", &format!("Failed to parse the rule '{css}'."))),
        _ => Err(index_error(ctx, index)),
    }
}
/// `deleteRule` of a sheet or rule.
fn delete(ctx: &mut Context, v: &Value, args: &[Value]) -> R {
    let index = u32_arg(ctx, args, 0)? as usize;
    let Value::Object(list) = rule_list(ctx, v)? else { return Ok(U) };
    let s = shared(ctx);
    let p = place(v.as_object().expect("a host"));
    let r = p.and_then(|p| Some(s.styles.borrow_mut().sheet_mut(p.sheet)?.delete_rule(&p.path, index)));
    s.restyle_soon();
    if !matches!(r, Some(Ok(()))) {
        return Err(index_error(ctx, index));
    }
    forget(ctx, &list, index)?;
    shift(ctx, &list, index + 1, -1)?;
    ctx.put(&list, "length", list.array_len().unwrap_or(1) - 1)?;
    Ok(U)
}
/// The rule at `index` is not part of its sheet any more.
fn forget(ctx: &mut Context, list: &Object, index: usize) -> JsResult<()> {
    let v = ctx.get_v(&list.clone().into(), index as u32)?;
    if let Some(r) = v.as_object().and_then(|o| o.host::<RuleRef>()) {
        r.index.set(GONE);
    }
    Ok(())
}
fn replace(ctx: &mut Context, v: &Value, args: &[Value]) -> R {
    let sheet = this::<Sheet>(ctx, v)?;
    let css = str_arg(ctx, args, 0)?;
    if !sheet.constructed {
        return Err(exception(ctx, "NotAllowedError", "Can't call replaceSync on non-constructed CSSStyleSheets."));
    }
    let list = sheet.rules.borrow().clone();
    if let Some(list) = list {
        (0..list.array_len().unwrap_or(0) as usize).try_for_each(|i| forget(ctx, &list, i))?;
        ctx.put(&list, "length", 0)?;
    }
    let new = StyleSheet::parse(&css, Origin::Author);
    if let Some(old) = sheet.s.styles.borrow_mut().sheet_mut(sheet.id) {
        old.rules = new.rules;
    }
    sheet.s.restyle_soon();
    Ok(U)
}
fn new_sheet(ctx: &mut Context, args: &[Value], nt: Option<&Object>) -> R {
    let proto = ctor_proto(ctx, nt)?;
    let s = shared(ctx);
    let media = opt(ctx, args.at(0), "media")?;
    let mut sheet = StyleSheet::parse("", Origin::Author);
    if let Value::String(m) = media {
        sheet.media = MediaQueryList::parse(&m.to_string());
    }
    let id = s.styles.borrow_mut().create_sheet(sheet);
    let hold = s.styles.borrow_mut().hold_sheet(id);
    Ok(ctx.new_host(Sheet { s, id, owner: None, constructed: true, rules: RuleList::default(), _hold: hold }, proto).into())
}

/// Makes `adoptedStyleSheets` of a document or shadow root take effect.
pub fn adopt(ctx: &mut Context, s: &Rc<Shared>, root: NodeId, list: &[Value]) -> JsResult<()> {
    let mut ids = Vec::new();
    for v in list {
        let sheet = this::<Sheet>(ctx, v)?;
        if !sheet.constructed {
            return Err(exception(ctx, "NotAllowedError", "Can't adopt non-constructed stylesheets."));
        }
        ids.push(sheet.id);
    }
    s.styles.borrow_mut().adopt_sheets(&s.doc(), root, ids);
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

/// `style` of style rules and keyframes.
const STYLE: (&str, nw_js::function::NativeFn, nw_js::function::NativeFn) = (
    "style",
    |ctx, v, _| {
        let r = this::<RuleRef>(ctx, v)?;
        let known = r.style.borrow().clone();
        let style = known.unwrap_or_else(|| crate::style::of_rule(&r.s, v.as_object().expect("a host").clone()));
        *r.style.borrow_mut() = Some(style.clone());
        Ok(style.into())
    },
    |ctx, v, args| {
        let style = ctx.get_v(v, "style")?;
        let css = string(ctx, args.at(0))?;
        if let Value::Object(o) = style {
            ctx.put(&o, "cssText", css)?;
        }
        Ok(U)
    },
);
/// The last keyframe with this key.
fn frame_index(r: &RuleRef, key: &str) -> Option<usize> {
    let key = Keyframe::parse_key(key)?;
    r.read(|r| r.rules()?.iter().rposition(|r| matches!(r, Rule::Keyframe(f) if f.offsets == key)))?
}

pub fn setup(ctx: &mut Context, s: &Rc<Shared>) {
    list_class(ctx, s, "StyleSheetList");
    list_class(ctx, s, "CSSRuleList");
    let base = class(ctx, "StyleSheet", None, 0, illegal);
    let c = class(ctx, "CSSStyleSheet", Some((&base.0, &base.1)), 0, new_sheet);
    let p = &c.1;
    let rules: nw_js::function::NativeFn = |ctx, v, _| rule_list(ctx, v);
    getters(
        ctx,
        p,
        &[
            ("type", |_, _, _| Ok(js_str("text/css"))),
            ("ownerNode", |ctx, v, _| {
                let sheet = this::<Sheet>(ctx, v)?;
                sheet.s.styles.borrow_mut().sync_sheets(&mut sheet.s.doc_mut());
                let owned = sheet.s.styles.borrow().sheet_owner(sheet.id).is_some();
                Ok(sheet.owner.clone().filter(|_| owned).map_or(Value::Null, Value::Object))
            }),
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
                if let Some(x) = sheet.s.styles.borrow_mut().sheet_mut(sheet.id) {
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
            ("insertRule", 1, insert),
            ("deleteRule", 1, delete),
            ("addRule", 1, |ctx, v, args| {
                let css = format!("{} {{ {} }}", str_arg(ctx, args, 0)?, str_arg(ctx, args, 1)?);
                let sheet = this::<Sheet>(ctx, v)?;
                let n = sheet.read(|s| s.rules.len()).unwrap_or(0);
                insert(ctx, v, &[js_str(&css), n.into()])?;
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
                Ok(r.place().map_or(Value::Null, |_| r.sheet.clone().into()))
            }),
            ("parentRule", |ctx, v, _| {
                let r = this::<RuleRef>(ctx, v)?;
                Ok(r.parent.clone().filter(|_| r.index.get() != GONE).map_or(Value::Null, Value::Object))
            }),
            ("cssRules", |ctx, v, _| {
                let r = this::<RuleRef>(ctx, v)?;
                if r.read(|r| r.rules().is_some()) != Some(true) {
                    return Ok(U);
                }
                rule_list(ctx, v)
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
            ("insertRule", 1, insert),
            ("deleteRule", 1, delete),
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
                    if let Some(p) = r.place()
                        && let Some(Rule::Style(x)) = r.s.styles.borrow_mut().sheet_mut(p.sheet).and_then(|s| s.rule_mut(&p.path))
                    {
                        x.set_selector_text(&css);
                    }
                    r.s.restyle_soon();
                    Ok(U)
                },
            ),
            STYLE,
        ],
    );
    let frame = s.proto("CSSKeyframeRule");
    let key_text: (&str, nw_js::function::NativeFn, nw_js::function::NativeFn) = (
        "keyText",
        |ctx, v, _| {
            let text = this::<RuleRef>(ctx, v)?.read(|r| if let Rule::Keyframe(f) = r { f.key_text() } else { String::new() });
            Ok(js_str(&text.unwrap_or_default()))
        },
        |ctx, v, args| {
            let css = string(ctx, args.at(0))?;
            let r = this::<RuleRef>(ctx, v)?;
            let Some(offsets) = Keyframe::parse_key(&css) else {
                return Err(exception(ctx, "SyntaxError", &format!("The key '{css}' is invalid and cannot be parsed")));
            };
            if let Some(p) = r.place()
                && let Some(Rule::Keyframe(f)) = r.s.styles.borrow_mut().sheet_mut(p.sheet).and_then(|s| s.rule_mut(&p.path))
            {
                f.offsets = offsets;
            }
            r.s.restyle_soon();
            Ok(U)
        },
    );
    accessors(ctx, &frame, &[key_text, STYLE]);
    let frames = s.proto("CSSKeyframesRule");
    getters(ctx, &frames, &[("length", |ctx, v, _| Ok(this::<RuleRef>(ctx, v)?.read(|r| r.rules().map_or(0, |l| l.len())).unwrap_or(0).into()))]);
    methods(
        ctx,
        &frames,
        &[
            ("appendRule", 1, |ctx, v, args| {
                let css = str_arg(ctx, args, 0)?;
                let n = ctx.get_v(v, "length")?;
                // Unlike `insertRule`, this ignores invalid ones.
                let _ = insert(ctx, v, &[js_str(&css), n]);
                Ok(U)
            }),
            ("findRule", 1, |ctx, v, args| {
                let css = str_arg(ctx, args, 0)?;
                let Some(i) = frame_index(this::<RuleRef>(ctx, v)?, &css) else { return Ok(Value::Null) };
                let list = rule_list(ctx, v)?;
                ctx.get_v(&list, i as u32)
            }),
            ("deleteRule", 1, |ctx, v, args| {
                let css = str_arg(ctx, args, 0)?;
                match frame_index(this::<RuleRef>(ctx, v)?, &css) {
                    Some(i) => delete(ctx, v, &[i.into()]),
                    None => Ok(U),
                }
            }),
        ],
    );
    s.classes.borrow_mut().insert("CSSRule", base.1);

    let css = ctx.new_object();
    methods(ctx, &css, &[("supports", 1, css_supports), ("escape", 1, css_escape)]);
    crate::script::members(ctx, &css, "highlight", "", "highlights");
    ctx.def(&ctx.global(), "CSS", css, nw_js::HIDDEN);
}
