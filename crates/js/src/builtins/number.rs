//! `Number`, `BigInt`, `Math` and the global functions.

use crate::bigint::BigInt;
use crate::convert::{number_to_radix, number_to_string, shortest, to_int32, trim};
use crate::jit::Known;
use crate::object::*;
use crate::realm::Proto;
use crate::value::{Str, Value};
use crate::vm::{Call, Vm};
use std::rc::Rc;

pub fn install(vm: &mut Vm) {
    let p = vm.proto(Proto::Number);
    *vm.heap.kind_mut(p) = Kind::Primitive(Value::Num(0.0));
    let c = vm.constructor("Number", 1, number, Proto::Number);
    for (name, v) in [
        ("MAX_VALUE", f64::MAX),
        ("MIN_VALUE", 5e-324),
        ("NaN", f64::NAN),
        ("NEGATIVE_INFINITY", f64::NEG_INFINITY),
        ("POSITIVE_INFINITY", f64::INFINITY),
        ("MAX_SAFE_INTEGER", 9007199254740991.0),
        ("MIN_SAFE_INTEGER", -9007199254740991.0),
        ("EPSILON", f64::EPSILON),
    ] {
        vm.constant(c, name, Value::Num(v));
    }
    fn whole(v: &Value) -> bool {
        matches!(v, Value::Num(n) if n.is_finite() && n.fract() == 0.0)
    }
    vm.methods(
        c,
        &[
            ("isFinite", 1, |vm, c| Ok(Value::Bool(matches!(vm.arg(c, 0), Value::Num(n) if n.is_finite())))),
            ("isNaN", 1, |vm, c| Ok(Value::Bool(matches!(vm.arg(c, 0), Value::Num(n) if n.is_nan())))),
            ("isInteger", 1, |vm, c| Ok(Value::Bool(whole(&vm.arg(c, 0))))),
            ("isSafeInteger", 1, |vm, c| {
                let v = vm.arg(c, 0);
                Ok(Value::Bool(whole(&v) && matches!(v, Value::Num(n) if n.abs() <= 9007199254740991.0)))
            }),
        ],
    );
    vm.methods(
        p,
        &[
            ("toString", 1, number_to_text),
            ("toLocaleString", 0, to_locale),
            ("toFixed", 1, to_fixed),
            ("toPrecision", 1, to_precision),
            ("toExponential", 1, to_exponential),
            ("valueOf", 0, |vm, c| this_number(vm, c).map(Value::Num)),
        ],
    );
    let global = vm.global;
    for (name, length, f) in [
        ("parseInt", 2, parse_int as Native),
        ("parseFloat", 1, parse_float),
        ("isNaN", 1, |vm, c| {
            let v = vm.arg(c, 0);
            Ok(Value::Bool(vm.to_number(&v)?.is_nan()))
        }),
        ("isFinite", 1, |vm, c| {
            let v = vm.arg(c, 0);
            Ok(Value::Bool(vm.to_number(&v)?.is_finite()))
        }),
        ("encodeURIComponent", 1, |vm, c| encode(vm, c, "-_.!~*'()")),
        ("encodeURI", 1, |vm, c| encode(vm, c, "-_.!~*'();/?:@&=+$,#")),
        ("decodeURIComponent", 1, |vm, c| decode(vm, c, "")),
        ("decodeURI", 1, |vm, c| decode(vm, c, ";/?:@&=+$,#")),
        ("escape", 1, escape),
        ("unescape", 1, unescape),
        ("eval", 1, eval),
    ] {
        let f = vm.method(global, name, length, f);
        if name == "eval" {
            vm.eval = Some(f);
        }
        if name.starts_with("parse") {
            let key = vm.heap.key(name);
            vm.define_hidden(c, key, Value::Obj(f));
        }
    }
    for (name, v) in
        [("NaN", Value::Num(f64::NAN)), ("Infinity", Value::Num(f64::INFINITY)), ("undefined", Value::Undefined)]
    {
        vm.constant(global, name, v);
    }

    let c = vm.constructor("BigInt", 1, bigint, Proto::BigInt);
    vm.methods(c, &[("asIntN", 2, |vm, c| wrap(vm, c, true)), ("asUintN", 2, |vm, c| wrap(vm, c, false))]);
    let p = vm.proto(Proto::BigInt);
    vm.methods(
        p,
        &[
            ("toString", 0, bigint_to_text),
            ("toLocaleString", 0, |vm, c| {
                let b = this_bigint(vm, c)?;
                Ok(vm.text(b.to_string_radix(10)))
            }),
            ("valueOf", 0, |vm, c| this_bigint(vm, c).map(Value::BigInt)),
        ],
    );
    vm.tag(p, "BigInt");
    math(vm);
}

