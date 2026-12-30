use crate::convert::trim;
use crate::object::*;
use crate::realm::{Proto, k};
use crate::value::{Key, MAX_STRING, Obj, Str, Value};
use crate::vm::{Call, Vm};
use unicode_normalization::UnicodeNormalization;

pub fn install(vm: &mut Vm) {
    let p = vm.proto(Proto::String);
    *vm.heap.kind_mut(p) = Kind::Primitive(Value::str(""));
    let c = vm.constructor("String", 1, construct, Proto::String);
    vm.methods(c, &[("fromCharCode", 1, from_char_code), ("fromCodePoint", 1, from_code_point), ("raw", 1, raw)]);
    vm.methods(
        p,
        &[
            ("at", 1, at),
            ("charAt", 1, char_at),
            ("charCodeAt", 1, char_code_at),
            ("codePointAt", 1, code_point_at),
            ("concat", 1, concat),
            ("endsWith", 1, ends_with),
            ("includes", 1, includes),
            ("indexOf", 1, index_of),
            ("isWellFormed", 0, is_well_formed),
            ("lastIndexOf", 1, last_index_of),
            ("localeCompare", 1, locale_compare),
            ("match", 1, |vm, c| by_symbol(vm, c, k::MATCH, "")),
            ("matchAll", 1, |vm, c| by_symbol(vm, c, k::MATCH_ALL, "g")),
            ("normalize", 0, normalize),
            ("padEnd", 1, |vm, c| pad(vm, c, false)),
            ("padStart", 1, |vm, c| pad(vm, c, true)),
            ("repeat", 1, repeat),
            ("replace", 2, |vm, c| replace(vm, c, false)),
            ("replaceAll", 2, |vm, c| replace(vm, c, true)),
            ("search", 1, |vm, c| by_symbol(vm, c, k::SEARCH, "")),
            ("slice", 2, slice),
            ("split", 2, split),
            ("startsWith", 1, starts_with),
            ("substr", 2, substr),
            ("substring", 2, substring),
            ("toLocaleLowerCase", 0, |vm, c| in_language(vm, c, to_lower)),
            ("toLocaleUpperCase", 0, |vm, c| in_language(vm, c, to_upper)),
            ("toLowerCase", 0, to_lower),
            ("toString", 0, value_of),
            ("toUpperCase", 0, to_upper),
            ("toWellFormed", 0, to_well_formed),
            ("trim", 0, |vm, c| Ok(Value::Str(trim(&this_text(vm, c)?, true, true)))),
            ("valueOf", 0, value_of),
        ],
    );
    macro_rules! html {
        ($($name:literal $tag:literal $attribute:literal),+ $(,)?) => {
            $(vm.method(p, $name, u32::from(!$attribute.is_empty()), |vm, c| html(vm, c, $tag, $attribute));)+
        };
    }
    html! {
        "anchor" "a" "name", "big" "big" "", "blink" "blink" "", "bold" "b" "", "fixed" "tt" "",
        "fontcolor" "font" "color", "fontsize" "font" "size", "italics" "i" "", "link" "a" "href",
        "small" "small" "", "strike" "strike" "", "sub" "sub" "", "sup" "sup" "",
    }
    vm.knows(p, "charCodeAt", crate::jit::Known::CharCode);
    let f = vm.method(p, "trimStart", 0, |vm, c| Ok(Value::Str(trim(&this_text(vm, c)?, true, false))));
    let key = vm.heap.key("trimLeft");
    vm.define_hidden(p, key, Value::Obj(f));
    let f = vm.method(p, "trimEnd", 0, |vm, c| Ok(Value::Str(trim(&this_text(vm, c)?, false, true))));
    let key = vm.heap.key("trimRight");
    vm.define_hidden(p, key, Value::Obj(f));
    vm.method_at(p, k::ITERATOR, "[Symbol.iterator]", 0, |vm, c| {
        let s = this_text(vm, c)?;
        let o = vm.to_object(&Value::Str(s))?;
        Ok(vm.new_iterator(o, IterKind::String))
    });
}

