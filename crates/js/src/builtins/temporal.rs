//! `Temporal`: the names, conversions and options of the standard around the
//! calculations of `temporal_rs`.

use crate::bigint::BigInt;
use crate::heap::Flags;
use crate::object::*;
use crate::realm::Proto;
use crate::value::{Obj, Str, Value};
use crate::vm::{Call, Vm};
use std::cmp::Ordering;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::str::FromStr;
use temporal_rs::error::ErrorKind;
use temporal_rs::fields::{CalendarFields, DateTimeFields, YearMonthCalendarFields, ZonedDateTimeFields};
use temporal_rs::options::{
    DifferenceSettings, Disambiguation, DisplayCalendar, DisplayOffset, DisplayTimeZone, OffsetDisambiguation,
    Overflow, RelativeTo, RoundingIncrement, RoundingMode, RoundingOptions, ToStringRoundingOptions, Unit,
};
use temporal_rs::parsed_intermediates::{ParsedDate, ParsedDateTime, ParsedZonedDateTime};
use temporal_rs::parsers::Precision;
use temporal_rs::partial::{
    PartialDate, PartialDateTime, PartialDuration, PartialTime, PartialYearMonth, PartialZonedDateTime,
};
use temporal_rs::provider::TransitionDirection;
use temporal_rs::{
    Calendar, Duration, Instant, MonthCode, PlainDate, PlainDateTime, PlainMonthDay, PlainTime, PlainYearMonth,
    TemporalResult, TimeZone, TinyAsciiStr, UtcOffset, ZonedDateTime,
};

/// What an object of `Temporal` holds.
#[derive(Clone)]
pub enum Thing {
    Duration(Duration),
    Instant(Instant),
    Date(PlainDate),
    Time(PlainTime),
    DateTime(PlainDateTime),
    YearMonth(PlainYearMonth),
    MonthDay(PlainMonthDay),
    Zoned(ZonedDateTime),
}

impl Thing {
    fn proto(&self) -> Proto {
        match self {
            Thing::Duration(_) => Proto::Duration,
            Thing::Instant(_) => Proto::Instant,
            Thing::Date(_) => Proto::PlainDate,
            Thing::Time(_) => Proto::PlainTime,
            Thing::DateTime(_) => Proto::PlainDateTime,
            Thing::YearMonth(_) => Proto::PlainYearMonth,
            Thing::MonthDay(_) => Proto::PlainMonthDay,
            Thing::Zoned(_) => Proto::ZonedDateTime,
        }
    }

    fn calendar(&self) -> Option<Calendar> {
        Some(match self {
            Thing::Date(d) => d.calendar().clone(),
            Thing::DateTime(d) => d.calendar().clone(),
            Thing::YearMonth(d) => d.calendar().clone(),
            Thing::MonthDay(d) => d.calendar().clone(),
            Thing::Zoned(d) => d.calendar().clone(),
            _ => return None,
        })
    }
}

/// Runs a calculation. Nothing in the library should panic; if it does, that
/// is an error like any other.
fn run<X>(vm: &mut Vm, f: impl FnOnce() -> TemporalResult<X>) -> Res<X> {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(x)) => Ok(x),
        Ok(Err(e)) => {
            let kind = e.kind();
            let text = e.into_message();
            Err(if kind == ErrorKind::Type { vm.type_error(text) } else { vm.range_error(text) })
        }
        Err(_) => Err(vm.range_error("this cannot be calculated")),
    }
}

fn wrap(vm: &mut Vm, t: Thing) -> Value {
    let p = t.proto();
    Value::Obj(vm.new_object(p, Kind::Temporal(Box::new(t))))
}

fn wrap_for(vm: &mut Vm, c: Call, t: Thing) -> Res {
    let p = t.proto();
    vm.new_for(c, p, Kind::Temporal(Box::new(t))).map(Value::Obj)
}

fn thing(vm: &Vm, v: &Value) -> Option<Thing> {
    match v {
        Value::Obj(o) => match vm.heap.kind(*o) {
            Kind::Temporal(t) => Some(Thing::clone(t)),
            _ => None,
        },
        _ => None,
    }
}

macro_rules! this {
    ($vm:expr, $c:expr, $kind:ident) => {
        match thing($vm, &$vm.this($c)) {
            Some(Thing::$kind(x)) => x,
            _ => return Err($vm.wrong_this(concat!("Method of Temporal ", stringify!($kind)))),
        }
    };
}

// ---- Numbers ----

fn truncated(vm: &mut Vm, v: &Value) -> Res<f64> {
    let n = vm.to_number(v)?;
    if n.is_finite() { Ok(n.trunc()) } else { Err(vm.range_error("a finite number is needed here")) }
}

fn positive(vm: &mut Vm, v: &Value) -> Res<f64> {
    let n = truncated(vm, v)?;
    if n > 0.0 { Ok(n) } else { Err(vm.range_error("a positive number is needed here")) }
}

fn integral(vm: &mut Vm, v: &Value) -> Res<f64> {
    let n = vm.to_number(v)?;
    if n.is_finite() && n.fract() == 0.0 { Ok(n) } else { Err(vm.range_error("a whole number is needed here")) }
}

/// A number for a field with few bits. What does not fit is too much for any
/// date.
fn small<T: TryFrom<i64>>(vm: &mut Vm, n: f64) -> Res<T> {
    T::try_from(n as i64).map_err(|_| vm.range_error("a number is out of range"))
}

/// The same, where too large numbers may mean the largest possible one.
fn limited(vm: &mut Vm, n: f64, max: u16, o: Overflow) -> Res<u16> {
    if (0.0..=f64::from(max)).contains(&n) {
        return Ok(n as u16);
    }
    if o == Overflow::Constrain {
        return Ok(if n < 0.0 { 0 } else { max });
    }
    Err(vm.range_error("a number is out of range"))
}

fn big_argument(vm: &mut Vm, v: &Value) -> Res<i128> {
    let b = vm.to_bigint(v)?;
    b.to_i128().ok_or_else(|| vm.range_error("the instant is out of range"))
}

fn big(n: i128) -> Value {
    Value::BigInt(Rc::new(BigInt::from_i128(n)))
}

// ---- Options ----

#[derive(Clone, Copy)]
struct Options(Option<Obj>);

fn options(vm: &mut Vm, v: &Value) -> Res<Options> {
    match v {
        Value::Undefined => Ok(Options(None)),
        Value::Obj(o) => Ok(Options(Some(*o))),
        _ => Err(vm.type_error("the options must be an object")),
    }
}

/// Options that may also be a single text.
fn options_or_text(vm: &mut Vm, v: &Value, name: &str) -> Res<Options> {
    match v {
        Value::Undefined => Err(vm.type_error("the options are missing")),
        Value::Str(_) => {
            let o = vm.alloc(None, Kind::Ordinary);
            let key = vm.heap.key(name);
            vm.heap.put(o, key, v.clone(), Flags::ALL);
            Ok(Options(Some(o)))
        }
        v => options(vm, v),
    }
}

impl Options {
    fn get(self, vm: &mut Vm, name: &str) -> Res {
        let Some(o) = self.0 else { return Ok(Value::Undefined) };
        let key = vm.heap.key(name);
        vm.get(o, key)
    }

    fn choice<T>(self, vm: &mut Vm, name: &str, read: impl Fn(&str) -> Option<T>) -> Res<Option<T>> {
        let v = self.get(vm, name)?;
        if v.is_undefined() {
            return Ok(None);
        }
        let s = vm.to_str(&v)?.to_text();
        match read(&s) {
            Some(x) => Ok(Some(x)),
            None => Err(vm.range_error(&format!("invalid value for {name}: {s}"))),
        }
    }

    fn overflow(self, vm: &mut Vm) -> Res<Overflow> {
        Ok(self.choice(vm, "overflow", |s| Overflow::from_str(s).ok())?.unwrap_or(Overflow::Constrain))
    }

    fn disambiguation(self, vm: &mut Vm) -> Res<Disambiguation> {
        let d = self.choice(vm, "disambiguation", |s| Disambiguation::from_str(s).ok())?;
        Ok(d.unwrap_or(Disambiguation::Compatible))
    }

    fn offset(self, vm: &mut Vm, default: OffsetDisambiguation) -> Res<OffsetDisambiguation> {
        Ok(self.choice(vm, "offset", |s| OffsetDisambiguation::from_str(s).ok())?.unwrap_or(default))
    }

    fn mode(self, vm: &mut Vm) -> Res<Option<RoundingMode>> {
        self.choice(vm, "roundingMode", |s| RoundingMode::from_str(s).ok())
    }

    fn unit(self, vm: &mut Vm, name: &str) -> Res<Option<Unit>> {
        self.choice(vm, name, |s| Unit::from_str(s).ok())
    }

    fn increment(self, vm: &mut Vm) -> Res<Option<RoundingIncrement>> {
        let v = self.get(vm, "roundingIncrement")?;
        if v.is_undefined() {
            return Ok(None);
        }
        let n = truncated(vm, &v)?;
        run(vm, || RoundingIncrement::try_from(n)).map(Some)
    }

    fn calendar_name(self, vm: &mut Vm) -> Res<DisplayCalendar> {
        let d = self.choice(vm, "calendarName", |s| DisplayCalendar::from_str(s).ok())?;
        Ok(d.unwrap_or(DisplayCalendar::Auto))
    }

    fn precision(self, vm: &mut Vm) -> Res<Precision> {
        match self.get(vm, "fractionalSecondDigits")? {
            Value::Undefined => Ok(Precision::Auto),
            Value::Num(n) => {
                if n.is_finite() && (0.0..=9.0).contains(&n.floor()) {
                    return Ok(Precision::Digit(n.floor() as u8));
                }
                Err(vm.range_error("fractionalSecondDigits must be between 0 and 9"))
            }
            v => {
                let s = vm.to_str(&v)?;
                if s.is("auto") {
                    Ok(Precision::Auto)
                } else {
                    Err(vm.range_error("fractionalSecondDigits must be a number or \"auto\""))
                }
            }
        }
    }