fn number(vm: &mut Vm, c: Call) -> Res {
    let v = vm.arg(c, 0);
    let n = match c.argc {
        0 => 0.0,
        _ => match vm.to_numeric(&v)? {
            Value::BigInt(b) => b.to_f64(),
            Value::Num(n) => n,
            _ => f64::NAN,
        },
    };
    if c.new_target.is_none() {
        return Ok(Value::Num(n));
    }
    vm.new_for(c, Proto::Number, Kind::Primitive(Value::Num(n))).map(Value::Obj)
}

fn this_number(vm: &mut Vm, c: Call) -> Res<f64> {
    match vm.this(c) {
        Value::Num(n) => return Ok(n),
        Value::Obj(o) => {
            if let Kind::Primitive(Value::Num(n)) = vm.heap.kind(o) {
                return Ok(*n);
            }
        }
        _ => {}
    }
    Err(vm.wrong_this("Method of Number"))
}

fn radix(vm: &mut Vm, c: Call) -> Res<u32> {
    let r = vm.arg(c, 0);
    let r = if r.is_undefined() { 10.0 } else { vm.to_integer(&r)? };
    if (2.0..=36.0).contains(&r) {
        Ok(r as u32)
    } else {
        Err(vm.range_error("toString() radix must be between 2 and 36"))
    }
}

fn number_to_text(vm: &mut Vm, c: Call) -> Res {
    let n = this_number(vm, c)?;
    let r = radix(vm, c)?;
    Ok(Value::Str(if r == 10 { vm.number_string(n) } else { Str::new(&number_to_radix(n, r)) }))
}

/// Exact decimal digits of a number, rounded half up to `places` after the
/// point.
fn fixed(n: f64, places: usize) -> String {
    // Rust rounds halves to even, scripts expect them to go up.
    let exact = format!("{:.*}", 1100.min(places + 60), n.abs());
    let point = exact.find('.').unwrap_or(exact.len());
    let cut = point + 1 + places;
    let up = exact.as_bytes().get(cut).is_some_and(|d| *d >= b'5');
    let mut digits: Vec<u8> = exact.bytes().take(cut).filter(|b| *b != b'.').collect();
    if up {
        let mut i = digits.len();
        loop {
            if i == 0 {
                digits.insert(0, b'1');
                break;
            }
            i -= 1;
            if digits[i] == b'9' {
                digits[i] = b'0';
            } else {
                digits[i] += 1;
                break;
            }
        }
    }
    let whole = digits.len() - places;
    let mut out = String::from_utf8_lossy(&digits[..whole]).into_owned();
    if places > 0 {
        out = out + "." + &String::from_utf8_lossy(&digits[whole..]);
    }
    if n < 0.0 && out.bytes().any(|b| (b'1'..=b'9').contains(&b)) { format!("-{out}") } else { out }
}

fn digits_arg(vm: &mut Vm, c: Call) -> Res<Option<f64>> {
    let v = vm.arg(c, 0);
    if v.is_undefined() { Ok(None) } else { vm.to_integer(&v).map(Some) }
}

fn check_digits(vm: &mut Vm, n: Option<f64>, low: f64) -> Res<usize> {
    let n = n.unwrap_or(low);
    if n < low || n > 100.0 {
        return Err(vm.range_error("digits argument must be between 0 and 100"));
    }
    Ok(n as usize)
}

fn to_fixed(vm: &mut Vm, c: Call) -> Res {
    let n = this_number(vm, c)?;
    let places = digits_arg(vm, c)?;
    let places = check_digits(vm, places, 0.0)?;
    Ok(vm.text(if n.is_finite() && n.abs() < 1e21 { fixed(n, places) } else { number_to_string(n) }))
}

