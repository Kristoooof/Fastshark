use crate::heap::Flags;
use crate::object::*;
use crate::realm::{Proto, k};
use crate::value::Value;
use crate::vm::{Call, Vm};

const DAY: f64 = 86_400_000.0;
const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// Days since 1970 of the first of a month; `month` may be out of range.
fn days(year: f64, month: f64) -> f64 {
    let y = year + (month / 12.0).floor();
    let m = month.rem_euclid(12.0);
    // Counting from March puts the leap day at the end of the year.
    let (y, m) = if m < 2.0 { (y - 1.0, m + 10.0) } else { (y, m - 2.0) };
    let era = (y / 400.0).floor();
    let yoe = y - era * 400.0;
    let doy = ((153.0 * m + 2.0) / 5.0).floor();
    era * 146_097.0 + yoe * 365.0 + (yoe / 4.0).floor() - (yoe / 100.0).floor() + doy - 719_468.0
}

/// Year, month from 0, day, hour, minute, second, millisecond, day of the week.
pub fn fields(t: f64) -> [f64; 8] {
    let day = (t / DAY).floor();
    let ms = t - day * DAY;
    let z = day + 719_468.0;
    let era = (z / 146_097.0).floor();
    let doe = z - era * 146_097.0;
    let yoe = ((doe - (doe / 1460.0).floor() + (doe / 36_524.0).floor() - (doe / 146_096.0).floor()) / 365.0).floor();
    let doy = doe - (365.0 * yoe + (yoe / 4.0).floor() - (yoe / 100.0).floor());
    let mp = ((5.0 * doy + 2.0) / 153.0).floor();
    let date = doy - ((153.0 * mp + 2.0) / 5.0).floor() + 1.0;
    let month = if mp < 10.0 { mp + 2.0 } else { mp - 10.0 };
    let year = yoe + era * 400.0 + if month < 2.0 { 1.0 } else { 0.0 };
    let part = |unit: f64, n: f64| (ms / unit).floor() % n;
    [
        year,
        month,
        date,
        part(3_600_000.0, 24.0),
        part(60_000.0, 60.0),
        part(1000.0, 60.0),
        ms % 1000.0,
        (day + 4.0).rem_euclid(7.0),
    ]
}

fn make(f: &[f64]) -> f64 {
    let at = |i: usize, d: f64| f.get(i).copied().unwrap_or(d);
    if f.iter().any(|v| !v.is_finite()) {
        return f64::NAN;
    }
    let day = days(at(0, 1970.0).trunc(), at(1, 0.0).trunc()) + at(2, 1.0).trunc() - 1.0;
    day * DAY
        + at(3, 0.0).trunc() * 3_600_000.0
        + at(4, 0.0).trunc() * 60_000.0
        + at(5, 0.0).trunc() * 1000.0
        + at(6, 0.0).trunc()
}

fn clip(t: f64) -> f64 {
    if t.abs() <= 8.64e15 { t.trunc() + 0.0 } else { f64::NAN }
}

pub fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_millis() as f64)
}

impl Vm {
    /// Minutes that the clock on the wall is ahead of UTC.
    fn offset(&self, utc: f64) -> f64 {
        if utc.is_finite() { f64::from((self.time_zone)((utc / 1000.0) as i64)) } else { 0.0 }
    }

    pub fn wall_clock(&self, utc: f64) -> f64 {
        utc + self.offset(utc) * 60_000.0
    }

    fn utc(&self, local: f64) -> f64 {
        let guess = local - self.offset(local) * 60_000.0;
        local - self.offset(guess) * 60_000.0
    }

    fn parse_date(&self, s: &str) -> f64 {
        let s = s.trim();
        iso(s).map_or_else(
            || loose(s).map_or(f64::NAN, |(t, zone)| zone.map_or_else(|| self.utc(t), |z| t - z * 60_000.0)),
            |(t, zone)| zone.map_or_else(|| self.utc(t), |z| t - z * 60_000.0),
        )
    }
}

