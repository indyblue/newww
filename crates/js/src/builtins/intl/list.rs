//! `Intl.ListFormat`.

use super::data::Data;
use super::*;

pub(super) struct ListFormat {
    locale: String,
    data: Rc<Data>,
    ty: &'static str,
    style: &'static str,
}
impl Host for ListFormat {}

impl ListFormat {
    pub fn units(locale: String, data: Rc<Data>, style: &'static str) -> ListFormat {
        ListFormat { locale, data, ty: "unit", style }
    }

    /// Joins items, each of several parts.
    pub fn join(&self, items: Vec<Parts>) -> Parts {
        let kind = match self.ty {
            "conjunction" => "standard",
            "disjunction" => "or",
            _ => "unit",
        };
        let style = if self.style == "long" { String::new() } else { format!("-{}", self.style) };
        let key = format!("list.{kind}{style}");
        let last = items.len().saturating_sub(1);
        let mut items = items.into_iter().enumerate();
        let Some((_, mut out)) = items.next() else { return Vec::new() };
        for (i, item) in items {
            let pattern = match i {
                1 if last == 1 => 3,
                1 => 0,
                i if i == last => 2,
                _ => 1,
            };
            let pattern = self.data.item(&key, pattern);
            let pattern = if self.locale.starts_with("es") { spanish(pattern, &join(&item)) } else { pattern.into() };
            out = fill(&pattern, "literal", [out, item]);
        }
        out
    }
}

/// `y` turns into `e` before an i, and `o` into `u` before an o.
fn spanish(pattern: &str, next: &str) -> String {
    let next = next.to_lowercase();
    let sound = next.strip_prefix('h').unwrap_or(&next);
    let diphthong = next.starts_with("hi") && matches!(next.chars().nth(2), Some('a' | 'e'));
    if sound.starts_with(['i', 'í']) && !diphthong {
        return pattern.replace(" y ", " e ");
    }
    if sound.starts_with(['o', 'ó', '8']) || next == "11" {
        return pattern.replace(" o ", " u ");
    }
    pattern.into()
}

fn list_parts(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Parts> {
    let f = this_host::<ListFormat>(ctx, this)?;
    let mut items = Vec::new();
    if !args.at(0).is_undefined() {
        ctx.for_each_of(args.at(0), |ctx, v| match &v {
            Value::String(s) => {
                items.push(vec![("element", s.to_string())]);
                Ok(())
            }
            _ => Err(ctx.type_error("Iterable yielded a value that is not a string")),
        })?;
    }
    Ok(f.join(items))
}

pub(super) fn init(ctx: &mut Context, intl: &Object) {
    let ctor: NativeCtor = |ctx, a, nt| {
        require_new(ctx, nt)?;
        let list = locale::locale_list(ctx, a.at(0))?;
        let o = options_object(ctx, a.at(1))?;
        locale::matcher(ctx, &o)?;
        let ty = choice(ctx, &o, "type", &["conjunction", "disjunction", "unit"], "conjunction")?;
        let style = choice(ctx, &o, "style", &["long", "short", "narrow"], "long")?;
        let r = locale::resolve(&list, Vec::new());
        instance(ctx, nt, I::IntlListFormatP, ListFormat { locale: r.locale, data: r.data, ty, style })
    };
    class(
        ctx,
        intl,
        "ListFormat",
        I::IntlListFormatP,
        (0, ctor),
        &[
            ("format", 1, |ctx, t, a| Ok(join(&list_parts(ctx, t, a)?).into())),
            ("formatToParts", 1, |ctx, t, a| {
                let p = list_parts(ctx, t, a)?;
                Ok(parts_array(ctx, &p))
            }),
            ("resolvedOptions", 0, |ctx, t, _| {
                let f = this_host::<ListFormat>(ctx, t)?;
                let fields = vec![("locale", f.locale.as_str().into()), ("type", f.ty.into()), ("style", f.style.into())];
                Ok(record(ctx, fields))
            }),
        ],
    );
}