/// `count` significant digits and the exponent of the first.
fn significant(n: f64, count: usize) -> (String, i32) {
    let take = |count: usize| {
        let s = format!("{:.*e}", count - 1, n);
        let (m, e) = s.split_once('e').unwrap_or((&s, "0"));
        (m.replace('.', ""), e.parse::<i32>().unwrap_or(0))
    };
    let (mut digits, mut e) = take(count);
    // Halves go up, but Rust rounds them to even. No number has more digits.
    let (all, exact) = take(800);
    let tail = &all[count..];
    if exact == e && tail.starts_with('5') && tail[1..].bytes().all(|b| b == b'0') && all.starts_with(&digits) {
        let mut b = digits.into_bytes();
        let last = b.iter().rposition(|d| *d != b'9');
        match last {
            Some(i) => {
                b[i] += 1;
                b[i + 1..].fill(b'0');
            }
            None => {
                b.fill(b'0');
                b[0] = b'1';
                e += 1;
            }
        }
        digits = String::from_utf8_lossy(&b).into_owned();
    }
    (digits, e)
}

fn exponential(digits: &str, e: i32) -> String {
    let rest = if digits.len() > 1 { format!(".{}", &digits[1..]) } else { String::new() };
    format!("{}{rest}e{}{}", &digits[..1], if e < 0 { '-' } else { '+' }, e.abs())
}

fn to_precision(vm: &mut Vm, c: Call) -> Res {
    let n = this_number(vm, c)?;
    let Some(p) = digits_arg(vm, c)? else { return Ok(vm.text(number_to_string(n))) };
    if !n.is_finite() {
        return Ok(vm.text(number_to_string(n)));
    }
    let p = check_digits(vm, Some(p), 1.0)?;
    let (d, e) = significant(n.abs(), p);
    let text = if e < -6 || e >= p as i32 {
        exponential(&d, e)
    } else if e < 0 {
        format!("0.{}{d}", "0".repeat(-e as usize - 1))
    } else if e as usize + 1 == p {
        d
    } else {
        format!("{}.{}", &d[..e as usize + 1], &d[e as usize + 1..])
    };
    Ok(vm.text(if n < 0.0 { format!("-{text}") } else { text }))
}

fn to_exponential(vm: &mut Vm, c: Call) -> Res {
    let n = this_number(vm, c)?;
    let places = digits_arg(vm, c)?;
    if !n.is_finite() {
        return Ok(vm.text(number_to_string(n)));
    }
    let places = if places.is_some() { Some(check_digits(vm, places, 0.0)?) } else { None };
    let (d, e) = match places {
        Some(p) => significant(n.abs(), p + 1),
        None if n == 0.0 => ("0".into(), 0),
        None => {
            let (d, point) = shortest(n.abs());
            (d, point - 1)
        }
    };
    let text = exponential(&d, e);
    Ok(vm.text(if n < 0.0 { format!("-{text}") } else { text }))
}

/// Digits in groups of three, the way the given language writes them.
pub fn group_digits(n: f64, min: usize, max: usize, language: &str, group: bool) -> String {
    if !n.is_finite() {
        return if n.is_nan() {
            "NaN".into()
        } else if n > 0.0 {
            "∞".into()
        } else {
            "-∞".into()
        };
    }
    let s = fixed(n, max);
    let (whole, part) = s.split_once('.').unwrap_or((&s, ""));
    let mut part = part.to_string();
    while part.len() > min && part.ends_with('0') {
        part.pop();
    }
    let (point, comma) = match language.split('-').next().unwrap_or_default() {
        "en" | "ja" | "zh" | "ko" | "he" | "th" => (".", ","),
        "de" | "es" | "it" | "nl" | "pt" | "tr" | "id" | "da" | "el" | "ro" | "hr" | "sl" | "sr" | "vi" => (",", "."),
        _ => (",", "\u{A0}"),
    };
    let (sign, whole) = whole.strip_prefix('-').map_or(("", whole), |w| ("-", w));
    // Hungarian, Polish and Spanish leave numbers with four digits alone.
    let few = matches!(language.get(..2), Some("hu" | "pl" | "es" | "pt" | "bg")) && whole.len() < 5;
    let mut out = String::from(sign);
    for (i, d) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 && group && !few {
            out += comma;
        }
        out.push(d);
    }
    if !part.is_empty() {
        out = out + point + &part;
    }
    out
}

