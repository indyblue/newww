//! `Intl.RelativeTimeFormat`.

use super::number::{Digits, Num, NumberFormat};
use super::*;

struct RelativeFormat {
    style: &'static str,
    auto: bool,
    number: NumberFormat,
}
impl Host for RelativeFormat {}

const UNITS: [&str; 8] = ["second", "minute", "hour", "day", "week", "month", "quarter", "year"];

/// The parts and the unit.
fn relative_parts(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<(Parts, &'static str)> {
    let f = this_host::<RelativeFormat>(ctx, this)?;
    let n = ctx.to_number(args.at(0))?;
    let unit = ctx.to_string(args.at(1))?.to_string();
    let Some(unit) = UNITS.into_iter().find(|u| *u == unit.strip_suffix('s').unwrap_or(&unit)) else {
        return Err(ctx.range_error(&format!("Invalid unit argument for format() '{unit}'")));
    };
    if !n.is_finite() {
        return Err(ctx.range_error("Invalid time value"));
    }
    let data = &f.number.data;
    if f.auto
        && let Some(s) = data.field(&format!("rel.{}.{unit}", f.style), &convert::number_to_string(n))
    {
        return Ok((vec![("literal", s.into())], unit));
    }
    let direction = if n.is_sign_negative() { "past" } else { "future" };
    let Num::Finite(_, d) = Num::new(n) else { return Ok((Vec::new(), unit)) };
    let category = f.number.rules.select(&f.number.digits.round(&d, false), 0);
    let pattern = data.form(&format!("{direction}.{}.{unit}", f.style), category);
    Ok((fill(pattern, "literal", [f.number.parts(&Num::Finite(false, d)), Vec::new()]), unit))
}

pub(super) fn init(ctx: &mut Context, intl: &Object) {
    let ctor: NativeCtor = |ctx, a, nt| {
        require_new(ctx, nt)?;
        let list = locale::locale_list(ctx, a.at(0))?;
        let o = options(ctx, a.at(1))?;
        locale::matcher(ctx, &o)?;
        let wish = numbers_wish(ctx, &o)?;
        let r = locale::resolve(&list, vec![wish]);
        let style = choice(ctx, &o, "style", &["long", "short", "narrow"], "long")?;
        let auto = choice(ctx, &o, "numeric", &["always", "auto"], "always")? == "auto";
        let numbers = r.values.into_iter().next().flatten();
        let number = NumberFormat::plain(r.locale, &r.tag, r.data, numbers, Digits::fraction(0, 3));
        instance(ctx, nt, I::IntlRelativeTimeFormatP, RelativeFormat { style, auto, number })
    };
    class(
        ctx,
        intl,
        "RelativeTimeFormat",
        I::IntlRelativeTimeFormatP,
        (0, ctor),
        &[
            ("format", 2, |ctx, t, a| Ok(join(&relative_parts(ctx, t, a)?.0).into())),
            ("formatToParts", 2, |ctx, t, a| {
                let (parts, unit) = relative_parts(ctx, t, a)?;
                Ok(parts_with_unit(ctx, parts.into_iter().map(|(t, v)| (t, v, if t == "literal" { "" } else { unit }))))
            }),
            ("resolvedOptions", 0, |ctx, t, _| {
                let f = this_host::<RelativeFormat>(ctx, t)?;
                Ok(record(
                    ctx,
                    vec![
                        ("locale", f.number.locale.as_str().into()),
                        ("style", f.style.into()),
                        ("numeric", if f.auto { "auto" } else { "always" }.into()),
                        ("numberingSystem", f.number.numbers.as_str().into()),
                    ],
                ))
            }),
        ],
    );
}

/// Parts with the unit they belong to, if that is not empty.
pub(super) fn parts_with_unit(ctx: &Context, parts: impl Iterator<Item = (&'static str, String, &'static str)>) -> Value {
    let part = |(t, v, unit): (&'static str, String, &'static str)| {
        let mut fields = vec![("type", t.into()), ("value", v.into())];
        if !unit.is_empty() {
            fields.push(("unit", unit.into()));
        }
        record(ctx, fields)
    };
    ctx.new_array(parts.map(part).collect()).into()
}
