//! From one type to another, by the rules of the language.

use crate::bigint::BigInt;
use crate::object::{Kind, Res};
use crate::realm::{Proto, k};
use crate::value::{AtomKind, Flat, Key, Obj, Str, Value};
use crate::vm::Vm;
use std::rc::Rc;

/// Digits and position of the decimal point of a finite, positive number:
/// `0.digits × 10^point`.
pub fn shortest(n: f64) -> (String, i32) {
    let s = format!("{n:e}");
    let (mantissa, exponent) = s.split_once('e').unwrap_or((&s, "0"));
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    (digits, exponent.parse::<i32>().unwrap_or(0) + 1)
}

pub fn number_to_string(n: f64) -> String {
    if n.is_nan() {
        return "NaN".into();
    }
    if n == 0.0 {
        return "0".into();
    }
    if n < 0.0 {
        return format!("-{}", number_to_string(-n));
    }
    if n.is_infinite() {
        return "Infinity".into();
    }
    if n < 1e15 && n.fract() == 0.0 {
        return (n as u64).to_string();
    }
    let (d, point) = shortest(n);
    let len = d.len() as i32;
    if !(-5..=21).contains(&point) {
        let e = point - 1;
        let sign = if e < 0 { '-' } else { '+' };
        let rest = if len > 1 { format!(".{}", &d[1..]) } else { String::new() };
        return format!("{}{rest}e{sign}{}", &d[..1], e.abs());
    }
    if point <= 0 {
        return format!("0.{}{d}", "0".repeat(-point as usize));
    }
    if point >= len {
        return format!("{d}{}", "0".repeat((point - len) as usize));
    }
    format!("{}.{}", &d[..point as usize], &d[point as usize..])
}

pub fn number_to_radix(n: f64, radix: u32) -> String {
    if radix == 10 || !n.is_finite() {
        return number_to_string(n);
    }
    let negative = n < 0.0;
    let mut whole = n.abs().trunc();
    let mut part = n.abs().fract();
    let r = f64::from(radix);
    let digit = |v: f64| char::from_digit(v as u32, radix).unwrap_or('0');
    let mut out: Vec<char> = Vec::new();
    while whole > 0.0 {
        out.push(digit(whole % r));
        whole = (whole / r).trunc();
    }
    if out.is_empty() {
        out.push('0');
    }
    if negative {
        out.push('-');
    }
    out.reverse();
    if part > 0.0 {
        out.push('.');
        // As many digits as are needed to tell the number from its neighbours.
        let mut delta = (0.5 * (n.abs().next_up() - n.abs())).max(f64::MIN_POSITIVE);
        loop {
            part *= r;
            delta *= r;
            let d = part.trunc();
            part -= d;
            out.push(digit(d));
            if part > 0.5 && part + delta > 1.0 {
                // Round up.
                loop {
                    match out.pop() {
                        None | Some('.') => break,
                        Some(c) => {
                            let v = c.to_digit(radix).unwrap_or(0) + 1;
                            if v < radix {
                                out.push(digit(f64::from(v)));
                                break;
                            }
                        }
                    }
                }
                break;
            }
            if part < delta {
                break;
            }
        }
    }
    out.into_iter().collect()
}

pub fn is_space(u: u16) -> bool {
    matches!(u, 9..=13 | 32 | 0xA0 | 0x1680 | 0x2000..=0x200A | 0x2028 | 0x2029 | 0x202F | 0x205F | 0x3000 | 0xFEFF)
}

pub fn trim(s: &Str, start: bool, end: bool) -> Str {
    let (mut a, mut b) = (0, s.len());
    while start && a < b && is_space(s.unit(a)) {
        a += 1;
    }
    while end && b > a && is_space(s.unit(b - 1)) {
        b -= 1;
    }
    s.slice(a, b)
}