    fn difference(self, vm: &mut Vm) -> Res<DifferenceSettings> {
        let mut out = DifferenceSettings::default();
        out.largest_unit = self.unit(vm, "largestUnit")?;
        out.increment = self.increment(vm)?;
        out.rounding_mode = self.mode(vm)?;
        out.smallest_unit = self.unit(vm, "smallestUnit")?;
        if out.smallest_unit == Some(Unit::Auto) {
            return Err(vm.range_error("smallestUnit cannot be \"auto\""));
        }
        Ok(out)
    }

    /// For `round` of everything but durations.
    fn rounding(self, vm: &mut Vm) -> Res<RoundingOptions> {
        let mut out = RoundingOptions::default();
        out.largest_unit = None;
        out.increment = self.increment(vm)?;
        out.rounding_mode = self.mode(vm)?;
        out.smallest_unit = self.unit(vm, "smallestUnit")?;
        if matches!(out.smallest_unit, None | Some(Unit::Auto)) {
            return Err(vm.range_error("smallestUnit is missing"));
        }
        Ok(out)
    }

    fn seconds(self, vm: &mut Vm) -> Res<ToStringRoundingOptions> {
        let precision = self.precision(vm)?;
        let rounding_mode = self.mode(vm)?;
        let smallest_unit = self.unit(vm, "smallestUnit")?;
        Ok(ToStringRoundingOptions { precision, smallest_unit, rounding_mode })
    }

    fn relative_to(self, vm: &mut Vm) -> Res<Option<RelativeTo>> {
        let v = self.get(vm, "relativeTo")?;
        Ok(Some(match thing(vm, &v) {
            Some(Thing::Date(d)) => d.into(),
            Some(Thing::DateTime(d)) => d.to_plain_date().into(),
            Some(Thing::Zoned(z)) => z.into(),
            _ => match &v {
                Value::Undefined => return Ok(None),
                Value::Obj(o) => {
                    let calendar = calendar_of(vm, *o)?;
                    let f = Fields::read(vm, *o, &calendar, ALL, "")?;
                    let time = f.time(vm, Overflow::Constrain)?;
                    if f.zone.is_none() {
                        let partial = PartialDate { calendar_fields: f.date(vm, Overflow::Constrain)?, calendar };
                        return run(vm, || {
                            // The time has to be possible as well.
                            PlainTime::from_partial(time, Some(Overflow::Constrain))
                                .or_else(|e| if time.is_empty() { Ok(PlainTime::default()) } else { Err(e) })?;
                            PlainDate::from_partial(partial, Some(Overflow::Constrain))
                        })
                        .map(|d| Some(d.into()));
                    }
                    let partial = PartialZonedDateTime {
                        fields: ZonedDateTimeFields {
                            calendar_fields: f.date(vm, Overflow::Constrain)?,
                            time,
                            offset: f.offset,
                        },
                        timezone: f.zone,
                        calendar,
                    };
                    let z = run(vm, || {
                        ZonedDateTime::from_partial(
                            partial,
                            Some(Overflow::Constrain),
                            Some(Disambiguation::Compatible),
                            Some(OffsetDisambiguation::Reject),
                        )
                    })?;
                    z.into()
                }
                Value::Str(s) => {
                    let s = date_text(vm, s)?;
                    run(vm, || RelativeTo::try_from_str(&s))?
                }
                _ => return Err(vm.type_error("relativeTo must be an object or a string")),
            },
        }))
    }
}

// ---- Fields of objects ----

const DATE: &str = "day era eraYear month monthCode year";
const TIME: &str = "hour microsecond millisecond minute nanosecond second";
const DATE_TIME: &str = "day era eraYear hour microsecond millisecond minute month monthCode nanosecond second year";
const ALL: &str =
    "day era eraYear hour microsecond millisecond minute month monthCode nanosecond offset second timeZone year";
const NO_ZONE: &str =
    "day era eraYear hour microsecond millisecond minute month monthCode nanosecond offset second year";

/// What an object like `{year: 2024, month: 5}` says.
#[derive(Default)]
struct Fields {
    day: Option<f64>,
    era: Option<TinyAsciiStr<19>>,
    era_year: Option<f64>,
    month: Option<f64>,
    month_code: Option<MonthCode>,
    year: Option<f64>,
    /// In the order of `TIMES`.
    times: [Option<f64>; 6],
    offset: Option<UtcOffset>,
    zone: Option<TimeZone>,
    any: bool,
}

const TIMES: [(&str, u16); 6] =
    [("hour", 23), ("minute", 59), ("second", 59), ("millisecond", 999), ("microsecond", 999), ("nanosecond", 999)];

/// A text that is not made of anything else.
fn plain_text(vm: &mut Vm, v: &Value) -> Res<Str> {
    match vm.to_primitive(v, "string")? {
        Value::Str(s) => Ok(s),
        _ => Err(vm.type_error("a string is needed here")),
    }
}

impl Fields {
    /// Reads those in `names`; the ones in `required` have to be there.
    fn read(vm: &mut Vm, o: Obj, calendar: &Calendar, names: &str, required: &str) -> Res<Fields> {
        let mut out = Fields::default();
        for name in names.split(' ') {
            if name.starts_with("era") && !has_eras(calendar) {
                continue;
            }
            let key = vm.heap.key(name);
            let v = vm.get(o, key)?;
            if v.is_undefined() {
                if required.split(' ').any(|r| r == name) {
                    return Err(vm.type_error(&format!("the property '{name}' is missing")));
                }
                continue;
            }
            out.any = true;
            match name {
                "day" => out.day = Some(positive(vm, &v)?),
                "month" => out.month = Some(positive(vm, &v)?),
                "year" => out.year = Some(truncated(vm, &v)?),
                "eraYear" => out.era_year = Some(truncated(vm, &v)?),
                "era" => {
                    let s = vm.to_str(&v)?.to_text();
                    out.era = Some(TinyAsciiStr::from_str(&s).map_err(|_| vm.range_error("unknown era"))?);
                }
                "monthCode" => {
                    let s = plain_text(vm, &v)?.to_text();
                    out.month_code = Some(run(vm, || MonthCode::from_str(&s))?);
                }
                "offset" => {
                    let s = plain_text(vm, &v)?.to_text();
                    out.offset = Some(run(vm, || UtcOffset::from_utf8(s.as_bytes()))?);
                }
                "timeZone" => out.zone = Some(time_zone(vm, &v)?),
                _ => {
                    let i = TIMES.iter().position(|t| t.0 == name).unwrap_or(0);
                    out.times[i] = Some(truncated(vm, &v)?);
                }
            }
        }
        Ok(out)
    }

    /// Whether all is there that a date needs.
    fn complete(&self, vm: &mut Vm, calendar: &Calendar, day: bool) -> Res<()> {
        let year = self.year.is_some() || has_eras(calendar) && self.era.is_some() && self.era_year.is_some();
        if !year || self.month.is_none() && self.month_code.is_none() || day && self.day.is_none() {
            return Err(vm.type_error("a part of the date is missing"));
        }
        Ok(())
    }

    fn date(&self, vm: &mut Vm, o: Overflow) -> Res<CalendarFields> {
        let mut out = CalendarFields::new();
        // Years that do not fit are out of range for the library as well.
        out.year = self.year.map(|n| n as i32);
        out.era_year = self.era_year.map(|n| n as i32);
        out.month = self.month.map(|n| limited(vm, n, 255, o).map(|n| n as u8)).transpose()?;
        out.day = self.day.map(|n| limited(vm, n, 255, o).map(|n| n as u8)).transpose()?;
        out.month_code = self.month_code;
        out.era = self.era;
        Ok(out)
    }

    fn year_month(&self, vm: &mut Vm, o: Overflow) -> Res<YearMonthCalendarFields> {
        let d = self.date(vm, o)?;
        let mut out = YearMonthCalendarFields::new();
        out.year = d.year;
        out.month = d.month;
        out.month_code = d.month_code;
        out.era = d.era;
        out.era_year = d.era_year;
        Ok(out)
    }

    fn time(&self, vm: &mut Vm, o: Overflow) -> Res<PartialTime> {
        let mut t = [None; 6];
        for (i, (_, max)) in TIMES.iter().enumerate() {
            // A leap second is read as the one before.
            t[i] = self.times[i].map(|n| limited(vm, n, *max, o)).transpose()?;
        }
        Ok(PartialTime {
            hour: t[0].map(|n| n as u8),
            minute: t[1].map(|n| n as u8),
            second: t[2].map(|n| n as u8),
            millisecond: t[3],
            microsecond: t[4],
            nanosecond: t[5],
        })
    }
}

fn has_eras(c: &Calendar) -> bool {
    !matches!(c.identifier(), "iso8601" | "chinese" | "dangi")
}

/// Any text that names a calendar, such as a date with one.
fn calendar_argument(vm: &mut Vm, v: &Value) -> Res<Calendar> {
    if let Some(c) = thing(vm, v).and_then(|t| t.calendar()) {
        return Ok(c);
    }
    let Value::Str(s) = v else { return Err(vm.type_error("the calendar must be a string")) };
    let s = s.to_text();
    run(vm, || Calendar::from_str(&s))
}

/// The calendar in the last argument of a constructor.
fn calendar_name(vm: &mut Vm, v: &Value) -> Res<Calendar> {
    match v {
        Value::Undefined => Ok(Calendar::default()),
        Value::Str(s) => {
            let s = s.to_text();
            run(vm, || Calendar::try_from_utf8(s.as_bytes()))
        }
        _ => Err(vm.type_error("the calendar must be a string")),
    }
}

fn calendar_of(vm: &mut Vm, o: Obj) -> Res<Calendar> {
    if let Some(c) = thing(vm, &Value::Obj(o)).and_then(|t| t.calendar()) {
        return Ok(c);
    }
    let key = vm.heap.key("calendar");
    match vm.get(o, key)? {
        Value::Undefined => Ok(Calendar::default()),
        v => calendar_argument(vm, &v),
    }
}