/// `2024-05-01T12:30:00.000Z`: local time, or the zone in minutes.
fn iso(s: &str) -> Option<(f64, Option<f64>)> {
    let b = s.as_bytes();
    let mut i = 0;
    let digits = |i: &mut usize, n: usize| -> Option<f64> {
        let t = s.get(*i..*i + n)?;
        *i += n;
        t.bytes().all(|b| b.is_ascii_digit()).then(|| t.parse().ok()).flatten()
    };
    let year = if matches!(b.first(), Some(b'+' | b'-')) {
        i = 1;
        let year = digits(&mut i, 6)?;
        if year == 0.0 && b[0] == b'-' {
            return None;
        }
        if b[0] == b'-' { -year } else { year }
    } else {
        digits(&mut i, 4)?
    };
    let mut f = [year, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0];
    for part in f.iter_mut().take(3).skip(1) {
        if b.get(i) != Some(&b'-') {
            break;
        }
        i += 1;
        *part = digits(&mut i, 2)?;
    }
    f[1] = if i > 4 { f[1] - 1.0 } else { 0.0 };
    if !(0.0..12.0).contains(&f[1]) || !(1.0..=31.0).contains(&f[2]) {
        return None;
    }
    // A date alone is in UTC.
    let mut zone = Some(0.0);
    if matches!(b.get(i), Some(b'T' | b't' | b' ')) {
        i += 1;
        zone = None;
        f[3] = digits(&mut i, 2)?;
        if b.get(i) != Some(&b':') {
            return None;
        }
        i += 1;
        f[4] = digits(&mut i, 2)?;
        if b.get(i) == Some(&b':') {
            i += 1;
            f[5] = digits(&mut i, 2)?;
            if b.get(i) == Some(&b'.') {
                let end = (i + 1..b.len()).find(|x| !b[*x].is_ascii_digit()).unwrap_or(b.len());
                f[6] = (format!("0{}", &s[i..end]).parse::<f64>().ok()? * 1000.0).trunc();
                i = end;
            }
        }
        if f[3] > 24.0 || f[4] > 59.0 || f[5] > 59.0 {
            return None;
        }
        match b.get(i) {
            Some(b'Z' | b'z') => {
                zone = Some(0.0);
                i += 1;
            }
            Some(sign @ (b'+' | b'-')) => {
                i += 1;
                let h = digits(&mut i, 2)?;
                if b.get(i) == Some(&b':') {
                    i += 1;
                }
                let m = digits(&mut i, 2)?;
                zone = Some((h * 60.0 + m) * if *sign == b'-' { -1.0 } else { 1.0 });
            }
            _ => {}
        }
    }
    (i == b.len()).then(|| (make(&f), zone))
}