pub fn string_to_number(s: &Str) -> f64 {
    let t = trim(s, true, true);
    let Flat::Latin(b) = t.flat() else { return f64::NAN };
    let Ok(text) = std::str::from_utf8(b) else { return f64::NAN };
    if text.is_empty() {
        return 0.0;
    }
    if let [b'0', x, rest @ ..] = b.as_slice()
        && let Some(radix) = match x.to_ascii_lowercase() {
            b'x' => Some(16),
            b'o' => Some(8),
            b'b' => Some(2),
            _ => None,
        }
    {
        let valid = !rest.is_empty() && rest.iter().all(|c| (*c as char).is_digit(radix));
        return if valid { crate::lexer::parse_radix(&text[2..], radix) } else { f64::NAN };
    }
    match text {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    // Rust also reads "inf" and "nan".
    if b.iter().all(|c| matches!(c, b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-')) {
        text.parse().unwrap_or(f64::NAN)
    } else {
        f64::NAN
    }
}

#[inline]
pub fn to_int32(n: f64) -> i32 {
    let i = n as i64;
    if i as f64 == n && i != i64::MAX { i as i32 } else { wrap(n) }
}

#[cold]
fn wrap(n: f64) -> i32 {
    if !n.is_finite() {
        return 0;
    }
    let m = n.trunc().rem_euclid(4294967296.0);
    m as u32 as i32
}

/// Whole number, with `NaN` as 0.
pub fn to_integer(n: f64) -> f64 {
    if n.is_nan() { 0.0 } else { n.trunc() + 0.0 }
}

/// Writes a whole number from the right.
pub fn whole_digits(n: i64, out: &mut [u8; 20]) -> &[u8] {
    let (mut at, mut rest) = (out.len(), n.unsigned_abs());
    loop {
        at -= 1;
        out[at] = b'0' + (rest % 10) as u8;
        rest /= 10;
        if rest == 0 {
            break;
        }
    }
    if n < 0 {
        at -= 1;
        out[at] = b'-';
    }
    &out[at..]
}

impl Vm {
    pub fn to_primitive(&mut self, v: &Value, hint: &str) -> Res {
        let Value::Obj(o) = v else { return Ok(v.clone()) };
        self.scoped(std::slice::from_ref(v), |vm| {
            let method = vm.get(*o, k::TO_PRIMITIVE)?;
            if !method.is_nullish() {
                let r = vm.call(&method, v.clone(), &[Value::str(hint)])?;
                return if let Value::Obj(_) = r { Err(vm.type_error("object cannot be converted")) } else { Ok(r) };
            }
            let order = if hint == "string" { [k::TO_STRING, k::VALUE_OF] } else { [k::VALUE_OF, k::TO_STRING] };
            for name in order {
                let f = vm.get(*o, name)?;
                if vm.is_callable(&f) {
                    let r = vm.call(&f, v.clone(), &[])?;
                    if !matches!(r, Value::Obj(_)) {
                        return Ok(r);
                    }
                }
            }
            Err(vm.type_error("Cannot convert object to primitive value"))
        })
    }

    pub fn to_number(&mut self, v: &Value) -> Res<f64> {
        Ok(match v {
            Value::Num(n) => *n,
            Value::Undefined | Value::Empty => f64::NAN,
            Value::Null => 0.0,
            Value::Bool(b) => f64::from(u8::from(*b)),
            Value::Str(s) => string_to_number(s),
            Value::Sym(_) => return Err(self.type_error("Cannot convert a Symbol value to a number")),
            Value::BigInt(_) => return Err(self.type_error("Cannot convert a BigInt value to a number")),
            Value::Obj(_) => {
                let p = self.to_primitive(v, "number")?;
                return self.to_number(&p);
            }
            Value::Accessor(..) | Value::Cell(_) => f64::NAN,
        })
    }

    /// A number or a big integer.
    pub fn to_numeric(&mut self, v: &Value) -> Res {
        match v {
            Value::Num(_) | Value::BigInt(_) => Ok(v.clone()),
            v => {
                let p = self.to_primitive(v, "number")?;
                if let Value::BigInt(_) = p { Ok(p) } else { Ok(Value::Num(self.to_number(&p)?)) }
            }
        }
    }

    pub fn to_int32(&mut self, v: &Value) -> Res<i32> {
        Ok(to_int32(self.to_number(v)?))
    }

    pub fn to_integer(&mut self, v: &Value) -> Res<f64> {
        Ok(to_integer(self.to_number(v)?))
    }

    /// A length or index: 0 to 2⁵³ - 1.
    pub fn to_length(&mut self, v: &Value) -> Res<usize> {
        Ok(self.to_integer(v)?.clamp(0.0, 9007199254740991.0) as usize)
    }

    /// A position that may count from the end, within `0..=len`.
    pub fn to_position(&mut self, v: &Value, len: usize, default: usize) -> Res<usize> {
        if v.is_undefined() {
            return Ok(default);
        }
        let n = self.to_integer(v)?;
        Ok(if n < 0.0 { (len as f64 + n).max(0.0) as usize } else { n.min(len as f64) as usize })
    }

    pub fn to_str(&mut self, v: &Value) -> Res<Str> {
        Ok(match v {
            Value::Str(s) => s.clone(),
            Value::Num(n) => self.number_string(*n),
            Value::Undefined | Value::Empty | Value::Accessor(..) | Value::Cell(_) => Str::new("undefined"),
            Value::Null => Str::new("null"),
            Value::Bool(b) => Str::new(if *b { "true" } else { "false" }),
            Value::BigInt(b) => Str::new(&b.to_string_radix(10)),
            Value::Sym(_) => return Err(self.type_error("Cannot convert a Symbol value to a string")),
            Value::Obj(_) => {
                let p = self.to_primitive(v, "string")?;
                return self.to_str(&p);
            }
        })
    }

    pub fn number_string(&mut self, n: f64) -> Str {
        // Small whole numbers are by far the most common.
        let whole = n as i64;
        if whole as f64 == n && whole.unsigned_abs() < 1 << 53 {
            if let 0..10 = whole {
                return Str::single(b'0' + whole as u8);
            }
            let mut digits = [0; 20];
            return Str::latin(whole_digits(whole, &mut digits));
        }
        Str::new(&number_to_string(n))
    }

    /// Text for people; never fails and never runs scripts.
    pub fn display(&self, v: &Value) -> String {
        match v {
            Value::Str(s) => s.to_text(),
            Value::Num(n) => number_to_string(*n),
            Value::Undefined | Value::Empty | Value::Accessor(..) | Value::Cell(_) => "undefined".into(),
            Value::Null => "null".into(),
            Value::Bool(b) => b.to_string(),
            Value::BigInt(b) => b.to_string_radix(10) + "n",
            Value::Sym(s) => format!("Symbol({})", self.heap.atoms.text(*s).to_text()),
            Value::Obj(o) => match self.heap.kind(*o) {
                Kind::Error => self.error_text(*o),
                Kind::Array(_) => "[array]".into(),
                kind if kind.is_callable() => "[function]".into(),
                _ => "[object]".into(),
            },
        }
    }

    pub fn error_text(&self, o: Obj) -> String {
        let text = |key: Key| {
            let mut at = Some(o);
            while let Some(p) = at {
                if let Some(s) = self.heap.find(p, key) {
                    return if let Value::Str(s) = s.value { s.to_text() } else { String::new() };
                }
                at = self.heap.proto(p);
            }
            String::new()
        };
        let (name, message) = (text(k::NAME), text(k::MESSAGE));
        match (name.is_empty(), message.is_empty()) {
            (_, true) => name,
            (true, _) => message,
            _ => format!("{name}: {message}"),
        }
    }

    pub fn to_key(&mut self, v: &Value) -> Res<Key> {
        match v {
            Value::Num(n) if *n >= 0.0 && *n < 2147483648.0 && n.fract() == 0.0 => {
                Ok(Key::index(*n as u32).unwrap_or(k::LENGTH))
            }
            Value::Sym(s) => Ok(*s),
            Value::Str(s) => Ok(self.heap.atoms.key(s)),
            Value::Obj(_) => {
                let p = self.to_primitive(v, "string")?;
                self.to_key(&p)
            }
            v => {
                let s = self.to_str(v)?;
                Ok(self.heap.atoms.key(&s))
            }
        }
    }

    pub fn key_value(&self, key: Key) -> Value {
        match self.heap.atoms.kind(key) {
            AtomKind::Symbol => Value::Sym(key),
            _ => Value::Str(self.heap.atoms.text(key)),
        }
    }

    pub fn to_object(&mut self, v: &Value) -> Res<Obj> {
        let proto = match v {
            Value::Obj(o) => return Ok(*o),
            Value::Str(_) => Proto::String,
            Value::Num(_) => Proto::Number,
            Value::Bool(_) => Proto::Boolean,
            Value::Sym(_) => Proto::Symbol,
            Value::BigInt(_) => Proto::BigInt,
            v => {
                let what = self.display(v);
                return Err(self.type_error(&format!("Cannot convert {what} to object")));
            }
        };
        Ok(self.new_object(proto, Kind::Primitive(v.clone())))
    }

    pub fn to_bigint(&mut self, v: &Value) -> Res<Rc<BigInt>> {
        let p = self.to_primitive(v, "number")?;
        match &p {
            Value::BigInt(b) => Ok(b.clone()),
            Value::Bool(b) => Ok(Rc::new(BigInt::from_i64(i64::from(*b)))),
            Value::Str(s) => {
                let t = trim(s, true, true).to_text();
                let parsed = if t.is_empty() { Some(BigInt::default()) } else { BigInt::parse(&t) };
                parsed.map(Rc::new).ok_or_else(|| self.syntax_error(&format!("Cannot convert {t} to a BigInt")))
            }
            v => {
                let what = self.display(v);
                Err(self.type_error(&format!("Cannot convert {what} to a BigInt")))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_as_text() {
        let all = [
            (0.1, "0.1"),
            (-0.0, "0"),
            (1e21, "1e+21"),
            (123456789012345680000.0, "123456789012345680000"),
            (1e-6, "0.000001"),
            (1e-7, "1e-7"),
            (1.5e300, "1.5e+300"),
            (-1234.5, "-1234.5"),
            (5e-324, "5e-324"),
            (0.1 + 0.2, "0.30000000000000004"),
            (1e15, "1000000000000000"),
            (f64::MAX, "1.7976931348623157e+308"),
        ];
        all.iter().for_each(|(n, s)| assert_eq!(number_to_string(*n), *s));
        assert_eq!(number_to_radix(255.0, 16), "ff");
        assert_eq!(number_to_radix(-0.5, 2), "-0.1");
        assert_eq!(number_to_radix(0.1, 3), "0.0022002200220022002200220022002201");
        assert_eq!(number_to_radix(4294967296.0, 36), "1z141z4");
    }

    #[test]
    fn text_as_numbers() {
        let n = |s: &str| string_to_number(&Str::new(s));
        assert!(
            [n(" 12 "), n("0x1F"), n("1e3"), n(""), n(".5"), n("-Infinity"), n("5.")]
                == [12.0, 31.0, 1000.0, 0.0, 0.5, f64::NEG_INFINITY, 5.0]
        );
        assert!(["1x", "inf", "nan", "0x", "1_0", "--1", "1n", "0x-1"].iter().all(|s| n(s).is_nan()));
        assert_eq!((to_int32(4294967295.0), to_int32(-2147483649.0), to_int32(1e20)), (-1, 2147483647, 1661992960));
    }
}