fn to_locale(vm: &mut Vm, c: Call) -> Res {
    let n = this_number(vm, c)?;
    let (locale, options) = (vm.arg(c, 0), vm.arg(c, 1));
    vm.format_number(n, &locale, &options)
}

impl Vm {
    pub fn language_of(&mut self, locale: &Value) -> Res<String> {
        let v = match locale {
            Value::Obj(o) => self.get_index(*o, 0)?,
            v => v.clone(),
        };
        let Value::Str(s) = v else { return Ok(self.language.clone()) };
        let s = s.to_text();
        if is_language(&s) { Ok(s) } else { Err(self.range_error(&format!("Invalid language tag: {s}"))) }
    }

    pub fn format_number(&mut self, n: f64, locale: &Value, options: &Value) -> Res {
        let language = self.language_of(locale)?;
        let mut read = |name: &str| -> Res {
            let key = self.heap.key(name);
            if options.is_nullish() { Ok(Value::Undefined) } else { self.get_v(options, key) }
        };
        let (style, currency) = (read("style")?, read("currency")?);
        let (low, high) = (read("minimumFractionDigits")?, read("maximumFractionDigits")?);
        let grouping = read("useGrouping")?;
        let (style, currency) = (self.display(&style), self.display(&currency));
        let (mut min, mut max) = match style.as_str() {
            "currency" if matches!(currency.as_str(), "HUF" | "JPY" | "KRW") => (0, 0),
            "currency" => (2, 2),
            "percent" => (0, 0),
            _ => (0, 3),
        };
        if let Value::Num(n) = low {
            min = n.clamp(0.0, 20.0) as usize;
            max = max.max(min);
        }
        if let Value::Num(n) = high {
            max = n.clamp(0.0, 20.0) as usize;
            min = min.min(max);
        }
        let grouped = !matches!(grouping, Value::Bool(false));
        let v = if style == "percent" { n * 100.0 } else { n };
        let text = group_digits(v, min, max, &language, grouped);
        let sign = match currency.as_str() {
            "EUR" => "€",
            "USD" => "$",
            "GBP" => "£",
            "HUF" => "Ft",
            "JPY" => "¥",
            c => c,
        };
        let english = language.starts_with("en");
        Ok(self.text(match style.as_str() {
            "percent" if english => format!("{text}%"),
            "percent" => format!("{text}%"),
            "currency" if english => match text.strip_prefix('-') {
                Some(t) => format!("-{sign}{t}"),
                None => format!("{sign}{text}"),
            },
            "currency" => format!("{text}\u{A0}{sign}"),
            _ => text,
        }))
    }
}

// ---- Global functions ----

fn parse_int(vm: &mut Vm, c: Call) -> Res {
    let (s, radix) = (vm.arg(c, 0), vm.arg(c, 1));
    if let (Value::Num(n), true) = (&s, radix.is_undefined())
        && n.abs() < 1e15
        && n.fract() == 0.0
    {
        return Ok(Value::Num(*n + 0.0));
    }
    let s = vm.to_str(&s)?;
    let mut radix = vm.to_int32(&radix)?;
    let text = trim(&s, true, false).to_text();
    let (negative, mut text) = match text.strip_prefix('-') {
        Some(t) => (true, t),
        None => (false, text.strip_prefix('+').unwrap_or(&text)),
    };
    if radix == 0 || radix == 16 {
        if let Some(t) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
            (text, radix) = (t, 16);
        } else if radix == 0 {
            radix = 10;
        }
    }
    if !(2..=36).contains(&radix) {
        return Ok(Value::Num(f64::NAN));
    }
    let end = text.find(|c: char| !c.is_digit(radix as u32)).unwrap_or(text.len());
    if end == 0 {
        return Ok(Value::Num(f64::NAN));
    }
    let digits = &text[..end];
    let n =
        if radix == 10 { digits.parse().unwrap_or(f64::NAN) } else { crate::lexer::parse_radix(digits, radix as u32) };
    Ok(Value::Num(if negative { -n } else { n }))
}