/// `Wed, 01 May 2024 12:30:00 GMT+0200`, `May 1, 2024`, `5/1/2024`…
fn loose(s: &str) -> Option<(f64, Option<f64>)> {
    let (mut year, mut month, mut day) = (None, None, None);
    let mut time = [0.0; 3];
    let mut zone = None;
    let mut pm = None;
    let text = match s.find('(') {
        Some(i) => &s[..i],
        None => s,
    };
    let text = text.replace(',', " ");
    for word in text.split_whitespace() {
        if word.contains(':') {
            for (i, p) in word.split(':').take(3).enumerate() {
                time[i] = p.split('.').next()?.parse().ok()?;
            }
            continue;
        }
        let parts: Vec<&str> = word.split(['/', '-', '.']).filter(|p| !p.is_empty()).collect();
        if parts.len() == 3 && parts.iter().all(|p| p.bytes().all(|b| b.is_ascii_digit())) {
            let n: Vec<f64> = parts.iter().filter_map(|p| p.parse().ok()).collect();
            if parts[0].len() == 4 {
                (year, month, day) = (Some(n[0]), Some(n[1] - 1.0), Some(n[2]));
            } else {
                (month, day, year) = (Some(n[0] - 1.0), Some(n[1]), Some(n[2]));
            }
            continue;
        }
        let lower = word.to_ascii_lowercase();
        if let Some(m) = MONTHS
            .iter()
            .position(|m| lower.len() >= 3 && m.to_ascii_lowercase().starts_with(lower.get(..3).unwrap_or("?")))
            && !lower.starts_with(|c: char| c.is_ascii_digit())
        {
            month = Some(m as f64);
            continue;
        }
        match lower.as_str() {
            "am" | "pm" => pm = Some(lower == "pm"),
            "z" => zone = Some(0.0),
            _ if lower.starts_with("gmt")
                || lower.starts_with("utc")
                || lower.starts_with(['+', '-']) && !lower[1..].contains('-') =>
            {
                let rest = lower.trim_start_matches("gmt").trim_start_matches("utc").replace(':', "");
                let v: f64 = if rest.is_empty() { 0.0 } else { rest.parse().ok()? };
                zone = Some((v / 100.0).trunc() * 60.0 + v % 100.0);
            }
            _ => {
                let digits: String = lower.chars().take_while(char::is_ascii_digit).collect();
                match digits.parse::<f64>() {
                    Ok(n) if day.is_none() && n <= 31.0 && digits.len() < 3 => day = Some(n),
                    Ok(n) => year = Some(n),
                    Err(_)
                        if DAYS.iter().any(|d| d.to_ascii_lowercase().starts_with(lower.get(..3).unwrap_or("?"))) => {}
                    Err(_) => return None,
                }
            }
        }
    }
    let year = year.map(|y| {
        if y < 50.0 {
            y + 2000.0
        } else if y < 100.0 {
            y + 1900.0
        } else {
            y
        }
    })?;
    match pm {
        Some(true) if time[0] < 12.0 => time[0] += 12.0,
        Some(false) if time[0] == 12.0 => time[0] = 0.0,
        _ => {}
    }
    Some((make(&[year, month?, day.unwrap_or(1.0), time[0], time[1], time[2]]), zone))
}

