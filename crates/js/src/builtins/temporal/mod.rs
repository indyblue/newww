//! `Temporal`, for the ISO calendar and the system's time zones.

mod duration;
mod instant;
mod iso;
mod options;
mod parse;
mod plain;
mod relative;
mod zone;
mod zoned;

use super::intl::Moment;
use crate::function::{NativeCtor, NativeFn};
use crate::*;
use iso::*;
pub(super) use iso::Rounding;
use num_bigint::BigInt;
use num_traits::ToPrimitive;
use zone::TimeZone;

/// What an object of `Temporal` holds.
#[derive(Clone)]
enum Item {
    Instant(i128),
    Zoned(Zoned),
    DateTime(DateTime),
    Date(Date),
    /// Nanoseconds from midnight.
    Time(i128),
    /// The first of the month, as a rule.
    YearMonth(Date),
    /// In 1972, as a rule.
    MonthDay(Date),
    Duration(Duration),
}
impl Host for Item {}

#[derive(Clone)]
struct Zoned {
    ns: i128,
    zone: TimeZone,
}
impl Zoned {
    fn local(&self) -> DateTime {
        self.zone.local_time(self.ns)
    }
}

/// Gets the content of `this`, which has to be of one kind.
macro_rules! this {
    ($ctx:expr, $this:expr, $kind:ident) => {
        match $crate::builtins::temporal::item($this) {
            Some($crate::builtins::temporal::Item::$kind(x)) => x.clone(),
            _ => return Err($ctx.type_error(concat!("this is not a Temporal ", stringify!($kind)))),
        }
    };
}
use this;

fn item(v: &Value) -> Option<&Item> {
    v.as_object()?.host::<Item>()
}
/// The time that a value stands for, for `Intl`.
pub(super) fn moment(v: &Value) -> Option<(f64, Moment)> {
    item(v)?.moment()
}
/// The parts of a duration, or of what can be made one.
pub(super) fn duration_record(ctx: &mut Context, v: &Value) -> JsResult<[f64; 10]> {
    Ok(duration::to_duration(ctx, v)?.0)
}

impl Context {
    /// Failures of calculations are RangeErrors.
    fn ranged<T>(&mut self, r: Res<T>) -> JsResult<T> {
        r.map_err(|e| self.range_error(e))
    }
}

impl Item {
    fn proto(&self) -> I {
        match self {
            Item::Instant(_) => I::TemporalInstantP,
            Item::Zoned(_) => I::TemporalZonedDateTimeP,
            Item::DateTime(_) => I::TemporalPlainDateTimeP,
            Item::Date(_) => I::TemporalPlainDateP,
            Item::Time(_) => I::TemporalPlainTimeP,
            Item::YearMonth(_) => I::TemporalPlainYearMonthP,
            Item::MonthDay(_) => I::TemporalPlainMonthDayP,
            Item::Duration(_) => I::TemporalDurationP,
        }
    }
    /// Checks the range, then makes an object.
    fn create(self, ctx: &mut Context, new_target: Option<&Object>) -> JsResult<Value> {
        let ok = match &self {
            Item::Instant(ns) => check_instant(*ns).map(drop),
            Item::Zoned(z) => check_instant(z.ns).map(drop),
            Item::DateTime(t) => t.check().map(drop),
            Item::Date(d) | Item::MonthDay(d) => d.check().map(drop),
            // Not all of the first and last month is in range.
            Item::YearMonth(d) if ((-271_821, 4)..=(275_760, 9)).contains(&(d.year, d.month)) => Ok(()),
            Item::YearMonth(_) => Err(RANGE),
            Item::Time(_) | Item::Duration(_) => Ok(()),
        };
        ctx.ranged(ok)?;
        let proto = ctx.proto_from_ctor(new_target, self.proto())?;
        Ok(ctx.new_host(self, proto).into())
    }
    fn value(self, ctx: &mut Context) -> JsResult<Value> {
        self.create(ctx, None)
    }
    /// The time in milliseconds, as if it were in UTC if it has no zone.
    fn moment(&self) -> Option<(f64, Moment)> {
        let noon = |d: &Date| d.at(DAY / 2).utc();
        let (ns, kind) = match self {
            Item::Instant(ns) => (*ns, Moment::Instant),
            Item::Zoned(z) => (z.ns, Moment::Zoned),
            Item::DateTime(t) => (t.utc(), Moment::PlainDateTime),
            Item::Date(d) => (noon(d), Moment::PlainDate),
            Item::Time(t) => (*t, Moment::PlainTime),
            Item::YearMonth(d) => (noon(d), Moment::PlainYearMonth),
            Item::MonthDay(d) => (noon(d), Moment::PlainMonthDay),
            Item::Duration(_) => return None,
        };
        Some((ns.div_euclid(Unit::Millisecond.len()) as f64, kind))
    }
}