fn construct(vm: &mut Vm, c: Call) -> Res {
    let v = vm.arg(c, 0);
    let s = match &v {
        _ if c.argc == 0 => Str::default(),
        Value::Sym(_) if c.new_target.is_none() => Str::new(&vm.display(&v)),
        v => vm.to_str(v)?,
    };
    if c.new_target.is_none() {
        return Ok(Value::Str(s));
    }
    vm.new_for(c, Proto::String, Kind::Primitive(Value::Str(s))).map(Value::Obj)
}

fn from_char_code(vm: &mut Vm, c: Call) -> Res {
    let args = vm.args(c).to_vec();
    let units: Vec<u16> =
        args.iter().map(|v| vm.to_number(v).map(|n| crate::convert::to_int32(n) as u16)).collect::<Res<_>>()?;
    Ok(Value::Str(Str::from_units(&units)))
}

fn from_code_point(vm: &mut Vm, c: Call) -> Res {
    let mut out = Vec::new();
    for v in vm.args(c).to_vec() {
        let n = vm.to_number(&v)?;
        if !(0.0..=1114111.0).contains(&n) || n.fract() != 0.0 {
            return Err(vm.range_error("Invalid code point"));
        }
        match char::from_u32(n as u32) {
            Some(ch) => out.extend_from_slice(ch.encode_utf16(&mut [0; 2])),
            None => out.push(n as u16),
        }
    }
    Ok(Value::Str(Str::from_units(&out)))
}

fn raw(vm: &mut Vm, c: Call) -> Res {
    let strings = vm.arg(c, 0);
    let parts = vm.get_v(&strings, k::RAW)?;
    let parts = vm.list(&parts)?;
    let mut out = Str::default();
    for (i, p) in parts.iter().enumerate() {
        let s = vm.to_str(p)?;
        out = vm.concat(&out, &s)?;
        if i + 1 < parts.len() && i + 1 < c.argc {
            let v = vm.arg(c, i + 1);
            let s = vm.to_str(&v)?;
            out = vm.concat(&out, &s)?;
        }
    }
    Ok(Value::Str(out))
}

pub fn this_text(vm: &mut Vm, c: Call) -> Res<Str> {
    match vm.this(c) {
        Value::Str(s) => Ok(s),
        v if v.is_nullish() => Err(vm.type_error("String.prototype method called on null or undefined")),
        v => vm.to_str(&v),
    }
}

fn value_of(vm: &mut Vm, c: Call) -> Res {
    match vm.this(c) {
        v @ Value::Str(_) => return Ok(v),
        Value::Obj(o) => {
            if let Kind::Primitive(v @ Value::Str(_)) = vm.heap.kind(o) {
                return Ok(v.clone());
            }
        }
        _ => {}
    }
    Err(vm.wrong_this("String.prototype.valueOf"))
}

fn position(vm: &mut Vm, c: Call) -> Res<(Str, f64)> {
    let s = this_text(vm, c)?;
    let i = vm.arg(c, 0);
    Ok((s, vm.to_integer(&i)?))
}

fn inside(s: &Str, i: f64) -> Option<usize> {
    (i >= 0.0 && i < s.len() as f64).then_some(i as usize)
}

fn at(vm: &mut Vm, c: Call) -> Res {
    let (s, i) = position(vm, c)?;
    let i = if i < 0.0 { s.len() as f64 + i } else { i };
    Ok(inside(&s, i).map_or(Value::Undefined, |i| Value::Str(s.slice(i, i + 1))))
}
fn char_at(vm: &mut Vm, c: Call) -> Res {
    let (s, i) = position(vm, c)?;
    Ok(Value::Str(inside(&s, i).map_or_else(Str::default, |i| s.slice(i, i + 1))))
}
fn char_code_at(vm: &mut Vm, c: Call) -> Res {
    let (s, i) = position(vm, c)?;
    Ok(Value::Num(inside(&s, i).map_or(f64::NAN, |i| f64::from(s.unit(i)))))
}
fn code_point_at(vm: &mut Vm, c: Call) -> Res {
    let (s, i) = position(vm, c)?;
    Ok(inside(&s, i).map_or(Value::Undefined, |i| Value::Num(f64::from(s.code_point(i).0))))
}