fn time_zone(vm: &mut Vm, v: &Value) -> Res<TimeZone> {
    if let Some(Thing::Zoned(z)) = thing(vm, v) {
        return Ok(*z.time_zone());
    }
    let Value::Str(s) = v else { return Err(vm.type_error("the time zone must be a string")) };
    let s = s.to_text();
    run(vm, || TimeZone::try_from_str(&s))
}

/// The object for `with`, which must not be a complete one.
fn changes(vm: &mut Vm, c: Call) -> Res<Obj> {
    let v = vm.arg(c, 0);
    let Value::Obj(o) = v else { return Err(vm.type_error("an object with the changes is needed here")) };
    if thing(vm, &v).is_some() {
        return Err(vm.type_error("only some properties can be changed"));
    }
    for name in ["calendar", "timeZone"] {
        let key = vm.heap.key(name);
        if !vm.get(o, key)?.is_undefined() {
            return Err(vm.type_error(&format!("'{name}' cannot be changed here")));
        }
    }
    Ok(o)
}

fn nothing(vm: &mut Vm) -> Value {
    vm.type_error("no known property is there")
}

/// The text of a date or time. The library is generous about the names of time
/// zones that nobody looks at.
fn date_text(vm: &mut Vm, s: &Str) -> Res<String> {
    let s = s.to_text();
    for part in s.split('[').skip(1) {
        let name = part.split(']').next().unwrap_or_default().trim_start_matches('!');
        let is_start = |c: char| c.is_ascii_alphabetic() || matches!(c, '.' | '_');
        let is_part = |c: char| is_start(c) || c.is_ascii_digit() || matches!(c, '-' | '+');
        let ok = name.contains('=')
            || name.starts_with(['+', '-'])
            || name.split('/').all(|p| p.starts_with(is_start) && p.chars().all(is_part));
        if !ok {
            return Err(vm.range_error("invalid name of a time zone"));
        }
    }
    Ok(s)
}

// ---- Conversions ----

fn to_duration(vm: &mut Vm, v: &Value) -> Res<Duration> {
    if let Some(Thing::Duration(d)) = thing(vm, v) {
        return Ok(d);
    }
    match v {
        Value::Obj(o) => {
            let p = partial_duration(vm, *o)?;
            run(vm, || Duration::from_partial_duration(p))
        }
        Value::Str(s) => {
            let s = s.to_text();
            // Nothing that is allowed has that many digits.
            let digits = |part: &str| part.trim_start_matches('0').len();
            let whole = s.split(['.', ',']).next().unwrap_or_default();
            if whole.split(|c: char| !c.is_ascii_digit()).any(|p| digits(p) > 18) {
                return Err(vm.range_error("the duration is out of range"));
            }
            // Every unit comes once, the larger ones first.
            let (date, time) = s.split_once(['T', 't']).unwrap_or((&s, ""));
            for (part, order) in [(date, "YMWD"), (time, "HMS")] {
                let units = part.chars().filter(char::is_ascii_alphabetic).map(|c| c.to_ascii_uppercase());
                let places: Vec<_> = units.filter_map(|c| order.find(c)).collect();
                if !places.is_sorted_by(|a, b| a < b) {
                    return Err(vm.range_error("the duration names a unit twice"));
                }
            }
            run(vm, || Duration::from_utf8(s.as_bytes()))
        }
        _ => Err(vm.type_error("a duration must be an object or a string")),
    }
}

fn partial_duration(vm: &mut Vm, o: Obj) -> Res<PartialDuration> {
    let mut out = PartialDuration::empty();
    for name in [
        "days",
        "hours",
        "microseconds",
        "milliseconds",
        "minutes",
        "months",
        "nanoseconds",
        "seconds",
        "weeks",
        "years",
    ] {
        let key = vm.heap.key(name);
        let v = vm.get(o, key)?;
        if v.is_undefined() {
            continue;
        }
        let n = integral(vm, &v)?;
        let (small, large) = (Some(n as i64), Some(n as i128));
        match name {
            "days" => out.days = small,
            "hours" => out.hours = small,
            "microseconds" => out.microseconds = large,
            "milliseconds" => out.milliseconds = small,
            "minutes" => out.minutes = small,
            "months" => out.months = small,
            "nanoseconds" => out.nanoseconds = large,
            "seconds" => out.seconds = small,
            "weeks" => out.weeks = small,
            _ => out.years = small,
        }
    }
    if out.is_empty() { Err(nothing(vm)) } else { Ok(out) }
}

fn to_instant(vm: &mut Vm, v: &Value) -> Res<Instant> {
    match thing(vm, v) {
        Some(Thing::Instant(i)) => return Ok(i),
        Some(Thing::Zoned(z)) => return Ok(z.to_instant()),
        _ => {}
    }
    let s = plain_text(vm, v)?;
    let s = date_text(vm, &s)?;
    run(vm, || Instant::from_utf8(s.as_bytes()))
}

fn to_date(vm: &mut Vm, v: &Value, with: &Value) -> Res<PlainDate> {
    let done = match thing(vm, v) {
        Some(Thing::Date(d)) => Some(d),
        Some(Thing::DateTime(d)) => Some(d.to_plain_date()),
        Some(Thing::Zoned(z)) => Some(z.to_plain_date()),
        _ => None,
    };
    if let Some(d) = done {
        options(vm, with)?.overflow(vm)?;
        return Ok(d);
    }
    match v {
        Value::Obj(o) => {
            let calendar = calendar_of(vm, *o)?;
            let f = Fields::read(vm, *o, &calendar, DATE, "")?;
            let o = options(vm, with)?.overflow(vm)?;
            let partial = PartialDate { calendar_fields: f.date(vm, o)?, calendar };
            run(vm, || PlainDate::from_partial(partial, Some(o)))
        }
        Value::Str(s) => {
            let s = date_text(vm, s)?;
            let p = run(vm, || ParsedDate::from_utf8(s.as_bytes()))?;
            options(vm, with)?.overflow(vm)?;
            run(vm, || PlainDate::from_parsed(p))
        }
        _ => Err(vm.type_error("a date must be an object or a string")),
    }
}

fn to_time(vm: &mut Vm, v: &Value, with: &Value) -> Res<PlainTime> {
    let done = match thing(vm, v) {
        Some(Thing::Time(t)) => Some(t),
        Some(Thing::DateTime(d)) => Some(d.to_plain_time()),
        Some(Thing::Zoned(z)) => Some(z.to_plain_time()),
        _ => None,
    };
    if let Some(t) = done {
        options(vm, with)?.overflow(vm)?;
        return Ok(t);
    }
    match v {
        Value::Obj(o) => {
            let f = Fields::read(vm, *o, &Calendar::default(), TIME, "")?;
            if !f.any {
                return Err(nothing(vm));
            }
            let o = options(vm, with)?.overflow(vm)?;
            let t = f.time(vm, o)?;
            run(vm, || PlainTime::from_partial(t, Some(o)))
        }
        Value::Str(s) => {
            let s = date_text(vm, s)?;
            // With this letter it cannot be mistaken for a date.
            let is_digits = |b: &[u8]| b.iter().all(u8::is_ascii_digit);
            let b = s.as_bytes();
            let bare = s.split('[').next().unwrap_or_default().as_bytes();
            // Neither a day nor a month 0 exists, so these are no dates.
            let no_date = matches!(bare.len(), 4 | 6) && is_digits(bare) && bare.ends_with(b"00");
            let is_offset = no_date || b.len() == 9 && b[4] == b'-' && is_digits(&b[5..]);
            let t = if s.starts_with(['T', 't']) || is_offset {
                let s = format!("1970-01-01T{}", s.trim_start_matches(['T', 't']));
                run(vm, || Ok(PlainDateTime::from_parsed(ParsedDateTime::from_utf8(s.as_bytes())?)?.to_plain_time()))?
            } else {
                run(vm, || PlainTime::from_utf8(s.as_bytes()))?
            };
            options(vm, with)?.overflow(vm)?;
            Ok(t)
        }
        _ => Err(vm.type_error("a time must be an object or a string")),
    }
}

fn to_date_time(vm: &mut Vm, v: &Value, with: &Value) -> Res<PlainDateTime> {
    let done = match thing(vm, v) {
        Some(Thing::DateTime(d)) => Some(d),
        Some(Thing::Zoned(z)) => Some(z.to_plain_date_time()),
        Some(Thing::Date(d)) => Some(run(vm, || d.to_plain_date_time(None))?),
        _ => None,
    };
    if let Some(d) = done {
        options(vm, with)?.overflow(vm)?;
        return Ok(d);
    }
    match v {
        Value::Obj(o) => {
            let calendar = calendar_of(vm, *o)?;
            let f = Fields::read(vm, *o, &calendar, DATE_TIME, "")?;
            let o = options(vm, with)?.overflow(vm)?;
            f.complete(vm, &calendar, true)?;
            let fields = DateTimeFields { calendar_fields: f.date(vm, o)?, time: f.time(vm, o)? };
            run(vm, || PlainDateTime::from_partial(PartialDateTime { fields, calendar }, Some(o)))
        }
        Value::Str(s) => {
            let s = date_text(vm, s)?;
            let p = run(vm, || ParsedDateTime::from_utf8(s.as_bytes()))?;
            options(vm, with)?.overflow(vm)?;
            run(vm, || PlainDateTime::from_parsed(p))
        }
        _ => Err(vm.type_error("a date with time must be an object or a string")),
    }
}