/// Makes a class: its constructor, prototype and functions of the constructor.
fn class(
    ctx: &mut Context,
    temporal: &Object,
    name: &str,
    id: I,
    (len, ctor): (u32, NativeCtor),
    statics: &[(&str, u32, NativeFn)],
    methods: &[(&str, u32, NativeFn)],
) -> Object {
    let proto = Object::new(Kind::Ordinary, Some(ctx.intr(I::ObjectP)));
    ctx.realm.set_intr(id, &proto);
    let ctor = ctx.new_ctor(name, len, ctor);
    ctx.link_class(&ctor, &proto);
    ctx.def(temporal, name, &ctor, HIDDEN);
    ctx.methods(&ctor, statics);
    ctx.methods(&proto, methods);
    ctx.method(&proto, "valueOf", 0, |ctx, _, _| {
        Err(ctx.type_error("Temporal objects cannot be converted to numbers; use compare() or equals()"))
    });
    ctx.def(&proto, Sym::ToStringTag, format!("Temporal.{name}"), CONFIG);
    proto
}
fn require_new(ctx: &mut Context, new_target: Option<&Object>) -> JsResult<()> {
    if new_target.is_some() { Ok(()) } else { Err(ctx.type_error("Constructor requires 'new'")) }
}

/// Getters of the parts of a date, a time or both, each given what `$local` makes of `this`.
macro_rules! getters {
    ($ctx:expr, $proto:expr, $local:expr, $($name:literal $f:expr;)*) => {
        $($ctx.getter(&$proto, $name, |ctx, this, _| {
            let local = $local(ctx, this)?;
            let f: fn($crate::builtins::temporal::iso::DateTime) -> Value = $f;
            Ok(f(local))
        });)*
    };
}
macro_rules! month_getters {
    ($ctx:expr, $proto:expr, $local:expr) => {
        getters!($ctx, $proto, $local,
            "calendarId" |_| "iso8601".into();
            "era" |_| Value::Undefined;
            "eraYear" |_| Value::Undefined;
            "year" |t| t.date.year.into();
            "month" |t| t.date.month.into();
            "monthCode" |t| month_code(t.date).into();
            "daysInMonth" |t| days_in_month(t.date.year, t.date.month).into();
            "daysInYear" |t| t.date.days_in_year().into();
            "monthsInYear" |_| 12.into();
            "inLeapYear" |t| is_leap(t.date.year).into();
        )
    };
}
macro_rules! date_getters {
    ($ctx:expr, $proto:expr, $local:expr) => {
        month_getters!($ctx, $proto, $local);
        getters!($ctx, $proto, $local,
            "day" |t| t.date.day.into();
            "dayOfWeek" |t| t.date.weekday().into();
            "dayOfYear" |t| t.date.day_of_year().into();
            "weekOfYear" |t| t.date.week().0.into();
            "yearOfWeek" |t| t.date.week().1.into();
            "daysInWeek" |_| 7.into();
        )
    };
}
macro_rules! time_getters {
    ($ctx:expr, $proto:expr, $local:expr) => {
        getters!($ctx, $proto, $local,
            "hour" |t| time_parts(t.time)[0].into();
            "minute" |t| time_parts(t.time)[1].into();
            "second" |t| time_parts(t.time)[2].into();
            "millisecond" |t| time_parts(t.time)[3].into();
            "microsecond" |t| time_parts(t.time)[4].into();
            "nanosecond" |t| time_parts(t.time)[5].into();
        )
    };
}
use {date_getters, getters, month_getters, time_getters};

fn month_code(d: Date) -> String {
    format!("M{:02}", d.month)
}

pub(super) fn create(ctx: &mut Context) -> Object {
    let temporal = ctx.new_object();
    ctx.realm.set_intr(I::Temporal, &temporal);
    ctx.def(&temporal, Sym::ToStringTag, "Temporal", CONFIG);
    instant::init(ctx, &temporal);
    plain::init(ctx, &temporal);
    zoned::init(ctx, &temporal);
    duration::init(ctx, &temporal);
    temporal
}

fn bigint(ns: i128) -> Value {
    Value::bigint(BigInt::from(ns))
}
/// Too large numbers stay too large.
fn from_bigint(b: &BigInt) -> i128 {
    b.to_i128().unwrap_or(i128::MAX)
}

/// The current time in nanoseconds.
fn now() -> i128 {
    match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_nanos() as i128,
        Err(e) => -(e.duration().as_nanos() as i128),
    }
}

/// `Date.prototype.toTemporalInstant`
pub(super) fn instant_from_ms(ctx: &mut Context, ms: f64) -> JsResult<Value> {
    if ms.is_nan() {
        return Err(ctx.range_error("Invalid time value"));
    }
    super::lazy(ctx, I::Temporal);
    Item::Instant(ms as i128 * Unit::Millisecond.len()).value(ctx)
}