fn parse_float(vm: &mut Vm, c: Call) -> Res {
    let s = vm.arg(c, 0);
    if let Value::Num(n) = s {
        // The text of -0 has no sign.
        return Ok(Value::Num(if n == 0.0 { 0.0 } else { n }));
    }
    let s = vm.to_str(&s)?;
    let text = trim(&s, true, false).to_text();
    let b = text.as_bytes();
    let mut i = usize::from(matches!(b.first(), Some(b'+' | b'-')));
    if text[i..].starts_with("Infinity") {
        return Ok(Value::Num(if b[0] == b'-' { f64::NEG_INFINITY } else { f64::INFINITY }));
    }
    let digits = |mut i: usize| {
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        i
    };
    i = digits(i);
    if b.get(i) == Some(&b'.') {
        i = digits(i + 1);
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        let sign = usize::from(matches!(b.get(i + 1), Some(b'+' | b'-')));
        let end = digits(i + 1 + sign);
        if end > i + 1 + sign {
            i = end;
        }
    }
    Ok(Value::Num(text[..i].parse().unwrap_or(f64::NAN)))
}

fn uri_error(vm: &mut Vm) -> Value {
    vm.error(Proto::UriError, "URI malformed")
}

fn encode(vm: &mut Vm, c: Call, keep: &str) -> Res {
    let s = vm.arg(c, 0);
    let s = vm.to_str(&s)?;
    let mut out = String::with_capacity(s.len());
    for r in char::decode_utf16(s.units()) {
        let Ok(ch) = r else { return Err(uri_error(vm)) };
        if ch.is_ascii_alphanumeric() || keep.contains(ch) {
            out.push(ch);
        } else {
            ch.encode_utf8(&mut [0; 4]).bytes().for_each(|b| out += &format!("%{b:02X}"));
        }
    }
    Ok(vm.text(out))
}

fn decode(vm: &mut Vm, c: Call, keep: &str) -> Res {
    let s = vm.arg(c, 0);
    let s = vm.to_str(&s)?;
    let u = s.to_units();
    let mut out: Vec<u16> = Vec::with_capacity(u.len());
    let mut i = 0;
    let byte = |i: usize| -> Option<u8> {
        let hex = |i: usize| u.get(i).and_then(|c| char::from_u32(u32::from(*c))).and_then(|c| c.to_digit(16));
        (u.get(i) == Some(&37)).then(|| Some((hex(i + 1)? * 16 + hex(i + 2)?) as u8)).flatten()
    };
    while i < u.len() {
        if u[i] != 37 {
            out.push(u[i]);
            i += 1;
            continue;
        }
        let Some(first) = byte(i) else { return Err(uri_error(vm)) };
        let n = match first {
            0..=0x7F => 1,
            0xC2..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF4 => 4,
            _ => return Err(uri_error(vm)),
        };
        let bytes: Option<Vec<u8>> = (0..n).map(|x| byte(i + x * 3)).collect();
        let text = bytes.and_then(|b| String::from_utf8(b).ok());
        let Some(text) = text else { return Err(uri_error(vm)) };
        if keep.contains(&text) {
            out.extend(&u[i..i + 3]);
        } else {
            out.extend(text.encode_utf16());
        }
        i += n * 3;
    }
    Ok(Value::Str(Str::from_units(&out)))
}

fn escape(vm: &mut Vm, c: Call) -> Res {
    let s = vm.arg(c, 0);
    let s = vm.to_str(&s)?;
    let mut out = String::new();
    for u in s.units() {
        match u8::try_from(u) {
            Ok(b) if b.is_ascii_alphanumeric() || b"@*_+-./".contains(&b) => out.push(b as char),
            Ok(b) => out += &format!("%{b:02X}"),
            Err(_) => out += &format!("%u{u:04X}"),
        }
    }
    Ok(vm.text(out))
}

fn unescape(vm: &mut Vm, c: Call) -> Res {
    let s = vm.arg(c, 0);
    let u = vm.to_str(&s)?.to_units();
    let hex = |a: usize, n: usize| -> Option<u16> {
        let t = String::from_utf16(u.get(a..a + n)?).ok()?;
        t.bytes().all(|b| b.is_ascii_hexdigit()).then(|| u16::from_str_radix(&t, 16).ok()).flatten()
    };
    let mut out = Vec::new();
    let mut i = 0;
    while i < u.len() {
        let (v, n) = match (u[i], u.get(i + 1)) {
            (37, Some(117)) => (hex(i + 2, 4), 6),
            (37, _) => (hex(i + 1, 2), 3),
            _ => (None, 1),
        };
        out.push(v.unwrap_or(u[i]));
        i += if v.is_some() { n } else { 1 };
    }
    Ok(Value::Str(Str::from_units(&out)))
}