fn to_year_month(vm: &mut Vm, v: &Value, with: &Value) -> Res<PlainYearMonth> {
    if let Some(Thing::YearMonth(d)) = thing(vm, v) {
        options(vm, with)?.overflow(vm)?;
        return Ok(d);
    }
    match v {
        Value::Obj(o) => {
            let calendar = calendar_of(vm, *o)?;
            let f = Fields::read(vm, *o, &calendar, "era eraYear month monthCode year", "")?;
            let o = options(vm, with)?.overflow(vm)?;
            f.complete(vm, &calendar, false)?;
            let partial = PartialYearMonth { calendar_fields: f.year_month(vm, o)?, calendar };
            run(vm, || PlainYearMonth::from_partial(partial, Some(o)))
        }
        Value::Str(s) => {
            let s = date_text(vm, s)?;
            let p = run(vm, || ParsedDate::year_month_from_utf8(s.as_bytes()))?;
            options(vm, with)?.overflow(vm)?;
            run(vm, || PlainYearMonth::from_parsed(p))
        }
        _ => Err(vm.type_error("a month must be an object or a string")),
    }
}

fn to_month_day(vm: &mut Vm, v: &Value, with: &Value) -> Res<PlainMonthDay> {
    if let Some(Thing::MonthDay(d)) = thing(vm, v) {
        options(vm, with)?.overflow(vm)?;
        return Ok(d);
    }
    match v {
        Value::Obj(o) => {
            let calendar = calendar_of(vm, *o)?;
            let f = Fields::read(vm, *o, &calendar, DATE, "")?;
            let o = options(vm, with)?.overflow(vm)?;
            let mut fields = f.date(vm, o)?;
            if let (true, Some(y)) = (calendar.is_iso(), f.year) {
                // It only matters whether it is a leap year.
                fields.year = Some(2000 + y.rem_euclid(400.0) as i32);
            }
            let partial = PartialDate { calendar_fields: fields, calendar };
            run(vm, || PlainMonthDay::from_partial(partial, Some(o)))
        }
        Value::Str(s) => {
            let s = date_text(vm, s)?;
            let p = run(vm, || ParsedDate::month_day_from_utf8(s.as_bytes()))?;
            options(vm, with)?.overflow(vm)?;
            run(vm, || PlainMonthDay::from_parsed(p))
        }
        _ => Err(vm.type_error("a day of the year must be an object or a string")),
    }
}

fn to_zoned(vm: &mut Vm, v: &Value, with: &Value) -> Res<ZonedDateTime> {
    let all = |vm: &mut Vm| -> Res<_> {
        let o = options(vm, with)?;
        Ok((o.disambiguation(vm)?, o.offset(vm, OffsetDisambiguation::Reject)?, o.overflow(vm)?))
    };
    if let Some(Thing::Zoned(z)) = thing(vm, v) {
        all(vm)?;
        return Ok(z);
    }
    match v {
        Value::Obj(o) => {
            let calendar = calendar_of(vm, *o)?;
            let f = Fields::read(vm, *o, &calendar, ALL, "timeZone")?;
            let (d, offset, o) = all(vm)?;
            f.complete(vm, &calendar, true)?;
            let fields =
                ZonedDateTimeFields { calendar_fields: f.date(vm, o)?, time: f.time(vm, o)?, offset: f.offset };
            let partial = PartialZonedDateTime { fields, timezone: f.zone, calendar };
            run(vm, || ZonedDateTime::from_partial(partial, Some(o), Some(d), Some(offset)))
        }
        Value::Str(s) => {
            let s = date_text(vm, s)?;
            let p = run(vm, || ParsedZonedDateTime::from_utf8(s.as_bytes()))?;
            let (d, offset, _) = all(vm)?;
            run(vm, || ZonedDateTime::from_parsed(p, d, offset))
        }
        _ => Err(vm.type_error("a date with time zone must be an object or a string")),
    }
}

// ---- What most of them have ----

fn order(o: Ordering) -> Value {
    Value::Num(f64::from(o as i8))
}

fn same_calendar(vm: &mut Vm, a: &Calendar, b: &Calendar) -> Res<()> {
    if a.identifier() == b.identifier() { Ok(()) } else { Err(vm.range_error("the calendars are different")) }
}

fn no_value(vm: &mut Vm, _: Call) -> Res {
    Err(vm.type_error("Objects of Temporal cannot be compared with < or >; use compare() or equals()"))
}

/// The text without any options.
fn shown(vm: &mut Vm, t: &Thing) -> Res {
    let auto = DisplayCalendar::Auto;
    let s = run(vm, || {
        Ok(match t {
            Thing::Duration(d) => d.as_temporal_string(ToStringRoundingOptions::default())?,
            Thing::Instant(i) => i.to_ixdtf_string(None, ToStringRoundingOptions::default())?,
            Thing::Date(d) => d.to_ixdtf_string(auto),
            Thing::Time(t) => t.to_ixdtf_string(ToStringRoundingOptions::default())?,
            Thing::DateTime(d) => d.to_ixdtf_string(ToStringRoundingOptions::default(), auto)?,
            Thing::YearMonth(d) => d.to_ixdtf_string(auto),
            Thing::MonthDay(d) => d.to_ixdtf_string(auto),
            Thing::Zoned(z) => {
                z.to_ixdtf_string(DisplayOffset::Auto, DisplayTimeZone::Auto, auto, ToStringRoundingOptions::default())?
            }
        })
    })?;
    Ok(vm.text(s))
}

macro_rules! common {
    ($vm:expr, $p:expr, $kind:ident) => {
        $vm.methods(
            $p,
            &[
                ("toJSON", 0, |vm, c| {
                    let t = this!(vm, c, $kind);
                    shown(vm, &Thing::$kind(t))
                }),
                ("toLocaleString", 0, |vm, c| {
                    let t = this!(vm, c, $kind);
                    shown(vm, &Thing::$kind(t))
                }),
                ("valueOf", 0, no_value),
            ],
        );
    };
}

macro_rules! getters {
    ($vm:expr, $p:expr, $kind:ident, $($name:literal => |$x:ident| $e:expr),+ $(,)?) => {
        $($vm.getter($p, $name, |vm, c| {
            let $x = this!(vm, c, $kind);
            Ok(Value::from($e))
        });)+
    };
}

fn text(s: &str) -> Value {
    Value::str(s)
}

fn maybe<T: Into<f64>>(n: Option<T>) -> Value {
    n.map_or(Value::Undefined, |n| Value::Num(n.into()))
}

fn num(n: impl Into<f64>) -> Value {
    Value::Num(n.into())
}

/// Getters of everything with a year and a month.
macro_rules! month_getters {
    ($vm:expr, $p:expr, $kind:ident) => {
        getters!($vm, $p, $kind,
            "calendarId" => |x| text(x.calendar().identifier()),
            "era" => |x| x.era().map_or(Value::Undefined, |e| text(&e)),
            "eraYear" => |x| maybe(x.era_year()),
            "year" => |x| num(x.year()),
            "month" => |x| num(x.month()),
            "monthCode" => |x| text(x.month_code().as_str()),
            "daysInYear" => |x| num(x.days_in_year()),
            "daysInMonth" => |x| num(x.days_in_month()),
            "monthsInYear" => |x| num(x.months_in_year()),
            "inLeapYear" => |x| Value::Bool(x.in_leap_year()),
        );
    };
}

macro_rules! day_getters {
    ($vm:expr, $p:expr, $kind:ident) => {
        month_getters!($vm, $p, $kind);
        getters!($vm, $p, $kind,
            "day" => |x| num(x.day()),
            "dayOfWeek" => |x| num(x.day_of_week()),
            "dayOfYear" => |x| num(x.day_of_year()),
            "weekOfYear" => |x| maybe(x.week_of_year()),
            "yearOfWeek" => |x| maybe(x.year_of_week()),
            "daysInWeek" => |x| num(x.days_in_week()),
        );
    };
}

macro_rules! time_getters {
    ($vm:expr, $p:expr, $kind:ident) => {
        getters!($vm, $p, $kind,
            "hour" => |x| num(x.hour()),
            "minute" => |x| num(x.minute()),
            "second" => |x| num(x.second()),
            "millisecond" => |x| num(x.millisecond()),
            "microsecond" => |x| num(x.microsecond()),
            "nanosecond" => |x| num(x.nanosecond()),
        );
    };
}

pub fn install(vm: &mut Vm) {
    let t = vm.plain_object();
    vm.tag(t, "Temporal");
    vm.set_global_value("Temporal", Value::Obj(t));
    // Few pages need it, and it is large.
    vm.heap.make_unique(t);
    vm.heap.get_mut(t).lazy = true;
    vm.temporal = Some(t);
    let p = vm.proto(Proto::Date);
    vm.method(p, "toTemporalInstant", 0, |vm, c| {
        let t = super::date::this_time(vm, c)?;
        if t.is_nan() {
            return Err(vm.range_error("Invalid time value"));
        }
        if let Some(t) = vm.temporal {
            vm.materialize(t);
        }
        let i = run(vm, || Instant::from_epoch_milliseconds(t as i64))?;
        Ok(wrap(vm, Thing::Instant(i)))
    });
}

/// Puts everything into the object `Temporal` as soon as somebody looks at it.
pub fn fill(vm: &mut Vm, t: Obj) {
    let there = if vm.temporal == Some(t) { None } else { vm.realms.iter().position(|r| r.temporal == Some(t)) };
    vm.in_realm(there.map_or(vm.realm, |i| i as u32), |vm| {
        now(vm, t);
        duration(vm, t);
        instant(vm, t);
        plain_date(vm, t);
        plain_time(vm, t);
        plain_date_time(vm, t);
        plain_year_month(vm, t);
        plain_month_day(vm, t);
        zoned_date_time(vm, t);
    });
}

/// A constructor inside of `Temporal`.
fn class(vm: &mut Vm, t: Obj, name: &str, length: u32, f: Native, proto: Proto) -> (Obj, Obj) {
    let p = vm.proto(proto);
    let c = vm.constructor_for(name, length, f, p);
    let key = vm.heap.key(name);
    vm.define_hidden(t, key, Value::Obj(c));
    vm.tag(p, &format!("Temporal.{name}"));
    (c, p)
}

