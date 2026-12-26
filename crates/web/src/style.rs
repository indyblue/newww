//! `CSSStyleDeclaration`: inline styles, computed styles and the styles of rules.

use crate::bind::*;
use crate::shared::*;
use nw_dom::properties::{PropertyId, css_name, js_name, property_names};
use nw_dom::stylesheet::DeclarationBlock;
use nw_dom::{NodeId, PseudoElement, SheetId};
use nw_js::heap::Tracer;
use nw_js::{ALL, Args, CONFIGURABLE, Context, ENUMERABLE, Exotic, Host, JsResult, Object, Prop, PropKey, Value};
use std::rc::Rc;

enum Source {
    Inline(Object),
    Computed(Object, Option<PseudoElement>),
    Rule(SheetId, Vec<usize>),
}
struct Declaration {
    s: Rc<Shared>,
    source: Source,
}

impl Host for Declaration {
    fn trace(&self, t: &mut Tracer) {
        if let Source::Inline(o) | Source::Computed(o, _) = &self.source {
            t.object(o);
        }
    }
    fn exotic(&self) -> Option<&dyn Exotic> {
        Some(self)
    }
}

fn id_of(o: &Object) -> NodeId {
    o.host::<NodeHost>().expect("owner is a node").id
}

impl Declaration {
    fn read<T>(&self, f: impl FnOnce(&DeclarationBlock) -> T) -> Option<T> {
        match &self.source {
            Source::Inline(o) => self.s.doc().element(id_of(o))?.inline_style().map(f),
            Source::Rule(id, path) => match self.s.styles.borrow().sheet(*id)?.rule(path)? {
                nw_dom::stylesheet::Rule::Style(r) => Some(f(&r.style)),
                _ => None,
            },
            Source::Computed(..) => None,
        }
    }
    fn edit(&self, ctx: &mut Context, f: impl FnOnce(&mut DeclarationBlock) -> bool) -> JsResult<()> {
        match &self.source {
            Source::Inline(o) => {
                self.s.doc_mut().update_inline_style(id_of(o), f);
                self.s.touch(ctx);
            }
            Source::Rule(id, path) => {
                if let Some(b) = self.s.styles.borrow_mut().sheet_mut(*id).and_then(|s| s.rule_style_mut(path)) {
                    f(b);
                }
                self.s.restyle_soon();
            }
            Source::Computed(..) => {
                return Err(exception(ctx, "NoModificationAllowedError", "These styles are computed, and therefore read-only."));
            }
        }
        Ok(())
    }
    fn get(&self, name: &str) -> String {
        match &self.source {
            Source::Computed(o, pseudo) => crate::view::computed_value(&self.s, id_of(o), *pseudo, name),
            _ => self.read(|b| b.get(name)).unwrap_or_default(),
        }
    }
    fn len(&self) -> usize {
        match &self.source {
            Source::Computed(..) => property_names().count(),
            _ => self.read(|b| b.len()).unwrap_or(0),
        }
    }
    fn item(&self, i: usize) -> Option<String> {
        match &self.source {
            Source::Computed(..) => property_names().nth(i).map(str::to_owned),
            _ => self.read(|b| b.item(i).map(str::to_owned)).flatten(),
        }
    }
}

/// The CSS property a JS property name stands for.
fn property(key: &PropKey) -> Option<String> {
    let PropKey::Atom(a) = key else { return None };
    if !a.is_string() || a.as_str().is_empty() || !matches!(a.as_str().at(0), 0x2d | 0x41..=0x5a | 0x61..=0x7a) {
        return None;
    }
    let name = css_name(&a.as_str().to_string());
    PropertyId::from_name(&name).map(|_| name)
}

impl Exotic for Declaration {
    fn get_own(&self, _: &mut Context, _: &Object, key: &PropKey) -> JsResult<Option<Prop>> {
        if let PropKey::Index(i) = key {
            return Ok(self.item(*i as usize).map(|n| Prop::data(n, ENUMERABLE | CONFIGURABLE)));
        }
        Ok(property(key).map(|name| Prop::data(self.get(&name), ALL)))
    }
    fn set(&self, ctx: &mut Context, _: &Object, key: &PropKey, v: &Value) -> JsResult<Option<bool>> {
        let Some(name) = property(key) else { return Ok(None) };
        let v = string_or_empty(ctx, v)?;
        self.edit(ctx, |b| b.set(&name, &v, false))?;
        Ok(Some(true))
    }
    fn delete(&self, _: &mut Context, _: &Object, key: &PropKey) -> JsResult<Option<bool>> {
        Ok(property(key).map(|_| false))
    }
    fn keys(&self, _: &mut Context, _: &Object) -> JsResult<Vec<PropKey>> {
        let indexes = (0..self.len() as u32).map(PropKey::Index);
        Ok(indexes.chain(property_names().map(|n| PropKey::from(js_name(n).as_str()))).collect())
    }
}