pub fn install(vm: &mut Vm) {
    let c = vm.constructor("Date", 7, construct, Proto::Date);
    vm.methods(
        c,
        &[
            ("now", 0, |_, _| Ok(Value::Num(now()))),
            ("parse", 1, |vm, c| {
                let s = vm.arg(c, 0);
                let s = vm.to_str(&s)?.to_text();
                Ok(Value::Num(clip(vm.parse_date(&s))))
            }),
            ("UTC", 7, |vm, c| {
                let f = numbers(vm, c)?;
                Ok(Value::Num(if f.is_empty() { f64::NAN } else { clip(make(&f)) }))
            }),
        ],
    );
    let p = vm.proto(Proto::Date);
    macro_rules! parts {
        ($($i:literal $get:literal $get_utc:literal $set:literal $set_utc:literal $n:literal),+ $(,)?) => {
            $(
                vm.method(p, $get, 0, |vm, c| get(vm, c, $i, false));
                vm.method(p, $get_utc, 0, |vm, c| get(vm, c, $i, true));
                if $n > 0 {
                    vm.method(p, $set, $n, |vm, c| set(vm, c, $i, $n, false));
                    vm.method(p, $set_utc, $n, |vm, c| set(vm, c, $i, $n, true));
                }
            )+
        };
    }
    parts! {
        0 "getFullYear" "getUTCFullYear" "setFullYear" "setUTCFullYear" 3,
        1 "getMonth" "getUTCMonth" "setMonth" "setUTCMonth" 2,
        2 "getDate" "getUTCDate" "setDate" "setUTCDate" 1,
        3 "getHours" "getUTCHours" "setHours" "setUTCHours" 4,
        4 "getMinutes" "getUTCMinutes" "setMinutes" "setUTCMinutes" 3,
        5 "getSeconds" "getUTCSeconds" "setSeconds" "setUTCSeconds" 2,
        6 "getMilliseconds" "getUTCMilliseconds" "setMilliseconds" "setUTCMilliseconds" 1,
        7 "getDay" "getUTCDay" "" "" 0,
    }
    vm.methods(
        p,
        &[
            ("getTime", 0, |vm, c| this_time(vm, c).map(Value::Num)),
            ("valueOf", 0, |vm, c| this_time(vm, c).map(Value::Num)),
            ("getYear", 0, |vm, c| {
                let t = this_time(vm, c)?;
                Ok(Value::Num(if t.is_nan() { t } else { fields(vm.wall_clock(t))[0] - 1900.0 }))
            }),
            ("getTimezoneOffset", 0, |vm, c| {
                let t = this_time(vm, c)?;
                Ok(Value::Num(if t.is_nan() { t } else { 0.0 - vm.offset(t) }))
            }),
            ("setTime", 1, |vm, c| {
                this_time(vm, c)?;
                let t = vm.arg(c, 0);
                let t = clip(vm.to_number(&t)?);
                store(vm, c, t)
            }),
            ("toISOString", 0, |vm, c| {
                let t = this_time(vm, c)?;
                if t.is_nan() {
                    return Err(vm.range_error("Invalid time value"));
                }
                Ok(vm.text(iso_text(t)))
            }),
            ("toJSON", 1, |vm, c| {
                let this = vm.this(c);
                let v = vm.to_primitive(&this, "number")?;
                if matches!(v, Value::Num(n) if !n.is_finite()) {
                    return Ok(Value::Null);
                }
                let key = vm.heap.key("toISOString");
                vm.call_method(&this, key, &[])
            }),
            ("toString", 0, |vm, c| show(vm, c, true, true)),
            ("toDateString", 0, |vm, c| show(vm, c, true, false)),
            ("toTimeString", 0, |vm, c| show(vm, c, false, true)),
            ("toUTCString", 0, to_utc_string),
            ("setYear", 1, set_year),
            ("toLocaleString", 0, |vm, c| locale(vm, c, true, true)),
            ("toLocaleDateString", 0, |vm, c| locale(vm, c, true, false)),
            ("toLocaleTimeString", 0, |vm, c| locale(vm, c, false, true)),
        ],
    );
    let key = vm.heap.key("toUTCString");
    if let Some(f) = vm.heap.find(p, key) {
        let key = vm.heap.key("toGMTString");
        vm.define_hidden(p, key, f.value);
    }
    let f = vm.native("[Symbol.toPrimitive]", 1, |vm, c| {
        let (this, hint) = (vm.this(c), vm.arg(c, 0));
        if !matches!(this, Value::Obj(_)) {
            return Err(vm.wrong_this("Date.prototype[Symbol.toPrimitive]"));
        }
        let order = match &hint {
            Value::Str(s) if s.is("number") => [k::VALUE_OF, k::TO_STRING],
            Value::Str(s) if s.is("string") || s.is("default") => [k::TO_STRING, k::VALUE_OF],
            _ => return Err(vm.type_error("Invalid hint")),
        };
        for name in order {
            let f = vm.get_v(&this, name)?;
            if vm.is_callable(&f) {
                let v = vm.call(&f, this.clone(), &[])?;
                if v.as_obj().is_none() {
                    return Ok(v);
                }
            }
        }
        Err(vm.type_error("Cannot convert object to primitive value"))
    });
    vm.heap.put(p, k::TO_PRIMITIVE, Value::Obj(f), Flags::CONFIGURABLE);
}

fn numbers(vm: &mut Vm, c: Call) -> Res<Vec<f64>> {
    let mut f: Vec<f64> = vm.args(c).to_vec().iter().take(7).map(|v| vm.to_number(v)).collect::<Res<_>>()?;
    if let Some(y) = f.first_mut().filter(|y| (0.0..100.0).contains(&y.trunc())) {
        *y = y.trunc() + 1900.0;
    }
    Ok(f)
}