fn concat(vm: &mut Vm, c: Call) -> Res {
    let mut out = this_text(vm, c)?;
    for v in vm.args(c).to_vec() {
        let s = vm.to_str(&v)?;
        out = vm.concat(&out, &s)?;
    }
    Ok(Value::Str(out))
}

/// `this`, the text to look for, and the second argument.
fn search(vm: &mut Vm, c: Call, no_regexp: bool) -> Res<(Str, Str, Value)> {
    let s = this_text(vm, c)?;
    let what = vm.arg(c, 0);
    if no_regexp && super::regexp::is_regexp(vm, &what)? {
        return Err(vm.type_error("First argument must not be a regular expression"));
    }
    Ok((s, vm.to_str(&what)?, vm.arg(c, 1)))
}

fn index_of(vm: &mut Vm, c: Call) -> Res {
    let (s, what, from) = search(vm, c, false)?;
    let from = vm.to_integer(&from)?.clamp(0.0, s.len() as f64) as usize;
    Ok(s.find(&what, from).map_or(Value::Num(-1.0), Value::from))
}

fn last_index_of(vm: &mut Vm, c: Call) -> Res {
    let (s, what, from) = search(vm, c, false)?;
    let n = vm.to_number(&from)?;
    let from = if n.is_nan() { s.len() } else { n.clamp(0.0, s.len() as f64) as usize };
    Ok(s.rfind(&what, from).map_or(Value::Num(-1.0), Value::from))
}

fn includes(vm: &mut Vm, c: Call) -> Res {
    let (s, what, from) = search(vm, c, true)?;
    let from = vm.to_integer(&from)?.clamp(0.0, s.len() as f64) as usize;
    Ok(Value::Bool(s.find(&what, from).is_some()))
}

fn starts_with(vm: &mut Vm, c: Call) -> Res {
    let (s, what, from) = search(vm, c, true)?;
    let from = vm.to_integer(&from)?.clamp(0.0, s.len() as f64) as usize;
    Ok(Value::Bool(from + what.len() <= s.len() && s.slice(from, from + what.len()) == what))
}

fn ends_with(vm: &mut Vm, c: Call) -> Res {
    let (s, what, end) = search(vm, c, true)?;
    let end = if end.is_undefined() { s.len() } else { vm.to_integer(&end)?.clamp(0.0, s.len() as f64) as usize };
    Ok(Value::Bool(end >= what.len() && s.slice(end - what.len(), end) == what))
}

/// Order of words in a dictionary: accents and case matter least.
fn collation_key(s: &Str) -> (String, String, String) {
    let text = s.to_text();
    let base: String = text.nfd().filter(|c| !matches!(*c as u32, 0x300..=0x36F)).collect();
    (
        base.to_lowercase(),
        text.to_lowercase().nfc().collect(),
        text.chars().map(|c| if c.is_uppercase() { '1' } else { '0' }).collect(),
    )
}

pub fn compare_locale(a: &Str, b: &Str) -> std::cmp::Ordering {
    collation_key(a).cmp(&collation_key(b))
}

fn locale_compare(vm: &mut Vm, c: Call) -> Res {
    let locale = vm.arg(c, 1);
    vm.language_of(&locale)?;
    let (mut a, mut b, _) = search(vm, c, false)?;
    // The same letter may be written in several ways.
    for s in [&mut a, &mut b] {
        if !matches!(s.flat(), crate::value::Flat::Latin(_)) {
            *s = Str::new(&s.to_text().nfc().collect::<String>());
        }
    }
    Ok(Value::Num(f64::from(compare_locale(&a, &b) as i8)))
}

/// `"text".link("address")`, as very old pages do.
fn html(vm: &mut Vm, c: Call, tag: &str, attribute: &str) -> Res {
    let s = this_text(vm, c)?;
    let mut start = Str::new(&format!("<{tag}"));
    if !attribute.is_empty() {
        let v = vm.arg(c, 0);
        let v = vm.to_str(&v)?;
        let quote: Vec<u16> = "&quot;".encode_utf16().collect();
        let v: Vec<u16> = v.units().flat_map(|u| if u == 34 { quote.clone() } else { vec![u] }).collect();
        start =
            start.concat(&Str::new(&format!(" {attribute}=\""))).concat(&Str::from_units(&v)).concat(&Str::new("\""));
    }
    let start = start.concat(&Str::new(">"));
    let out = vm.concat(&start, &s)?;
    vm.concat(&out, &Str::new(&format!("</{tag}>"))).map(Value::Str)
}