/// The numbers a constructor gets; missing ones are 0 from `needed` on.
fn numbers<const N: usize>(vm: &mut Vm, c: Call, needed: usize) -> Res<[f64; N]> {
    let mut out = [0.0; N];
    for (i, n) in out.iter_mut().enumerate() {
        let v = vm.arg(c, i);
        if i < needed || !v.is_undefined() {
            *n = truncated(vm, &v)?;
        }
    }
    Ok(out)
}

fn small_time(vm: &mut Vm, t: &[f64]) -> Res<(u8, u8, u8, u16, u16, u16)> {
    Ok((small(vm, t[0])?, small(vm, t[1])?, small(vm, t[2])?, small(vm, t[3])?, small(vm, t[4])?, small(vm, t[5])?))
}

// ---- Now ----

fn system(vm: &mut Vm) -> Res<Instant> {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    run(vm, || Instant::try_new(since.as_nanos() as i128))
}

fn here(vm: &mut Vm, v: &Value) -> Res<ZonedDateTime> {
    let zone = if v.is_undefined() {
        let name = vm.zone.clone();
        run(vm, || TimeZone::try_from_str(&name)).or_else(|_| run(vm, || Ok(TimeZone::utc())))?
    } else {
        time_zone(vm, v)?
    };
    let i = system(vm)?;
    run(vm, || i.to_zoned_date_time_iso(zone))
}

fn now(vm: &mut Vm, t: Obj) {
    let o = vm.plain_object();
    vm.tag(o, "Temporal.Now");
    let key = vm.heap.key("Now");
    vm.define_hidden(t, key, Value::Obj(o));
    vm.methods(
        o,
        &[
            ("timeZoneId", 0, |vm, _| {
                let z = here(vm, &Value::Undefined)?;
                let id = run(vm, || z.time_zone().identifier())?;
                Ok(vm.text(id))
            }),
            ("instant", 0, |vm, _| {
                let i = system(vm)?;
                Ok(wrap(vm, Thing::Instant(i)))
            }),
            ("plainDateTimeISO", 0, |vm, c| {
                let z = here(vm, &vm.arg(c, 0))?;
                Ok(wrap(vm, Thing::DateTime(z.to_plain_date_time())))
            }),
            ("zonedDateTimeISO", 0, |vm, c| {
                let z = here(vm, &vm.arg(c, 0))?;
                Ok(wrap(vm, Thing::Zoned(z)))
            }),
            ("plainDateISO", 0, |vm, c| {
                let z = here(vm, &vm.arg(c, 0))?;
                Ok(wrap(vm, Thing::Date(z.to_plain_date())))
            }),
            ("plainTimeISO", 0, |vm, c| {
                let z = here(vm, &vm.arg(c, 0))?;
                Ok(wrap(vm, Thing::Time(z.to_plain_time())))
            }),
        ],
    );
}

// ---- Duration ----

fn duration(vm: &mut Vm, t: Obj) {
    let new = |vm: &mut Vm, c: Call| {
        vm.needs_new(c, "Temporal.Duration")?;
        let mut n = [0.0; 10];
        for (i, n) in n.iter_mut().enumerate() {
            let v = vm.arg(c, i);
            if !v.is_undefined() {
                *n = integral(vm, &v)?;
            }
        }
        let small = |i: usize| n[i] as i64;
        let d = run(vm, || {
            Duration::new(
                small(0),
                small(1),
                small(2),
                small(3),
                small(4),
                small(5),
                small(6),
                small(7),
                n[8] as i128,
                n[9] as i128,
            )
        })?;
        wrap_for(vm, c, Thing::Duration(d))
    };
    let (c, p) = class(vm, t, "Duration", 0, new, Proto::Duration);
    vm.methods(
        c,
        &[
            ("from", 1, |vm, c| {
                let d = to_duration(vm, &vm.arg(c, 0))?;
                Ok(wrap(vm, Thing::Duration(d)))
            }),
            ("compare", 2, |vm, c| {
                let (a, b) = (to_duration(vm, &vm.arg(c, 0))?, to_duration(vm, &vm.arg(c, 1))?);
                let o = options(vm, &vm.arg(c, 2))?;
                let relative = o.relative_to(vm)?;
                run(vm, || a.compare(&b, relative)).map(order)
            }),
        ],
    );
    getters!(vm, p, Duration,
        "years" => |x| Value::Num(x.years() as f64),
        "months" => |x| Value::Num(x.months() as f64),
        "weeks" => |x| Value::Num(x.weeks() as f64),
        "days" => |x| Value::Num(x.days() as f64),
        "hours" => |x| Value::Num(x.hours() as f64),
        "minutes" => |x| Value::Num(x.minutes() as f64),
        "seconds" => |x| Value::Num(x.seconds() as f64),
        "milliseconds" => |x| Value::Num(x.milliseconds() as f64),
        "microseconds" => |x| Value::Num(x.microseconds() as f64),
        "nanoseconds" => |x| Value::Num(x.nanoseconds() as f64),
        "sign" => |x| Value::Num(f64::from(x.sign() as i8)),
        "blank" => |x| Value::Bool(x.is_zero()),
    );
    common!(vm, p, Duration);
    vm.methods(
        p,
        &[
            ("with", 1, |vm, c| {
                let d = this!(vm, c, Duration);
                let Value::Obj(o) = vm.arg(c, 0) else {
                    return Err(vm.type_error("an object with the changes is needed here"));
                };
                let p = partial_duration(vm, o)?;
                let new = run(vm, || {
                    Duration::new(
                        p.years.unwrap_or(d.years()),
                        p.months.unwrap_or(d.months()),
                        p.weeks.unwrap_or(d.weeks()),
                        p.days.unwrap_or(d.days()),
                        p.hours.unwrap_or(d.hours()),
                        p.minutes.unwrap_or(d.minutes()),
                        p.seconds.unwrap_or(d.seconds()),
                        p.milliseconds.unwrap_or(d.milliseconds()),
                        p.microseconds.unwrap_or(d.microseconds()),
                        p.nanoseconds.unwrap_or(d.nanoseconds()),
                    )
                })?;
                Ok(wrap(vm, Thing::Duration(new)))
            }),
            ("negated", 0, |vm, c| {
                let d = this!(vm, c, Duration).negated();
                Ok(wrap(vm, Thing::Duration(d)))
            }),
            ("abs", 0, |vm, c| {
                let d = this!(vm, c, Duration).abs();
                Ok(wrap(vm, Thing::Duration(d)))
            }),
            ("add", 1, |vm, c| {
                let a = this!(vm, c, Duration);
                let b = to_duration(vm, &vm.arg(c, 0))?;
                let d = run(vm, || a.add(&b))?;
                Ok(wrap(vm, Thing::Duration(d)))
            }),
            ("subtract", 1, |vm, c| {
                let a = this!(vm, c, Duration);
                let b = to_duration(vm, &vm.arg(c, 0))?;
                let d = run(vm, || a.subtract(&b))?;
                Ok(wrap(vm, Thing::Duration(d)))
            }),
            ("round", 1, |vm, c| {
                let d = this!(vm, c, Duration);
                let o = options_or_text(vm, &vm.arg(c, 0), "smallestUnit")?;
                let mut r = RoundingOptions::default();
                r.largest_unit = o.unit(vm, "largestUnit")?;
                let relative = o.relative_to(vm)?;
                r.increment = o.increment(vm)?;
                r.rounding_mode = o.mode(vm)?;
                r.smallest_unit = o.unit(vm, "smallestUnit")?;
                if r.smallest_unit == Some(Unit::Auto) {
                    return Err(vm.range_error("smallestUnit cannot be \"auto\""));
                }
                let d = run(vm, || d.round(r, relative))?;
                Ok(wrap(vm, Thing::Duration(d)))
            }),
            ("total", 1, |vm, c| {
                let d = this!(vm, c, Duration);
                let o = options_or_text(vm, &vm.arg(c, 0), "unit")?;
                let relative = o.relative_to(vm)?;
                let Some(unit) = o.unit(vm, "unit")? else { return Err(vm.range_error("the unit is missing")) };
                run(vm, || d.total(unit, relative)).map(|n| Value::Num(n.as_inner()))
            }),
            ("toString", 0, |vm, c| {
                let d = this!(vm, c, Duration);
                let o = options(vm, &vm.arg(c, 0))?.seconds(vm)?;
                let s = run(vm, || d.as_temporal_string(o))?;
                Ok(vm.text(s))
            }),
        ],
    );
}

// ---- Instant ----