/// Always outside of functions: code cannot see the variables around it.
fn eval(vm: &mut Vm, c: Call) -> Res {
    let v = vm.code_text(vm.arg(c, 0));
    let Value::Str(s) = &v else { return Ok(v) };
    let source = crate::code::Source::new("eval", &s.to_source());
    vm.indirect_eval(&source)
}

// ---- BigInt ----

fn bigint(vm: &mut Vm, c: Call) -> Res {
    if c.new_target.is_some() {
        return Err(vm.type_error("BigInt is not a constructor"));
    }
    let v = vm.arg(c, 0);
    let v = vm.to_primitive(&v, "number")?;
    if let Value::Num(n) = v {
        return match BigInt::from_f64(n) {
            Some(b) => Ok(Value::BigInt(Rc::new(b))),
            None => {
                let n = number_to_string(n);
                Err(vm.range_error(&format!(
                    "The number {n} cannot be converted to a BigInt because it is not an integer"
                )))
            }
        };
    }
    vm.to_bigint(&v).map(Value::BigInt)
}

fn this_bigint(vm: &mut Vm, c: Call) -> Res<Rc<BigInt>> {
    match vm.this(c) {
        Value::BigInt(b) => return Ok(b),
        Value::Obj(o) => {
            if let Kind::Primitive(Value::BigInt(b)) = vm.heap.kind(o) {
                return Ok(b.clone());
            }
        }
        _ => {}
    }
    Err(vm.wrong_this("Method of BigInt"))
}

fn bigint_to_text(vm: &mut Vm, c: Call) -> Res {
    let b = this_bigint(vm, c)?;
    let r = radix(vm, c)?;
    Ok(vm.text(b.to_string_radix(r)))
}

fn wrap(vm: &mut Vm, c: Call, signed: bool) -> Res {
    let (bits, b) = (vm.arg(c, 0), vm.arg(c, 1));
    let bits = super::buffer::index(vm, &bits)?;
    let b = vm.to_bigint(&b)?;
    Ok(Value::BigInt(Rc::new(b.wrap(bits, signed))))
}

// ---- Math ----