fn construct(vm: &mut Vm, c: Call) -> Res {
    if c.new_target.is_none() {
        let t = now();
        let text = date_text(vm, t, true, true);
        return Ok(vm.text(text));
    }
    let t = match c.argc {
        0 => now(),
        1 => {
            let v = vm.arg(c, 0);
            let own = v.as_obj().and_then(|o| if let Kind::Date(t) = vm.heap.kind(o) { Some(*t) } else { None });
            match own {
                Some(t) => t,
                None => match vm.to_primitive(&v, "default")? {
                    Value::Str(s) => vm.parse_date(&s.to_text()),
                    v => vm.to_number(&v)?,
                },
            }
        }
        _ => {
            let f = numbers(vm, c)?;
            vm.utc(make(&f))
        }
    };
    vm.new_for(c, Proto::Date, Kind::Date(clip(t))).map(Value::Obj)
}

pub fn this_time(vm: &mut Vm, c: Call) -> Res<f64> {
    if let Value::Obj(o) = vm.this(c)
        && let Kind::Date(t) = vm.heap.kind(o)
    {
        return Ok(*t);
    }
    Err(vm.type_error("this is not a Date object."))
}

fn store(vm: &mut Vm, c: Call, t: f64) -> Res {
    this_time(vm, c)?;
    if let Value::Obj(o) = vm.this(c) {
        *vm.heap.kind_mut(o) = Kind::Date(t);
    }
    Ok(Value::Num(t))
}

fn get(vm: &mut Vm, c: Call, i: usize, utc: bool) -> Res {
    let t = this_time(vm, c)?;
    if t.is_nan() {
        return Ok(Value::Num(t));
    }
    Ok(Value::Num(fields(if utc { t } else { vm.wall_clock(t) })[i]))
}

fn set(vm: &mut Vm, c: Call, i: usize, n: usize, utc: bool) -> Res {
    let mut t = this_time(vm, c)?;
    let new: Vec<f64> = vm.args(c).to_vec().iter().take(n).map(|v| vm.to_number(v)).collect::<Res<_>>()?;
    if t.is_nan() {
        if i > 0 {
            return Ok(Value::Num(t));
        }
        t = 0.0;
    }
    let mut f = fields(if utc { t } else { vm.wall_clock(t) });
    if new.is_empty() {
        f[i] = f64::NAN;
    }
    new.into_iter().enumerate().for_each(|(x, v)| f[i + x] = v);
    let t = make(&f[..7]);
    let t = clip(if utc { t } else { vm.utc(t) });
    store(vm, c, t)
}

fn set_year(vm: &mut Vm, c: Call) -> Res {
    let t = this_time(vm, c)?;
    let y = vm.arg(c, 0);
    let y = vm.to_number(&y)?;
    if y.is_nan() {
        return store(vm, c, y);
    }
    let mut f = fields(if t.is_nan() { 0.0 } else { vm.wall_clock(t) });
    f[0] = if (0.0..=99.0).contains(&y.trunc()) { y.trunc() + 1900.0 } else { y };
    let t = clip(vm.utc(make(&f[..7])));
    store(vm, c, t)
}

fn iso_text(t: f64) -> String {
    let [y, mo, d, h, mi, s, ms, _] = fields(t);
    let year = if (0.0..10_000.0).contains(&y) {
        format!("{y:04}")
    } else {
        format!("{}{:06}", if y < 0.0 { '-' } else { '+' }, y.abs())
    };
    format!("{year}-{:02}-{d:02}T{h:02}:{mi:02}:{s:02}.{ms:03}Z", mo + 1.0)
}

fn year_text(y: f64) -> String {
    format!("{}{:04}", if y < 0.0 { "-" } else { "" }, y.abs())
}

fn date_text(vm: &Vm, t: f64, date: bool, time: bool) -> String {
    if t.is_nan() {
        return "Invalid Date".into();
    }
    let [y, mo, d, h, mi, s, _, w] = fields(vm.wall_clock(t));
    let mut out = Vec::new();
    if date {
        out.push(format!("{} {} {d:02} {}", &DAYS[w as usize][..3], &MONTHS[mo as usize][..3], year_text(y)));
    }
    if time {
        let o = vm.offset(t);
        let (sign, o) = (if o < 0.0 { '-' } else { '+' }, o.abs());
        out.push(format!("{h:02}:{mi:02}:{s:02} GMT{sign}{:02}{:02}", (o / 60.0).floor(), o % 60.0));
        out.extend(super::zones::long_name(&vm.zone, &vm.language, (t / 1000.0) as i64).map(|n| format!("({n})")));
    }
    out.join(" ")
}