fn instant(vm: &mut Vm, t: Obj) {
    let new = |vm: &mut Vm, c: Call| {
        vm.needs_new(c, "Temporal.Instant")?;
        let n = big_argument(vm, &vm.arg(c, 0))?;
        let i = run(vm, || Instant::try_new(n))?;
        wrap_for(vm, c, Thing::Instant(i))
    };
    let (c, p) = class(vm, t, "Instant", 1, new, Proto::Instant);
    vm.methods(
        c,
        &[
            ("from", 1, |vm, c| {
                let i = to_instant(vm, &vm.arg(c, 0))?;
                Ok(wrap(vm, Thing::Instant(i)))
            }),
            ("fromEpochMilliseconds", 1, |vm, c| {
                let n = integral_number(vm, &vm.arg(c, 0))?;
                let i = run(vm, || Instant::from_epoch_milliseconds(n as i64))?;
                Ok(wrap(vm, Thing::Instant(i)))
            }),
            ("fromEpochNanoseconds", 1, |vm, c| {
                let n = big_argument(vm, &vm.arg(c, 0))?;
                let i = run(vm, || Instant::try_new(n))?;
                Ok(wrap(vm, Thing::Instant(i)))
            }),
            ("compare", 2, |vm, c| {
                let (a, b) = (to_instant(vm, &vm.arg(c, 0))?, to_instant(vm, &vm.arg(c, 1))?);
                Ok(order(a.as_i128().cmp(&b.as_i128())))
            }),
        ],
    );
    getters!(vm, p, Instant,
        "epochMilliseconds" => |x| Value::Num(x.epoch_milliseconds() as f64),
        "epochNanoseconds" => |x| big(x.as_i128()),
    );
    common!(vm, p, Instant);
    vm.methods(
        p,
        &[
            ("add", 1, |vm, c| {
                let i = this!(vm, c, Instant);
                let d = to_duration(vm, &vm.arg(c, 0))?;
                let i = run(vm, || i.add(&d))?;
                Ok(wrap(vm, Thing::Instant(i)))
            }),
            ("subtract", 1, |vm, c| {
                let i = this!(vm, c, Instant);
                let d = to_duration(vm, &vm.arg(c, 0))?;
                let i = run(vm, || i.subtract(&d))?;
                Ok(wrap(vm, Thing::Instant(i)))
            }),
            ("until", 1, |vm, c| {
                let a = this!(vm, c, Instant);
                let b = to_instant(vm, &vm.arg(c, 0))?;
                let o = options(vm, &vm.arg(c, 1))?.difference(vm)?;
                let d = run(vm, || a.until(&b, o))?;
                Ok(wrap(vm, Thing::Duration(d)))
            }),
            ("since", 1, |vm, c| {
                let a = this!(vm, c, Instant);
                let b = to_instant(vm, &vm.arg(c, 0))?;
                let o = options(vm, &vm.arg(c, 1))?.difference(vm)?;
                let d = run(vm, || a.since(&b, o))?;
                Ok(wrap(vm, Thing::Duration(d)))
            }),
            ("round", 1, |vm, c| {
                let i = this!(vm, c, Instant);
                let o = options_or_text(vm, &vm.arg(c, 0), "smallestUnit")?.rounding(vm)?;
                let i = run(vm, || i.round(o))?;
                Ok(wrap(vm, Thing::Instant(i)))
            }),
            ("equals", 1, |vm, c| {
                let a = this!(vm, c, Instant);
                let b = to_instant(vm, &vm.arg(c, 0))?;
                Ok(Value::Bool(a.as_i128() == b.as_i128()))
            }),
            ("toString", 0, |vm, c| {
                let i = this!(vm, c, Instant);
                let o = options(vm, &vm.arg(c, 0))?;
                let r = o.seconds(vm)?;
                let zone = match o.get(vm, "timeZone")? {
                    Value::Undefined => None,
                    v => Some(time_zone(vm, &v)?),
                };
                let s = run(vm, || i.to_ixdtf_string(zone, r))?;
                Ok(vm.text(s))
            }),
            ("toZonedDateTimeISO", 1, |vm, c| {
                let i = this!(vm, c, Instant);
                let zone = time_zone(vm, &vm.arg(c, 0))?;
                let z = run(vm, || i.to_zoned_date_time_iso(zone))?;
                Ok(wrap(vm, Thing::Zoned(z)))
            }),
        ],
    );
}

/// A number that has to be whole, as with `NumberToBigInt`.
fn integral_number(vm: &mut Vm, v: &Value) -> Res<f64> {
    integral(vm, v)
}

// ---- PlainDate ----

/// `add` and `subtract` of things with an overflow option.
macro_rules! sums {
    ($vm:expr, $p:expr, $kind:ident) => {
        $vm.methods(
            $p,
            &[
                ("add", 1, |vm, c| {
                    let x = this!(vm, c, $kind);
                    let d = to_duration(vm, &vm.arg(c, 0))?;
                    let o = options(vm, &vm.arg(c, 1))?.overflow(vm)?;
                    let x = run(vm, || x.add(&d, o.into()))?;
                    Ok(wrap(vm, Thing::$kind(x)))
                }),
                ("subtract", 1, |vm, c| {
                    let x = this!(vm, c, $kind);
                    let d = to_duration(vm, &vm.arg(c, 0))?;
                    let o = options(vm, &vm.arg(c, 1))?.overflow(vm)?;
                    let x = run(vm, || x.subtract(&d, o.into()))?;
                    Ok(wrap(vm, Thing::$kind(x)))
                }),
            ],
        );
    };
}

/// `until`, `since` and `equals`.
macro_rules! differences {
    ($vm:expr, $p:expr, $kind:ident, $to:ident) => {
        $vm.methods(
            $p,
            &[
                ("until", 1, |vm, c| {
                    let a = this!(vm, c, $kind);
                    let b = $to(vm, &vm.arg(c, 0), &Value::Undefined)?;
                    same_calendar(vm, a.calendar(), b.calendar())?;
                    let o = options(vm, &vm.arg(c, 1))?.difference(vm)?;
                    let d = run(vm, || a.until(&b, o))?;
                    Ok(wrap(vm, Thing::Duration(d)))
                }),
                ("since", 1, |vm, c| {
                    let a = this!(vm, c, $kind);
                    let b = $to(vm, &vm.arg(c, 0), &Value::Undefined)?;
                    same_calendar(vm, a.calendar(), b.calendar())?;
                    let o = options(vm, &vm.arg(c, 1))?.difference(vm)?;
                    let d = run(vm, || a.since(&b, o))?;
                    Ok(wrap(vm, Thing::Duration(d)))
                }),
            ],
        );
    };
}

macro_rules! from_and_compare {
    ($vm:expr, $c:expr, $kind:ident, $to:ident) => {
        $vm.methods(
            $c,
            &[
                ("from", 1, |vm, c| {
                    let x = $to(vm, &vm.arg(c, 0), &vm.arg(c, 1))?;
                    Ok(wrap(vm, Thing::$kind(x)))
                }),
                ("compare", 2, |vm, c| {
                    let a = $to(vm, &vm.arg(c, 0), &Value::Undefined)?;
                    let b = $to(vm, &vm.arg(c, 1), &Value::Undefined)?;
                    Ok(order(a.compare_iso(&b)))
                }),
            ],
        );
    };
}

macro_rules! equality {
    ($vm:expr, $p:expr, $kind:ident, $to:ident) => {
        $vm.method($p, "equals", 1, |vm, c| {
            let a = this!(vm, c, $kind);
            let b = $to(vm, &vm.arg(c, 0), &Value::Undefined)?;
            Ok(Value::Bool(a == b))
        });
    };
}

macro_rules! other_calendar {
    ($vm:expr, $p:expr, $kind:ident) => {
        $vm.method($p, "withCalendar", 1, |vm, c| {
            let x = this!(vm, c, $kind);
            let calendar = calendar_argument(vm, &vm.arg(c, 0))?;
            Ok(wrap(vm, Thing::$kind(x.with_calendar(calendar))))
        });
    };
}

fn plain_date(vm: &mut Vm, t: Obj) {
    let new = |vm: &mut Vm, c: Call| {
        vm.needs_new(c, "Temporal.PlainDate")?;
        let n = numbers::<3>(vm, c, 3)?;
        let calendar = calendar_name(vm, &vm.arg(c, 3))?;
        let (y, m, d) = (small(vm, n[0])?, small(vm, n[1])?, small(vm, n[2])?);
        let d = run(vm, || PlainDate::try_new(y, m, d, calendar))?;
        wrap_for(vm, c, Thing::Date(d))
    };
    let (c, p) = class(vm, t, "PlainDate", 3, new, Proto::PlainDate);
    from_and_compare!(vm, c, Date, to_date);
    day_getters!(vm, p, Date);
    common!(vm, p, Date);
    sums!(vm, p, Date);
    differences!(vm, p, Date, to_date);
    equality!(vm, p, Date, to_date);
    other_calendar!(vm, p, Date);
    vm.methods(
        p,
        &[
            ("with", 1, |vm, c| {
                let d = this!(vm, c, Date);
                let o = changes(vm, c)?;
                let f = Fields::read(vm, o, d.calendar(), DATE, "")?;
                if !f.any {
                    return Err(nothing(vm));
                }
                let o = options(vm, &vm.arg(c, 1))?.overflow(vm)?;
                let f = f.date(vm, o)?;
                let d = run(vm, || d.with(f, Some(o)))?;
                Ok(wrap(vm, Thing::Date(d)))
            }),
            ("toPlainYearMonth", 0, |vm, c| {
                let d = this!(vm, c, Date);
                let d = run(vm, || d.to_plain_year_month())?;
                Ok(wrap(vm, Thing::YearMonth(d)))
            }),
            ("toPlainMonthDay", 0, |vm, c| {
                let d = this!(vm, c, Date);
                let d = run(vm, || d.to_plain_month_day())?;
                Ok(wrap(vm, Thing::MonthDay(d)))
            }),
            ("toPlainDateTime", 0, |vm, c| {
                let d = this!(vm, c, Date);
                let t = time_argument(vm, c)?;
                let d = run(vm, || d.to_plain_date_time(t))?;
                Ok(wrap(vm, Thing::DateTime(d)))
            }),
            ("toZonedDateTime", 1, |vm, c| {
                let d = this!(vm, c, Date);
                let v = vm.arg(c, 0);
                let (mut zone, mut time) = (None, None);
                if let (Value::Obj(o), None) = (&v, thing(vm, &v)) {
                    let key = vm.heap.key("timeZone");
                    let z = vm.get(*o, key)?;
                    if !z.is_undefined() {
                        zone = Some(time_zone(vm, &z)?);
                        let key = vm.heap.key("plainTime");
                        let t = vm.get(*o, key)?;
                        if !t.is_undefined() {
                            time = Some(to_time(vm, &t, &Value::Undefined)?);
                        }
                    }
                }
                let zone = match zone {
                    Some(z) => z,
                    None => time_zone(vm, &v)?,
                };
                let z = run(vm, || d.to_zoned_date_time(zone, time))?;
                Ok(wrap(vm, Thing::Zoned(z)))
            }),
            ("toString", 0, |vm, c| {
                let d = this!(vm, c, Date);
                let o = options(vm, &vm.arg(c, 0))?.calendar_name(vm)?;
                Ok(vm.text(d.to_ixdtf_string(o)))
            }),
        ],
    );
}