fn math(vm: &mut Vm) {
    use std::f64::consts;
    let m = vm.plain_object();
    vm.tag(m, "Math");
    for (name, v) in [
        ("E", consts::E),
        ("LN10", consts::LN_10),
        ("LN2", consts::LN_2),
        ("LOG10E", consts::LOG10_E),
        ("LOG2E", consts::LOG2_E),
        ("PI", consts::PI),
        ("SQRT1_2", consts::FRAC_1_SQRT_2),
        ("SQRT2", consts::SQRT_2),
    ] {
        vm.constant(m, name, Value::Num(v));
    }
    macro_rules! simple {
        ($($name:literal $f:expr),+ $(,)?) => {
            $(let f = vm.method(m, $name, 1, |vm, c| {
                let v = vm.arg(c, 0);
                let n = if let Value::Num(n) = v { n } else { vm.to_number(&v)? };
                let f: fn(f64) -> f64 = $f;
                Ok(Value::Num(f(n)))
            });
            vm.known.insert(f, Known::Of($f));)+
        };
    }
    simple! {
        "f16round" crate::typed::round_to_half, "abs" f64::abs, "acos" f64::acos, "acosh" f64::acosh, "asin" f64::asin, "asinh" f64::asinh,
        "atan" f64::atan, "atanh" f64::atanh, "cbrt" f64::cbrt, "ceil" f64::ceil, "cos" f64::cos,
        "cosh" f64::cosh, "exp" f64::exp, "expm1" f64::exp_m1, "floor" f64::floor,
        "fround" |n| f64::from(n as f32), "log" f64::ln, "log10" f64::log10, "log1p" f64::ln_1p,
        "log2" f64::log2, "sin" f64::sin, "sinh" f64::sinh, "sqrt" f64::sqrt, "tan" f64::tan,
        "tanh" f64::tanh, "trunc" f64::trunc,
        "sign" |n| if n == 0.0 || n.is_nan() { n } else { n.signum() },
        "clz32" |n| f64::from((to_int32(n) as u32).leading_zeros()),
        // Halves go up, also below zero, and tiny numbers do not.
        "round" |n| if n.fract() == 0.0 || !n.is_finite() { n } else { let f = n.floor(); if n - f >= 0.5 { if f == -1.0 { -0.0 } else { f + 1.0 } } else if f == 0.0 { 0.0 } else { f } },
    }
    vm.methods(
        m,
        &[
            ("atan2", 2, |vm, c| {
                let (a, b) = (vm.arg(c, 0), vm.arg(c, 1));
                Ok(Value::Num(vm.to_number(&a)?.atan2(vm.to_number(&b)?)))
            }),
            ("pow", 2, |vm, c| {
                let (a, b) = (vm.arg(c, 0), vm.arg(c, 1));
                let (a, b) = (vm.to_number(&a)?, vm.to_number(&b)?);
                Ok(Value::Num(crate::vm::number_math(crate::code::Op::Exp, a, b)))
            }),
            ("imul", 2, |vm, c| {
                let (a, b) = (vm.arg(c, 0), vm.arg(c, 1));
                Ok(Value::Num(f64::from(vm.to_int32(&a)?.wrapping_mul(vm.to_int32(&b)?))))
            }),
            ("max", 2, |vm, c| extreme(vm, c, f64::NEG_INFINITY, |a, b| a > b || a == b && b.is_sign_negative())),
            ("min", 2, |vm, c| extreme(vm, c, f64::INFINITY, |a, b| a < b || a == b && a.is_sign_negative())),
            ("sumPrecise", 1, sum_precise),
            ("hypot", 2, |vm, c| {
                let mut sum = 0.0;
                let mut infinite = false;
                for v in vm.args(c).to_vec() {
                    let n = vm.to_number(&v)?;
                    infinite |= n.is_infinite();
                    sum = f64::hypot(sum, n);
                }
                Ok(Value::Num(if infinite { f64::INFINITY } else { sum }))
            }),
            ("random", 0, |vm, _| {
                // xorshift64*: fast, and good enough for what it may be used.
                vm.random ^= vm.random >> 12;
                vm.random ^= vm.random << 25;
                vm.random ^= vm.random >> 27;
                let r = vm.random.wrapping_mul(0x2545_F491_4F6C_DD1D);
                Ok(Value::Num((r >> 11) as f64 / (1u64 << 53) as f64))
            }),
        ],
    );
    for (name, what) in [
        ("floor", Known::Floor),
        ("ceil", Known::Ceil),
        ("trunc", Known::Trunc),
        ("round", Known::Round),
        ("abs", Known::Abs),
        ("sqrt", Known::Sqrt),
        ("min", Known::Min),
        ("max", Known::Max),
        ("imul", Known::Imul),
    ] {
        vm.knows(m, name, what);
    }
    vm.set_global_value("Math", Value::Obj(m));
}

fn extreme(vm: &mut Vm, c: Call, start: f64, better: fn(f64, f64) -> bool) -> Res {
    let mut best = start;
    for i in 0..c.argc {
        let v = vm.arg(c, i);
        let n = if let Value::Num(n) = v { n } else { vm.to_number(&v)? };
        if n.is_nan() || better(n, best) && !best.is_nan() {
            best = n;
        }
    }
    Ok(Value::Num(best))
}

/// Every sum of numbers, without any rounding: whole multiples of 2^-1074.
struct ExactSum {
    /// 32 bits each, with room for carries.
    parts: [i64; 70],
    pending: u32,
}

impl ExactSum {
    fn add(&mut self, n: f64) {
        let bits = n.to_bits();
        let e = (bits >> 52 & 0x7FF) as usize;
        let m = bits & ((1 << 52) - 1) | if e > 0 { 1 << 52 } else { 0 };
        let shift = e.max(1) - 1;
        let wide = u128::from(m) << (shift % 32);
        for i in 0..3 {
            let part = (wide >> (32 * i) & 0xFFFF_FFFF) as i64;
            self.parts[shift / 32 + i] += if n < 0.0 { -part } else { part };
        }
        self.pending += 1;
        if self.pending > 1 << 30 {
            self.carry();
        }
    }