fn show(vm: &mut Vm, c: Call, date: bool, time: bool) -> Res {
    let t = this_time(vm, c)?;
    let text = date_text(vm, t, date, time);
    Ok(vm.text(text))
}

fn to_utc_string(vm: &mut Vm, c: Call) -> Res {
    let t = this_time(vm, c)?;
    if t.is_nan() {
        return Ok(Value::str("Invalid Date"));
    }
    let [y, mo, d, h, mi, s, _, w] = fields(t);
    let (day, month) = (&DAYS[w as usize][..3], &MONTHS[mo as usize][..3]);
    Ok(vm.text(format!("{day}, {d:02} {month} {} {h:02}:{mi:02}:{s:02} GMT", year_text(y))))
}

const MONTHS_HU: [&str; 12] = [
    "január",
    "február",
    "március",
    "április",
    "május",
    "június",
    "július",
    "augusztus",
    "szeptember",
    "október",
    "november",
    "december",
];
const DAYS_HU: [&str; 7] = ["vasárnap", "hétfő", "kedd", "szerda", "csütörtök", "péntek", "szombat"];

fn locale(vm: &mut Vm, c: Call, date: bool, time: bool) -> Res {
    let t = this_time(vm, c)?;
    let (locale, options) = (vm.arg(c, 0), vm.arg(c, 1));
    vm.format_date(t, &locale, &options, date, time)
}