fn time_argument(vm: &mut Vm, c: Call) -> Res<Option<PlainTime>> {
    match vm.arg(c, 0) {
        Value::Undefined => Ok(None),
        v => to_time(vm, &v, &Value::Undefined).map(Some),
    }
}

// ---- PlainTime ----

fn plain_time(vm: &mut Vm, t: Obj) {
    let new = |vm: &mut Vm, c: Call| {
        vm.needs_new(c, "Temporal.PlainTime")?;
        let n = numbers::<6>(vm, c, 0)?;
        let t = small_time(vm, &n)?;
        let t = run(vm, || PlainTime::try_new(t.0, t.1, t.2, t.3, t.4, t.5))?;
        wrap_for(vm, c, Thing::Time(t))
    };
    let (c, p) = class(vm, t, "PlainTime", 0, new, Proto::PlainTime);
    vm.methods(
        c,
        &[
            ("from", 1, |vm, c| {
                let t = to_time(vm, &vm.arg(c, 0), &vm.arg(c, 1))?;
                Ok(wrap(vm, Thing::Time(t)))
            }),
            ("compare", 2, |vm, c| {
                let a = to_time(vm, &vm.arg(c, 0), &Value::Undefined)?;
                let b = to_time(vm, &vm.arg(c, 1), &Value::Undefined)?;
                Ok(order(a.cmp(&b)))
            }),
        ],
    );
    time_getters!(vm, p, Time);
    common!(vm, p, Time);
    equality!(vm, p, Time, to_time);
    vm.methods(
        p,
        &[
            ("add", 1, |vm, c| {
                let t = this!(vm, c, Time);
                let d = to_duration(vm, &vm.arg(c, 0))?;
                let t = run(vm, || t.add(&d))?;
                Ok(wrap(vm, Thing::Time(t)))
            }),
            ("subtract", 1, |vm, c| {
                let t = this!(vm, c, Time);
                let d = to_duration(vm, &vm.arg(c, 0))?;
                let t = run(vm, || t.subtract(&d))?;
                Ok(wrap(vm, Thing::Time(t)))
            }),
            ("with", 1, |vm, c| {
                let t = this!(vm, c, Time);
                let o = changes(vm, c)?;
                let f = Fields::read(vm, o, &Calendar::default(), TIME, "")?;
                if !f.any {
                    return Err(nothing(vm));
                }
                let o = options(vm, &vm.arg(c, 1))?.overflow(vm)?;
                let f = f.time(vm, o)?;
                let t = run(vm, || t.with(f, Some(o)))?;
                Ok(wrap(vm, Thing::Time(t)))
            }),
            ("until", 1, |vm, c| {
                let a = this!(vm, c, Time);
                let b = to_time(vm, &vm.arg(c, 0), &Value::Undefined)?;
                let o = options(vm, &vm.arg(c, 1))?.difference(vm)?;
                let d = run(vm, || a.until(&b, o))?;
                Ok(wrap(vm, Thing::Duration(d)))
            }),
            ("since", 1, |vm, c| {
                let a = this!(vm, c, Time);
                let b = to_time(vm, &vm.arg(c, 0), &Value::Undefined)?;
                let o = options(vm, &vm.arg(c, 1))?.difference(vm)?;
                let d = run(vm, || a.since(&b, o))?;
                Ok(wrap(vm, Thing::Duration(d)))
            }),
            ("round", 1, |vm, c| {
                let t = this!(vm, c, Time);
                let o = options_or_text(vm, &vm.arg(c, 0), "smallestUnit")?.rounding(vm)?;
                let t = run(vm, || t.round(o))?;
                Ok(wrap(vm, Thing::Time(t)))
            }),
            ("toString", 0, |vm, c| {
                let t = this!(vm, c, Time);
                let o = options(vm, &vm.arg(c, 0))?.seconds(vm)?;
                let s = run(vm, || t.to_ixdtf_string(o))?;
                Ok(vm.text(s))
            }),
        ],
    );
}

// ---- PlainDateTime ----

fn plain_date_time(vm: &mut Vm, t: Obj) {
    let new = |vm: &mut Vm, c: Call| {
        vm.needs_new(c, "Temporal.PlainDateTime")?;
        let n = numbers::<9>(vm, c, 3)?;
        let calendar = calendar_name(vm, &vm.arg(c, 9))?;
        let (y, m, d) = (small(vm, n[0])?, small(vm, n[1])?, small(vm, n[2])?);
        let t = small_time(vm, &n[3..])?;
        let d = run(vm, || PlainDateTime::try_new(y, m, d, t.0, t.1, t.2, t.3, t.4, t.5, calendar))?;
        wrap_for(vm, c, Thing::DateTime(d))
    };
    let (c, p) = class(vm, t, "PlainDateTime", 3, new, Proto::PlainDateTime);
    from_and_compare!(vm, c, DateTime, to_date_time);
    day_getters!(vm, p, DateTime);
    time_getters!(vm, p, DateTime);
    common!(vm, p, DateTime);
    sums!(vm, p, DateTime);
    differences!(vm, p, DateTime, to_date_time);
    equality!(vm, p, DateTime, to_date_time);
    other_calendar!(vm, p, DateTime);
    vm.methods(
        p,
        &[
            ("with", 1, |vm, c| {
                let d = this!(vm, c, DateTime);
                let o = changes(vm, c)?;
                let f = Fields::read(vm, o, d.calendar(), DATE_TIME, "")?;
                if !f.any {
                    return Err(nothing(vm));
                }
                let o = options(vm, &vm.arg(c, 1))?.overflow(vm)?;
                let f = DateTimeFields { calendar_fields: f.date(vm, o)?, time: f.time(vm, o)? };
                let d = run(vm, || d.with(f, Some(o)))?;
                Ok(wrap(vm, Thing::DateTime(d)))
            }),
            ("withPlainTime", 0, |vm, c| {
                let d = this!(vm, c, DateTime);
                let t = time_argument(vm, c)?;
                let d = run(vm, || d.with_time(t))?;
                Ok(wrap(vm, Thing::DateTime(d)))
            }),
            ("round", 1, |vm, c| {
                let d = this!(vm, c, DateTime);
                let o = options_or_text(vm, &vm.arg(c, 0), "smallestUnit")?.rounding(vm)?;
                let d = run(vm, || d.round(o))?;
                Ok(wrap(vm, Thing::DateTime(d)))
            }),
            ("toZonedDateTime", 1, |vm, c| {
                let d = this!(vm, c, DateTime);
                let zone = time_zone(vm, &vm.arg(c, 0))?;
                let o = options(vm, &vm.arg(c, 1))?.disambiguation(vm)?;
                let z = run(vm, || d.to_zoned_date_time(zone, o))?;
                Ok(wrap(vm, Thing::Zoned(z)))
            }),
            ("toPlainDate", 0, |vm, c| {
                let d = this!(vm, c, DateTime);
                Ok(wrap(vm, Thing::Date(d.to_plain_date())))
            }),
            ("toPlainTime", 0, |vm, c| {
                let d = this!(vm, c, DateTime);
                Ok(wrap(vm, Thing::Time(d.to_plain_time())))
            }),
            ("toString", 0, |vm, c| {
                let d = this!(vm, c, DateTime);
                let o = options(vm, &vm.arg(c, 0))?;
                let calendar = o.calendar_name(vm)?;
                let r = o.seconds(vm)?;
                let s = run(vm, || d.to_ixdtf_string(r, calendar))?;
                Ok(vm.text(s))
            }),
        ],
    );
}

// ---- PlainYearMonth ----

fn plain_year_month(vm: &mut Vm, t: Obj) {
    let new = |vm: &mut Vm, c: Call| {
        vm.needs_new(c, "Temporal.PlainYearMonth")?;
        let n = numbers::<2>(vm, c, 2)?;
        let calendar = calendar_name(vm, &vm.arg(c, 2))?;
        let day = match vm.arg(c, 3) {
            Value::Undefined => None,
            v => Some(truncated(vm, &v)?),
        };
        let (y, m) = (small(vm, n[0])?, small(vm, n[1])?);
        let day = day.map(|d| small(vm, d)).transpose()?;
        let d = run(vm, || PlainYearMonth::try_new(y, m, day, calendar))?;
        wrap_for(vm, c, Thing::YearMonth(d))
    };
    let (c, p) = class(vm, t, "PlainYearMonth", 2, new, Proto::PlainYearMonth);
    from_and_compare!(vm, c, YearMonth, to_year_month);
    month_getters!(vm, p, YearMonth);
    common!(vm, p, YearMonth);
    sums!(vm, p, YearMonth);
    differences!(vm, p, YearMonth, to_year_month);
    equality!(vm, p, YearMonth, to_year_month);
    vm.methods(
        p,
        &[
            ("with", 1, |vm, c| {
                let d = this!(vm, c, YearMonth);
                let o = changes(vm, c)?;
                let f = Fields::read(vm, o, d.calendar(), "era eraYear month monthCode year", "")?;
                if !f.any {
                    return Err(nothing(vm));
                }
                let o = options(vm, &vm.arg(c, 1))?.overflow(vm)?;
                let f = f.year_month(vm, o)?;
                let d = run(vm, || d.with(f, Some(o)))?;
                Ok(wrap(vm, Thing::YearMonth(d)))
            }),
            ("toPlainDate", 1, |vm, c| {
                let d = this!(vm, c, YearMonth);
                let Value::Obj(o) = vm.arg(c, 0) else {
                    return Err(vm.type_error("an object with the day is needed here"));
                };
                let f = Fields::read(vm, o, d.calendar(), "day", "day")?.date(vm, Overflow::Constrain)?;
                let d = run(vm, || d.to_plain_date(Some(f)))?;
                Ok(wrap(vm, Thing::Date(d)))
            }),
            ("toString", 0, |vm, c| {
                let d = this!(vm, c, YearMonth);
                let o = options(vm, &vm.arg(c, 0))?.calendar_name(vm)?;
                Ok(vm.text(d.to_ixdtf_string(o)))
            }),
        ],
    );
}