fn normalize(vm: &mut Vm, c: Call) -> Res {
    let (s, form) = (this_text(vm, c)?, vm.arg(c, 0));
    let form = if form.is_undefined() { "NFC".into() } else { vm.to_str(&form)?.to_text() };
    let text = s.to_text();
    let out: String = match form.as_str() {
        "NFC" => text.nfc().collect(),
        "NFD" => text.nfd().collect(),
        "NFKC" => text.nfkc().collect(),
        "NFKD" => text.nfkd().collect(),
        _ => return Err(vm.range_error("The normalization form should be one of NFC, NFD, NFKC, NFKD.")),
    };
    Ok(vm.text(out))
}

fn pad(vm: &mut Vm, c: Call, start: bool) -> Res {
    let s = this_text(vm, c)?;
    let (n, fill) = (vm.arg(c, 0), vm.arg(c, 1));
    let n = vm.to_length(&n)?;
    let fill = if fill.is_undefined() { Str::new(" ") } else { vm.to_str(&fill)? };
    if n <= s.len() || fill.is_empty() {
        return Ok(Value::Str(s));
    }
    if n > MAX_STRING {
        return Err(vm.range_error("Invalid string length"));
    }
    let extra: Vec<u16> = fill.to_units().into_iter().cycle().take(n - s.len()).collect();
    let extra = Str::from_units(&extra);
    Ok(Value::Str(if start { extra.concat(&s) } else { s.concat(&extra) }))
}

fn repeat(vm: &mut Vm, c: Call) -> Res {
    let (s, n) = position(vm, c)?;
    if n < 0.0 || n.is_infinite() {
        return Err(vm.range_error("Invalid count value"));
    }
    if s.is_empty() || n == 0.0 {
        return Ok(Value::str(""));
    }
    if n * s.len() as f64 > MAX_STRING as f64 {
        return Err(vm.range_error("Invalid string length"));
    }
    vm.heap.debt += n as usize * s.len();
    Ok(Value::Str(match s.flat() {
        crate::value::Flat::Latin(b) => Str::latin(b.repeat(n as usize)),
        crate::value::Flat::Wide(b) => Str::from_units(&b.repeat(n as usize)),
    }))
}

fn slice(vm: &mut Vm, c: Call) -> Res {
    let s = this_text(vm, c)?;
    let (a, b) = (vm.arg(c, 0), vm.arg(c, 1));
    let a = vm.to_position(&a, s.len(), 0)?;
    let b = vm.to_position(&b, s.len(), s.len())?;
    Ok(Value::Str(s.slice(a, b)))
}

fn substring(vm: &mut Vm, c: Call) -> Res {
    let s = this_text(vm, c)?;
    let n = s.len() as f64;
    let (a, b) = (vm.arg(c, 0), vm.arg(c, 1));
    let a = vm.to_integer(&a)?.clamp(0.0, n) as usize;
    let b = if b.is_undefined() { s.len() } else { vm.to_integer(&b)?.clamp(0.0, n) as usize };
    Ok(Value::Str(s.slice(a.min(b), a.max(b))))
}

fn substr(vm: &mut Vm, c: Call) -> Res {
    let s = this_text(vm, c)?;
    let (a, n) = (vm.arg(c, 0), vm.arg(c, 1));
    let a = vm.to_position(&a, s.len(), 0)?;
    let room = (s.len() - a) as f64;
    let n = if n.is_undefined() { room } else { vm.to_integer(&n)?.clamp(0.0, room) };
    Ok(Value::Str(s.slice(a, a + n as usize)))
}