    fn carry(&mut self) {
        let mut c = 0;
        for p in &mut self.parts[..69] {
            let v = *p + c;
            *p = v & 0xFFFF_FFFF;
            c = v >> 32;
        }
        self.parts[69] += c;
        self.pending = 0;
    }

    fn finish(mut self) -> f64 {
        self.carry();
        let negative = self.parts[69] < 0;
        if negative {
            self.parts.iter_mut().for_each(|p| *p = -*p);
            self.carry();
        }
        let Some(top) = self.parts.iter().rposition(|p| *p != 0) else { return 0.0 };
        let bit = |i: usize| self.parts[i / 32] >> (i % 32) & 1 == 1;
        let high = top * 32 + 63 - self.parts[top].leading_zeros() as usize;
        // The 53 highest bits, and whether the rest rounds them up.
        let low = high.saturating_sub(52);
        let mut m = (low..=high).rev().fold(0u64, |m, i| m << 1 | u64::from(bit(i)));
        if low > 0 && bit(low - 1) && (m & 1 == 1 || (0..low - 1).any(bit)) {
            m += 1;
        }
        let n = m as f64 * 2f64.powi(low as i32 / 2 - 537) * 2f64.powi(low as i32 - low as i32 / 2 - 537);
        if negative { -n } else { n }
    }
}

fn sum_precise(vm: &mut Vm, c: Call) -> Res {
    let items = vm.arg(c, 0);
    if items.is_nullish() {
        return Err(vm.type_error("Math.sumPrecise needs something to loop over"));
    }
    let mut sum = ExactSum { parts: [0; 70], pending: 0 };
    let (mut odd, mut only_minus_zero) = (0.0, true);
    vm.iterate(&items, |vm, v| {
        let Value::Num(n) = v else { return Err(vm.type_error("Math.sumPrecise only adds numbers")) };
        if n.is_finite() {
            sum.add(n);
        } else {
            odd += n;
        }
        only_minus_zero &= n == 0.0 && n.is_sign_negative();
        Ok(true)
    })?;
    Ok(Value::Num(if only_minus_zero {
        -0.0
    } else if odd != 0.0 {
        odd
    } else {
        sum.finish()
    }))
}

/// Whether this is the name of a language, such as `hu` or `en-GB`.
fn is_language(tag: &str) -> bool {
    let letters = |s: &str| s.bytes().all(|b| b.is_ascii_alphabetic());
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    let mut parts = tag.split('-').peekable();
    let first = parts.next().unwrap_or_default();
    if !letters(first)
        || !matches!(first.len(), 2 | 3 | 5..=8)
        || !tag.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return false;
    }
    parts.next_if(|p| p.len() == 4 && letters(p));
    parts.next_if(|p| p.len() == 2 && letters(p) || p.len() == 3 && digits(p));
    while parts.next_if(|p| (5..=8).contains(&p.len()) || p.len() == 4 && digits(&p[..1])).is_some() {}
    // Extensions: a single character, and at least one thing about it.
    while let Some(p) = parts.next() {
        let least = if p.eq_ignore_ascii_case("x") { 1 } else { 2 };
        let is_value = |p: &&str| (least..=8).contains(&p.len());
        if p.len() != 1 || parts.next_if(is_value).is_none() {
            return false;
        }
        while parts.next_if(is_value).is_some() {}
    }
    true
}

#[cfg(test)]
mod tests {
    use super::ExactSum;

    #[test]
    fn exact_sums() {
        let sum = |all: &[f64]| {
            let mut s = ExactSum { parts: [0; 70], pending: 0 };
            all.iter().for_each(|n| s.add(*n));
            s.finish()
        };
        assert_eq!(sum(&[1e308, 1e308, 0.1, 0.1, 1e30, 0.1, -1e30, -1e308, -1e308]), 0.300_000_000_000_000_04);
        assert_eq!(sum(&[f64::MAX, f64::MAX]), f64::INFINITY);
        assert_eq!(sum(&[5e-324, 5e-324]), 1e-323);
        assert_eq!(sum(&[-1.5, 0.25]), -1.25);
        assert_eq!(sum(&[9007199254740992.0, 1.0, 5e-324]), 9007199254740994.0);
        assert_eq!(sum(&[1.0, -1.0]), 0.0);
    }
}