// ---- PlainMonthDay ----

fn plain_month_day(vm: &mut Vm, t: Obj) {
    let new = |vm: &mut Vm, c: Call| {
        vm.needs_new(c, "Temporal.PlainMonthDay")?;
        let n = numbers::<2>(vm, c, 2)?;
        let calendar = calendar_name(vm, &vm.arg(c, 2))?;
        let year = match vm.arg(c, 3) {
            Value::Undefined => None,
            v => Some(truncated(vm, &v)?),
        };
        let (m, d) = (small(vm, n[0])?, small(vm, n[1])?);
        let year = year.map(|y| small(vm, y)).transpose()?;
        let d = run(vm, || PlainMonthDay::new_with_overflow(m, d, calendar, Overflow::Reject, year))?;
        wrap_for(vm, c, Thing::MonthDay(d))
    };
    let (c, p) = class(vm, t, "PlainMonthDay", 2, new, Proto::PlainMonthDay);
    vm.method(c, "from", 1, |vm, c| {
        let x = to_month_day(vm, &vm.arg(c, 0), &vm.arg(c, 1))?;
        Ok(wrap(vm, Thing::MonthDay(x)))
    });
    getters!(vm, p, MonthDay,
        "calendarId" => |x| text(x.calendar().identifier()),
        "monthCode" => |x| text(x.month_code().as_str()),
        "day" => |x| num(x.day()),
    );
    common!(vm, p, MonthDay);
    equality!(vm, p, MonthDay, to_month_day);
    vm.methods(
        p,
        &[
            ("with", 1, |vm, c| {
                let d = this!(vm, c, MonthDay);
                let o = changes(vm, c)?;
                let f = Fields::read(vm, o, d.calendar(), DATE, "")?;
                if !f.any {
                    return Err(nothing(vm));
                }
                let o = options(vm, &vm.arg(c, 1))?.overflow(vm)?;
                let f = f.date(vm, o)?;
                let d = run(vm, || d.with(f, Some(o)))?;
                Ok(wrap(vm, Thing::MonthDay(d)))
            }),
            ("toPlainDate", 1, |vm, c| {
                let d = this!(vm, c, MonthDay);
                let Value::Obj(o) = vm.arg(c, 0) else {
                    return Err(vm.type_error("an object with the year is needed here"));
                };
                let needed = if has_eras(d.calendar()) { "" } else { "year" };
                let f = Fields::read(vm, o, d.calendar(), "era eraYear year", needed)?;
                let f = f.date(vm, Overflow::Constrain)?;
                let d = run(vm, || d.to_plain_date(Some(f)))?;
                Ok(wrap(vm, Thing::Date(d)))
            }),
            ("toString", 0, |vm, c| {
                let d = this!(vm, c, MonthDay);
                let o = options(vm, &vm.arg(c, 0))?.calendar_name(vm)?;
                Ok(vm.text(d.to_ixdtf_string(o)))
            }),
        ],
    );
}

// ---- ZonedDateTime ----

fn zoned_date_time(vm: &mut Vm, t: Obj) {
    let new = |vm: &mut Vm, c: Call| {
        vm.needs_new(c, "Temporal.ZonedDateTime")?;
        let n = big_argument(vm, &vm.arg(c, 0))?;
        // The instant is checked before anything else is looked at.
        run(vm, || Instant::try_new(n))?;
        let Value::Str(zone) = vm.arg(c, 1) else { return Err(vm.type_error("the time zone must be a string")) };
        let zone = zone.to_text();
        let zone = run(vm, || TimeZone::try_from_identifier_str(&zone))?;
        let calendar = calendar_name(vm, &vm.arg(c, 2))?;
        let z = run(vm, || ZonedDateTime::try_new(n, zone, calendar))?;
        wrap_for(vm, c, Thing::Zoned(z))
    };
    let (c, p) = class(vm, t, "ZonedDateTime", 2, new, Proto::ZonedDateTime);
    vm.methods(
        c,
        &[
            ("from", 1, |vm, c| {
                let z = to_zoned(vm, &vm.arg(c, 0), &vm.arg(c, 1))?;
                Ok(wrap(vm, Thing::Zoned(z)))
            }),
            ("compare", 2, |vm, c| {
                let a = to_zoned(vm, &vm.arg(c, 0), &Value::Undefined)?;
                let b = to_zoned(vm, &vm.arg(c, 1), &Value::Undefined)?;
                Ok(order(a.compare_instant(&b)))
            }),
        ],
    );
    day_getters!(vm, p, Zoned);
    time_getters!(vm, p, Zoned);
    getters!(vm, p, Zoned,
        "epochMilliseconds" => |x| Value::Num(x.epoch_milliseconds() as f64),
        "epochNanoseconds" => |x| big(x.to_instant().as_i128()),
        "offsetNanoseconds" => |x| Value::Num(x.offset_nanoseconds() as f64),
        "offset" => |x| text(&x.offset()),
    );
    vm.getter(p, "timeZoneId", |vm, c| {
        let z = this!(vm, c, Zoned);
        let id = run(vm, || z.time_zone().identifier())?;
        Ok(vm.text(id))
    });
    vm.getter(p, "hoursInDay", |vm, c| {
        let z = this!(vm, c, Zoned);
        run(vm, || z.hours_in_day()).map(Value::Num)
    });
    common!(vm, p, Zoned);
    sums!(vm, p, Zoned);
    differences!(vm, p, Zoned, to_zoned);
    other_calendar!(vm, p, Zoned);
    vm.methods(
        p,
        &[
            ("equals", 1, |vm, c| {
                let a = this!(vm, c, Zoned);
                let b = to_zoned(vm, &vm.arg(c, 0), &Value::Undefined)?;
                run(vm, || a.equals(&b)).map(Value::Bool)
            }),
            ("with", 1, |vm, c| {
                let z = this!(vm, c, Zoned);
                let o = changes(vm, c)?;
                let f = Fields::read(vm, o, z.calendar(), NO_ZONE, "")?;
                if !f.any {
                    return Err(nothing(vm));
                }
                let o = options(vm, &vm.arg(c, 1))?;
                let d = o.disambiguation(vm)?;
                let offset = o.offset(vm, OffsetDisambiguation::Prefer)?;
                let o = o.overflow(vm)?;
                let f = ZonedDateTimeFields { calendar_fields: f.date(vm, o)?, time: f.time(vm, o)?, offset: f.offset };
                let z = run(vm, || z.with(f, Some(d), Some(offset), Some(o)))?;
                Ok(wrap(vm, Thing::Zoned(z)))
            }),
            ("withPlainTime", 0, |vm, c| {
                let z = this!(vm, c, Zoned);
                let t = time_argument(vm, c)?;
                let z = run(vm, || z.with_plain_time(t))?;
                Ok(wrap(vm, Thing::Zoned(z)))
            }),
            ("withTimeZone", 1, |vm, c| {
                let z = this!(vm, c, Zoned);
                let zone = time_zone(vm, &vm.arg(c, 0))?;
                let z = run(vm, || z.with_timezone(zone))?;
                Ok(wrap(vm, Thing::Zoned(z)))
            }),
            ("round", 1, |vm, c| {
                let z = this!(vm, c, Zoned);
                let o = options_or_text(vm, &vm.arg(c, 0), "smallestUnit")?.rounding(vm)?;
                let z = run(vm, || z.round(o))?;
                Ok(wrap(vm, Thing::Zoned(z)))
            }),
            ("startOfDay", 0, |vm, c| {
                let z = this!(vm, c, Zoned);
                let z = run(vm, || z.start_of_day())?;
                Ok(wrap(vm, Thing::Zoned(z)))
            }),
            ("getTimeZoneTransition", 1, |vm, c| {
                let z = this!(vm, c, Zoned);
                let o = options_or_text(vm, &vm.arg(c, 0), "direction")?;
                let direction = o.choice(vm, "direction", |s| match s {
                    "next" => Some(TransitionDirection::Next),
                    "previous" => Some(TransitionDirection::Previous),
                    _ => None,
                })?;
                let Some(direction) = direction else { return Err(vm.range_error("the direction is missing")) };
                let z = run(vm, || z.get_time_zone_transition(direction))?;
                Ok(z.map_or(Value::Null, |z| wrap(vm, Thing::Zoned(z))))
            }),
            ("toInstant", 0, |vm, c| {
                let z = this!(vm, c, Zoned);
                Ok(wrap(vm, Thing::Instant(z.to_instant())))
            }),
            ("toPlainDate", 0, |vm, c| {
                let z = this!(vm, c, Zoned);
                Ok(wrap(vm, Thing::Date(z.to_plain_date())))
            }),
            ("toPlainTime", 0, |vm, c| {
                let z = this!(vm, c, Zoned);
                Ok(wrap(vm, Thing::Time(z.to_plain_time())))
            }),
            ("toPlainDateTime", 0, |vm, c| {
                let z = this!(vm, c, Zoned);
                Ok(wrap(vm, Thing::DateTime(z.to_plain_date_time())))
            }),
            ("toString", 0, |vm, c| {
                let z = this!(vm, c, Zoned);
                let o = options(vm, &vm.arg(c, 0))?;
                let calendar = o.calendar_name(vm)?;
                let precision = o.precision(vm)?;
                let offset = o.choice(vm, "offset", |s| DisplayOffset::from_str(s).ok())?;
                let rounding_mode = o.mode(vm)?;
                let smallest_unit = o.unit(vm, "smallestUnit")?;
                let zone = o.choice(vm, "timeZoneName", |s| DisplayTimeZone::from_str(s).ok())?;
                let r = ToStringRoundingOptions { precision, smallest_unit, rounding_mode };
                let s = run(vm, || {
                    z.to_ixdtf_string(
                        offset.unwrap_or(DisplayOffset::Auto),
                        zone.unwrap_or(DisplayTimeZone::Auto),
                        calendar,
                        r,
                    )
                })?;
                Ok(vm.text(s))
            }),
        ],
    );
}