fn change_case(s: &Str, upper: bool) -> Str {
    if let crate::value::Flat::Latin(b) = s.flat()
        && b.is_ascii()
    {
        return Str::latin(if upper { b.to_ascii_uppercase() } else { b.to_ascii_lowercase() });
    }
    let mut out = Vec::with_capacity(s.len());
    let text: String;
    // Rust knows the special rule for a final sigma, but not lone halves.
    if char::decode_utf16(s.units()).any(|r| r.is_err()) {
        for r in char::decode_utf16(s.units()) {
            match r {
                Ok(c) if upper => out.extend(c.to_uppercase().collect::<String>().encode_utf16()),
                Ok(c) => out.extend(c.to_lowercase().collect::<String>().encode_utf16()),
                Err(e) => out.push(e.unpaired_surrogate()),
            }
        }
    } else {
        text = if upper { s.to_text().to_uppercase() } else { s.to_text().to_lowercase() };
        out.extend(text.encode_utf16());
    }
    Str::from_units(&out)
}

fn to_lower(vm: &mut Vm, c: Call) -> Res {
    Ok(Value::Str(change_case(&this_text(vm, c)?, false)))
}
/// The letters are the same everywhere here, but the language has to be one.
fn in_language(vm: &mut Vm, c: Call, f: fn(&mut Vm, Call) -> Res) -> Res {
    let locale = vm.arg(c, 0);
    vm.language_of(&locale)?;
    f(vm, c)
}

fn to_upper(vm: &mut Vm, c: Call) -> Res {
    Ok(Value::Str(change_case(&this_text(vm, c)?, true)))
}

fn is_well_formed(vm: &mut Vm, c: Call) -> Res {
    let s = this_text(vm, c)?;
    Ok(Value::Bool(char::decode_utf16(s.units()).all(|r| r.is_ok())))
}
fn to_well_formed(vm: &mut Vm, c: Call) -> Res {
    let s = this_text(vm, c)?;
    Ok(vm.text(s.to_text()))
}

// ---- With regular expressions ----

/// Hands over to the method an object has for this; makes a regular
/// expression of anything else.
fn by_symbol(vm: &mut Vm, c: Call, name: Key, flags: &str) -> Res {
    let (this, what) = (vm.this(c), vm.arg(c, 0));
    if this.is_nullish() {
        return Err(vm.type_error("String.prototype method called on null or undefined"));
    }
    if name == k::MATCH_ALL && super::regexp::is_regexp(vm, &what)? {
        need_global(vm, &what, "matchAll")?;
    }
    if let Some(o) = vm.object_behind(&what) {
        let f = vm.get(o, name)?;
        if !f.is_nullish() {
            return vm.call(&f, what, &[this]);
        }
    }
    let s = vm.to_str(&this)?;
    let source = if what.is_undefined() { Str::default() } else { vm.to_str(&what)? };
    let r = Value::Obj(vm.new_regexp(&source, &Str::new(flags))?);
    vm.call_method(&r, name, &[Value::Str(s)])
}

fn need_global(vm: &mut Vm, r: &Value, name: &str) -> Res<()> {
    let flags = vm.get_v(r, k::FLAGS)?;
    if flags.is_nullish() {
        return Err(vm.type_error("flags of a regular expression are missing"));
    }
    if vm.to_str(&flags)?.to_text().contains('g') {
        return Ok(());
    }
    Err(vm.type_error(&format!("String.prototype.{name} called with a non-global RegExp argument")))
}

fn replace(vm: &mut Vm, c: Call, all: bool) -> Res {
    let (this, what, with) = (vm.this(c), vm.arg(c, 0), vm.arg(c, 1));
    if this.is_nullish() {
        return Err(vm.type_error("String.prototype.replace called on null or undefined"));
    }
    if let Some(o) = vm.object_behind(&what) {
        if all && super::regexp::is_regexp(vm, &what)? {
            need_global(vm, &what, "replaceAll")?;
        }
        let f = vm.get(o, k::REPLACE)?;
        if !f.is_nullish() {
            return vm.call(&f, what, &[this, with]);
        }
    }
    let (s, what) = (vm.to_str(&this)?, vm.to_str(&what)?);
    let is_function = vm.is_callable(&with);
    let template = if is_function { Str::default() } else { vm.to_str(&with)? };
    let mut out: Vec<u16> = Vec::new();
    let (mut from, mut last) = (0, 0);
    while let Some(i) = s.find(&what, from) {
        out.extend(s.slice(last, i).units());
        if is_function {
            let r =
                vm.call(&with, Value::Undefined, &[Value::Str(what.clone()), Value::from(i), Value::Str(s.clone())])?;
            out.extend(vm.to_str(&r)?.units());
        } else {
            expand(vm, &template, &s, (i, &what), &[], None, &mut out)?;
        }
        vm.fits(out.len())?;
        vm.breathe()?;
        last = i + what.len();
        from = last.max(i + 1);
        if !all || from > s.len() {
            break;
        }
    }
    out.extend(s.slice(last, s.len()).units());
    Ok(Value::Str(Str::from_units(&out)))
}