fn new(s: &Rc<Shared>, source: Source) -> Object {
    let d = Declaration { s: s.clone(), source };
    Object::new(nw_js::Kind::Host(Box::new(d)), Some(s.proto("CSSStyleDeclaration")))
}
/// `element.style`
pub fn inline(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let o = h.extra().style.clone();
    Ok(o.unwrap_or_else(|| {
        let new = new(&h.s, Source::Inline(this.as_object().unwrap().clone()));
        h.extra().style.insert(new).clone()
    })
    .into())
}
pub fn of_rule(s: &Rc<Shared>, sheet: SheetId, path: Vec<usize>) -> Object {
    new(s, Source::Rule(sheet, path))
}

fn get_computed_style(ctx: &mut Context, _: &Value, args: &[Value]) -> R {
    let h = this_element(ctx, args.at(0))?;
    let pseudo = if args.at(1).is_nullish() { None } else { Some(string(ctx, &args[1])?) };
    let pseudo = match pseudo.as_deref().map(|p| p.trim_start_matches(':')) {
        Some("before") => Some(PseudoElement::Before),
        Some("after") => Some(PseudoElement::After),
        Some("placeholder") => Some(PseudoElement::Placeholder),
        Some("marker") => Some(PseudoElement::Marker),
        Some("selection") => Some(PseudoElement::Selection),
        _ => None,
    };
    Ok(new(&h.s, Source::Computed(args[0].as_object().unwrap().clone(), pseudo)).into())
}

fn this_style<'a>(ctx: &mut Context, this: &'a Value) -> JsResult<&'a Declaration> {
    this.as_object().and_then(|o| o.host::<Declaration>()).ok_or_else(|| ctx.type_error("Illegal invocation"))
}
/// Property name argument: custom properties keep their case.
fn name_arg(ctx: &mut Context, args: &[Value]) -> JsResult<String> {
    let n = str_arg(ctx, args, 0)?;
    Ok(if n.starts_with("--") { n } else { n.to_ascii_lowercase() })
}

pub fn setup(ctx: &mut Context, s: &Rc<Shared>) {
    let c = class(ctx, "CSSStyleDeclaration", None, 0, illegal);
    let p = &c.1;
    getters(
        ctx,
        p,
        &[("length", |ctx, this, _| Ok(this_style(ctx, this)?.len().into())), ("parentRule", |_, _, _| Ok(Value::Null))],
    );
    accessors(
        ctx,
        p,
        &[(
            "cssText",
            |ctx, this, _| Ok(js_str(&this_style(ctx, this)?.read(|b| b.css_text()).unwrap_or_default())),
            |ctx, this, args| {
                let css = string_or_empty(ctx, args.at(0))?;
                let new = DeclarationBlock::parse(&css);
                this_style(ctx, this)?.edit(ctx, |b| {
                    *b = new;
                    true
                })?;
                Ok(U)
            },
        )],
    );
    methods(
        ctx,
        p,
        &[
            ("getPropertyValue", 1, |ctx, this, args| {
                let d = this_style(ctx, this)?;
                let name = name_arg(ctx, args)?;
                Ok(js_str(&d.get(&name)))
            }),
            ("getPropertyPriority", 1, |ctx, this, args| {
                let d = this_style(ctx, this)?;
                let name = name_arg(ctx, args)?;
                Ok(js_str(if d.read(|b| b.is_important(&name)) == Some(true) { "important" } else { "" }))
            }),
            ("setProperty", 2, |ctx, this, args| {
                let d = this_style(ctx, this)?;
                need(ctx, args, 2)?;
                let (name, v) = (name_arg(ctx, args)?, string_or_empty(ctx, &args[1])?);
                let priority = if args.at(2).is_nullish() { String::new() } else { string(ctx, &args[2])? };
                if priority.is_empty() || priority.eq_ignore_ascii_case("important") {
                    d.edit(ctx, |b| b.set(&name, &v, !priority.is_empty()))?;
                }
                Ok(U)
            }),
            ("removeProperty", 1, |ctx, this, args| {
                let d = this_style(ctx, this)?;
                let name = name_arg(ctx, args)?;
                let old = d.get(&name);
                d.edit(ctx, |b| b.remove(&name))?;
                Ok(js_str(&old))
            }),
            ("item", 1, |ctx, this, args| {
                let i = u32_arg(ctx, args, 0)?;
                Ok(js_str(&this_style(ctx, this)?.item(i as usize).unwrap_or_default()))
            }),
        ],
    );
    crate::collection::array_like(ctx, p, false);
    s.classes.borrow_mut().insert("CSSStyleDeclaration", c.1);
    methods(ctx, &ctx.global(), &[("getComputedStyle", 1, get_computed_style)]);
}
