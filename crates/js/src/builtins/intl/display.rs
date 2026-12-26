//! `Intl.DisplayNames` and `Intl.supportedValuesOf`.

use super::data::Data;
use super::locale::{Tag, is_language, is_region, is_script, is_type};
use super::*;
use crate::builtins::tz;

struct DisplayNames {
    locale: String,
    data: Rc<Data>,
    style: &'static str,
    ty: &'static str,
    fallback: &'static str,
    language_display: &'static str,
}
impl Host for DisplayNames {}

const FIELDS: [&str; 12] = [
    "era", "year", "quarter", "month", "weekOfYear", "weekday", "day", "dayPeriod", "hour", "minute", "second", "timeZoneName",
];

impl DisplayNames {
    fn of(&self, ctx: &mut Context, code: String) -> JsResult<Option<String>> {
        let invalid = |ctx: &mut Context| ctx.range_error(&format!("Invalid argument to Intl.DisplayNames.prototype.of: {code}"));
        let short = |kind: &str, code: &str| {
            let own = if self.style == "long" { None } else { self.data.get(&format!("{kind}s.{code}")) };
            own.or_else(|| self.data.get(&format!("{kind}.{code}"))).map(String::from)
        };
        let (name, code) = match self.ty {
            "language" => {
                let ok = code.split('-').next().is_some_and(is_language) && !code.contains("-u-") && !code.contains("-t-") && !code.contains("-x-");
                let Some(tag) = Tag::parse(&code).filter(|t| ok && t.to_string() == t.base()) else { return Err(invalid(ctx)) };
                (self.language(&tag), tag.base())
            }
            "region" => {
                if !is_region(&code) {
                    return Err(invalid(ctx));
                }
                let code = code.to_ascii_uppercase();
                (short("r", &code), code)
            }
            "script" => {
                if !is_script(&code) {
                    return Err(invalid(ctx));
                }
                let code = code[..1].to_ascii_uppercase() + &code[1..].to_ascii_lowercase();
                (self.data.get(&format!("s.{code}")).map(String::from), code)
            }
            "currency" => {
                if code.len() != 3 || !code.bytes().all(|c| c.is_ascii_alphabetic()) {
                    return Err(invalid(ctx));
                }
                let code = code.to_ascii_uppercase();
                let sign = |i| Some(self.data.item(&format!("sign.{code}"), i)).filter(|s| !s.is_empty());
                let name = match self.style {
                    "long" => Some(self.data.item(&format!("cur.{code}"), 0)).filter(|s| !s.is_empty()),
                    "short" => sign(0),
                    _ => sign(1),
                };
                (name.map(String::from), code)
            }
            "calendar" => {
                if !is_type(&code) {
                    return Err(invalid(ctx));
                }
                let code = code.to_ascii_lowercase();
                let known = if code == "gregory" { "gregorian" } else { &code };
                (self.data.get(&format!("c.{known}")).map(String::from), code)
            }
            _ => {
                if !FIELDS.contains(&code.as_str()) {
                    return Err(invalid(ctx));
                }
                (self.data.get(&format!("field.{}.{code}", self.style)).map(String::from), code)
            }
        };
        Ok(name.or_else(|| (self.fallback == "code").then_some(code)))
    }

    /// Such as `American English`, or `English (United States)`.
    fn language(&self, tag: &Tag) -> Option<String> {
        let name = |s: &str| {
            let short = if self.style == "long" { None } else { self.data.get(&format!("ls.{s}")) };
            short.or_else(|| self.data.get(&format!("l.{s}")))
        };
        let (l, s, r) = (&tag.language, &tag.script, &tag.region);
        let dialect = |parts: &[&String]| {
            if self.language_display != "dialect" || parts.iter().any(|p| p.is_empty()) {
                return None;
            }
            name(&parts.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("-"))
        };
        let (name, script, region) = if let Some(n) = dialect(&[l, s, r]) {
            (n, "", "")
        } else if let Some(n) = dialect(&[l, s]) {
            (n, "", r.as_str())
        } else if let Some(n) = dialect(&[l, r]) {
            (n, s.as_str(), "")
        } else {
            (name(l)?, s.as_str(), r.as_str())
        };
        let mut more = Vec::new();
        for (kind, code) in [("s", script), ("r", region)] {
            if !code.is_empty() {
                more.push(self.data.get(&format!("{kind}.{code}")).unwrap_or(code).to_string());
            }
        }
        more.extend(tag.variants.iter().map(|v| v.to_ascii_uppercase()));
        let Some(more) = more.into_iter().reduce(|a, b| self.data.item("names", 1).replace("{0}", &a).replace("{1}", &b)) else {
            return Some(name.into());
        };
        Some(self.data.item("names", 0).replace("{0}", name).replace("{1}", &more))
    }
}

pub(super) fn init(ctx: &mut Context, intl: &Object) {
    let ctor: NativeCtor = |ctx, a, nt| {
        require_new(ctx, nt)?;
        let proto = ctx.proto_from_ctor(nt, I::IntlDisplayNamesP)?;
        let list = locale::locale_list(ctx, a.at(0))?;
        if !a.at(1).is_object() {
            return Err(ctx.type_error("Options must be an object"));
        }
        let o = options_object(ctx, a.at(1))?;
        locale::matcher(ctx, &o)?;
        let style = choice(ctx, &o, "style", &["narrow", "short", "long"], "long")?;
        let types = ["language", "region", "script", "currency", "calendar", "dateTimeField"];
        let Some(ty) = pick(ctx, &o, "type", &types)? else {
            return Err(ctx.type_error("Required option \"type\" must not be undefined"));
        };
        let fallback = choice(ctx, &o, "fallback", &["code", "none"], "code")?;
        let language_display = choice(ctx, &o, "languageDisplay", &["dialect", "standard"], "dialect")?;
        let r = locale::resolve(&list, Vec::new());
        let names = DisplayNames { locale: r.locale, data: r.data, style, ty, fallback, language_display };
        Ok(ctx.new_host(names, proto).into())
    };
    class(
        ctx,
        intl,
        "DisplayNames",
        I::IntlDisplayNamesP,
        (2, ctor),
        &[
            ("of", 1, |ctx, t, a| {
                let f = this_host::<DisplayNames>(ctx, t)?;
                let code = ctx.to_string(a.at(0))?.to_string();
                Ok(f.of(ctx, code)?.map_or(Value::Undefined, Value::from))
            }),
            ("resolvedOptions", 0, |ctx, t, _| {
                let f = this_host::<DisplayNames>(ctx, t)?;
                let mut fields = vec![
                    ("locale", f.locale.as_str().into()),
                    ("style", f.style.into()),
                    ("type", f.ty.into()),
                    ("fallback", f.fallback.into()),
                ];
                if f.ty == "language" {
                    fields.push(("languageDisplay", f.language_display.into()));
                }
                Ok(record(ctx, fields))
            }),
        ],
    );
}

pub(super) fn supported_values(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let key = ctx.to_string(args.at(0))?.to_string();
    let words = |l: &[&str]| l.iter().map(|s| s.to_string()).collect();
    let mut list: Vec<String> = match key.as_str() {
        "calendar" => words(&date::CALENDARS),
        "collation" => words(&["eor"]),
        "currency" => Data::of(&locale::default_tag()).all_keys("cur."),
        "numberingSystem" => Data::common().all_keys("digits."),
        "timeZone" => tz::primary_names(),
        "unit" => words(&number::UNITS),
        _ => return Err(ctx.range_error(&format!("Invalid key : {key}"))),
    };
    list.sort();
    Ok(ctx.new_array(list.into_iter().map(Value::from).collect()).into())
}