impl Vm {
    /// Dates the way people write them. `date` and `time` are what is shown
    /// when the options do not say.
    pub fn format_date(&mut self, t: f64, locale: &Value, options: &Value, date: bool, time: bool) -> Res {
        if t.is_nan() {
            return Ok(Value::str("Invalid Date"));
        }
        let language = self.language_of(locale)?;
        let mut o = std::collections::HashMap::new();
        for name in [
            "weekday",
            "year",
            "month",
            "day",
            "hour",
            "minute",
            "second",
            "hour12",
            "timeZone",
            "dateStyle",
            "timeStyle",
        ] {
            let key = self.heap.key(name);
            let v = if options.is_nullish() { Value::Undefined } else { self.get_v(options, key)? };
            if !v.is_undefined() {
                o.insert(name, self.display(&v));
            }
        }
        let style = |o: &mut std::collections::HashMap<&str, String>, name: &str, all: &[(&'static str, &str)]| {
            if o.contains_key(name) {
                all.iter().for_each(|(k, v)| drop(o.insert(k, v.to_string())));
            }
        };
        if let Some(s) = o.get("dateStyle").cloned() {
            let month = if s == "short" {
                "2-digit"
            } else if s == "medium" {
                "short"
            } else {
                "long"
            };
            style(&mut o, "dateStyle", &[("year", "numeric"), ("month", month), ("day", "numeric")]);
            if s == "full" {
                o.insert("weekday", "long".into());
            }
        }
        if let Some(s) = o.get("timeStyle").cloned() {
            style(&mut o, "timeStyle", &[("hour", "numeric"), ("minute", "2-digit")]);
            if s != "short" {
                o.insert("second", "2-digit".into());
            }
        }
        if !["weekday", "year", "month", "day", "hour", "minute", "second"].iter().any(|n| o.contains_key(n)) {
            if date {
                ["year", "month", "day"].iter().for_each(|n| drop(o.insert(n, "numeric".into())));
            }
            if time {
                ["hour", "minute", "second"].iter().for_each(|n| drop(o.insert(n, "numeric".into())));
            }
        }
        let utc = o.get("timeZone").is_some_and(|z| matches!(z.as_str(), "UTC" | "GMT"));
        let [y, mo, d, h, mi, s, _, w] = fields(if utc { t } else { self.wall_clock(t) });
        let hungarian = language.starts_with("hu");
        let english = language.starts_with("en");
        let (months, week) = if hungarian { (&MONTHS_HU, &DAYS_HU) } else { (&MONTHS, &DAYS) };
        let short = |s: &str| s.chars().take(3).collect::<String>();
        let two = |v: f64, how: &str| if how == "2-digit" { format!("{v:02}") } else { format!("{v}") };
        let year = o.get("year").map(|h| if h == "2-digit" { format!("{:02}", y % 100.0) } else { format!("{y}") });
        let named = matches!(o.get("month").map(String::as_str), Some("long" | "short" | "narrow"));
        let month = o.get("month").map(|h| match h.as_str() {
            "long" => months[mo as usize].to_string(),
            "short" if hungarian => {
                // Usual abbreviations, with a point.
                let m = [
                    "jan.", "febr.", "márc.", "ápr.", "máj.", "jún.", "júl.", "aug.", "szept.", "okt.", "nov.", "dec.",
                ];
                m[mo as usize].to_string()
            }
            "short" => short(months[mo as usize]),
            "narrow" => months[mo as usize].chars().take(1).collect(),
            h if hungarian => two(mo + 1.0, if h == "numeric" && o.contains_key("year") { "2-digit" } else { h }),
            h => two(mo + 1.0, h),
        });
        let day = o.get("day").map(|h| two(d, if hungarian && !named && month.is_some() { "2-digit" } else { h }));
        let weekday =
            o.get("weekday").map(|h| if h == "long" { week[w as usize].to_string() } else { short(week[w as usize]) });
        let text = if hungarian {
            let mut parts = Vec::new();
            parts.extend(year.map(|y| if month.is_some() || day.is_some() { format!("{y}.") } else { y }));
            parts.extend(month.map(|m| if named { m } else { format!("{m}.") }));
            let lonely = parts.is_empty();
            parts.extend(day.map(|d| if lonely { d } else { format!("{d}.") }));
            let date = parts.join(" ");
            match weekday {
                Some(w) if date.is_empty() => w,
                Some(w) => format!("{date}, {w}"),
                None => date,
            }
        } else if english && named {
            let md: Vec<String> = [month, day].into_iter().flatten().collect();
            let all: Vec<String> =
                [weekday, Some(md.join(" ")).filter(|s| !s.is_empty()), year].into_iter().flatten().collect();
            all.join(", ")
        } else if english {
            let date: Vec<String> = [month, day, year].into_iter().flatten().collect();
            [weekday, Some(date.join("/")).filter(|s| !s.is_empty())]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(", ")
        } else {
            let date: Vec<String> = [day, month, year].into_iter().flatten().collect();
            let date = date.join(if named { " " } else { "." });
            [weekday, Some(date).filter(|s| !s.is_empty())].into_iter().flatten().collect::<Vec<_>>().join(", ")
        };
        let mut clock = String::new();
        if o.contains_key("hour") || o.contains_key("minute") || o.contains_key("second") {
            let twelve = o.get("hour12").map_or(english, |v| v == "true");
            let hour = if twelve { (h + 11.0) % 12.0 + 1.0 } else { h };
            let mut parts = Vec::new();
            if let Some(how) = o.get("hour") {
                parts.push(two(hour, if twelve || hungarian { how } else { "2-digit" }));
            }
            if o.contains_key("minute") {
                parts.push(format!("{mi:02}"));
            }
            if o.contains_key("second") {
                parts.push(format!("{s:02}"));
            }
            clock = parts.join(":");
            if twelve && o.contains_key("hour") {
                clock += if h < 12.0 { " AM" } else { " PM" };
            }
        }
        let between = if english { ", " } else { " " };
        let both = !text.is_empty() && !clock.is_empty();
        Ok(self.text(format!("{text}{}{clock}", if both { between } else { "" })))
    }
}