/// Fills in `$1`, `$&` and the like.
pub fn expand(
    vm: &mut Vm,
    template: &Str,
    s: &Str,
    (start, found): (usize, &Str),
    groups: &[Option<Str>],
    named: Option<Obj>,
    out: &mut Vec<u16>,
) -> Res<()> {
    let t = template.to_units();
    let end = (start + found.len()).min(s.len());
    let mut i = 0;
    while i < t.len() {
        if t[i] != 36 || i + 1 >= t.len() {
            out.push(t[i]);
            i += 1;
            continue;
        }
        let digit = |i: usize| t.get(i).filter(|u| (48..58).contains(*u)).map(|u| usize::from(u - 48));
        match t[i + 1] {
            36 => out.push(36),
            38 => out.extend(found.units()),
            96 => out.extend(s.slice(0, start).units()),
            39 => out.extend(s.slice(end, s.len()).units()),
            60 => {
                let close = t[i..].iter().position(|u| *u == 62);
                let (Some(close), Some(g)) = (close, named) else {
                    out.push(36);
                    i += 1;
                    continue;
                };
                let name = Value::Str(Str::from_units(&t[i + 2..i + close]));
                let key = vm.to_key(&name)?;
                let v = vm.get(g, key)?;
                if !v.is_undefined() {
                    out.extend(vm.to_str(&v)?.units());
                }
                i += close + 1;
                continue;
            }
            _ => {
                let one = digit(i + 1);
                let two = one.and_then(|a| digit(i + 2).map(|b| a * 10 + b));
                let (n, len) = match (one, two) {
                    (_, Some(n)) if (1..=groups.len()).contains(&n) => (n, 3),
                    (Some(n), _) if (1..=groups.len()).contains(&n) => (n, 2),
                    _ => {
                        out.push(36);
                        i += 1;
                        continue;
                    }
                };
                if let Some(g) = &groups[n - 1] {
                    out.extend(g.units());
                }
                i += len;
                continue;
            }
        }
        i += 2;
    }
    Ok(())
}

fn split(vm: &mut Vm, c: Call) -> Res {
    let (this, separator, limit) = (vm.this(c), vm.arg(c, 0), vm.arg(c, 1));
    if let Some(o) = vm.object_behind(&separator) {
        let f = vm.get(o, k::SPLIT)?;
        if !f.is_nullish() {
            return vm.call(&f, separator, &[this, limit]);
        }
    }
    let s = this_text(vm, c)?;
    let limit = if limit.is_undefined() { u32::MAX } else { vm.to_int32(&limit)? as u32 } as usize;
    if separator.is_undefined() {
        let items = if limit == 0 { Vec::new() } else { vec![Value::Str(s)] };
        return Ok(Value::Obj(vm.new_array(items)));
    }
    let separator = vm.to_str(&separator)?;
    let mut out = Vec::new();
    if separator.is_empty() {
        // Each character is a string of its own.
        vm.has_room(s.len().min(limit).saturating_mul(6))?;
        out.extend((0..s.len().min(limit)).map(|i| Value::Str(s.slice(i, i + 1))));
    } else {
        let mut last = 0;
        while let Some(i) = s.find(&separator, last) {
            if out.len() >= limit {
                break;
            }
            vm.heap.debt += 64;
            vm.breathe()?;
            out.push(Value::Str(s.slice(last, i)));
            last = i + separator.len();
        }
        if out.len() < limit {
            out.push(Value::Str(s.slice(last, s.len())));
        }
    }
    Ok(Value::Obj(vm.new_array(out)))
}
