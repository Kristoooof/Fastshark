//! Whole numbers of any size: sign and magnitude in base 2³².

use std::cmp::Ordering;

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct BigInt {
    negative: bool,
    /// Least significant first, without leading zeros.
    digits: Vec<u32>,
}

/// Larger results are refused.
const MAX_DIGITS: usize = 1 << 15;

fn trim(d: &mut Vec<u32>) {
    while d.last() == Some(&0) {
        d.pop();
    }
}

fn cmp(a: &[u32], b: &[u32]) -> Ordering {
    a.len().cmp(&b.len()).then_with(|| a.iter().rev().cmp(b.iter().rev()))
}

fn add(a: &[u32], b: &[u32]) -> Vec<u32> {
    let mut out = Vec::with_capacity(a.len().max(b.len()) + 1);
    let mut carry = 0u64;
    for i in 0..a.len().max(b.len()) {
        carry += u64::from(a.get(i).copied().unwrap_or(0)) + u64::from(b.get(i).copied().unwrap_or(0));
        out.push(carry as u32);
        carry >>= 32;
    }
    out.push(carry as u32);
    trim(&mut out);
    out
}

/// `a - b`, where `a` is not smaller.
fn sub(a: &[u32], b: &[u32]) -> Vec<u32> {
    let mut out = Vec::with_capacity(a.len());
    let mut borrow = 0i64;
    for (i, x) in a.iter().enumerate() {
        let mut v = i64::from(*x) - i64::from(b.get(i).copied().unwrap_or(0)) - borrow;
        borrow = i64::from(v < 0);
        if v < 0 {
            v += 1 << 32;
        }
        out.push(v as u32);
    }
    trim(&mut out);
    out
}

fn mul(a: &[u32], b: &[u32]) -> Vec<u32> {
    let mut out = vec![0u32; a.len() + b.len()];
    for (i, x) in a.iter().enumerate() {
        let mut carry = 0u64;
        for (j, y) in b.iter().enumerate() {
            carry += u64::from(*x) * u64::from(*y) + u64::from(out[i + j]);
            out[i + j] = carry as u32;
            carry >>= 32;
        }
        out[i + b.len()] = carry as u32;
    }
    trim(&mut out);
    out
}

fn div_small(a: &[u32], d: u32) -> (Vec<u32>, u32) {
    let mut out = vec![0; a.len()];
    let mut rest = 0u64;
    for i in (0..a.len()).rev() {
        rest = rest << 32 | u64::from(a[i]);
        out[i] = (rest / u64::from(d)) as u32;
        rest %= u64::from(d);
    }
    trim(&mut out);
    (out, rest as u32)
}

/// Quotient and remainder by long division (Knuth's algorithm D).
fn div(a: &[u32], b: &[u32]) -> (Vec<u32>, Vec<u32>) {
    if cmp(a, b) == Ordering::Less {
        return (Vec::new(), a.to_vec());
    }
    if let [d] = b {
        let (q, r) = div_small(a, *d);
        return (q, if r == 0 { Vec::new() } else { vec![r] });
    }
    let shift = b[b.len() - 1].leading_zeros();
    let b = shl(b, shift as usize);
    let mut a = shl(a, shift as usize);
    let n = b.len();
    a.resize(a.len().max(n) + 1, 0);
    let mut q = vec![0u32; a.len() - n];
    for j in (0..a.len() - n).rev() {
        let top = u64::from(a[j + n]) << 32 | u64::from(a[j + n - 1]);
        let mut guess = top / u64::from(b[n - 1]);
        let mut rest = top % u64::from(b[n - 1]);
        while guess >> 32 != 0 || guess * u64::from(b[n - 2]) > (rest << 32 | u64::from(a[j + n - 2])) {
            guess -= 1;
            rest += u64::from(b[n - 1]);
            if rest >> 32 != 0 {
                break;
            }
        }
        let (mut borrow, mut carry) = (0i64, 0u64);
        for i in 0..n {
            carry += guess * u64::from(b[i]);
            let v = i64::from(a[i + j]) - borrow - (carry & 0xFFFF_FFFF) as i64;
            a[i + j] = v as u32;
            borrow = i64::from(v < 0);
            carry >>= 32;
        }
        let v = i64::from(a[j + n]) - borrow - carry as i64;
        a[j + n] = v as u32;
        if v < 0 {
            guess -= 1;
            let mut carry = 0u64;
            for i in 0..n {
                carry += u64::from(a[i + j]) + u64::from(b[i]);
                a[i + j] = carry as u32;
                carry >>= 32;
            }
            a[j + n] = a[j + n].wrapping_add(carry as u32);
        }
        q[j] = guess as u32;
    }
    trim(&mut q);
    trim(&mut a);
    (q, shr(&a, shift as usize))
}

fn shl(a: &[u32], n: usize) -> Vec<u32> {
    let mut out = vec![0; n / 32];
    let bits = n % 32;
    let mut carry = 0u64;
    for x in a {
        carry |= u64::from(*x) << bits;
        out.push(carry as u32);
        carry >>= 32;
    }
    out.push(carry as u32);
    trim(&mut out);
    out
}

fn shr(a: &[u32], n: usize) -> Vec<u32> {
    let (skip, bits) = (n / 32, n % 32);
    let at = |i: usize| u64::from(a.get(i).copied().unwrap_or(0));
    let mut out: Vec<u32> = (skip..a.len()).map(|i| ((at(i) | at(i + 1) << 32) >> bits) as u32).collect();
    trim(&mut out);
    out
}

impl BigInt {
    fn new(negative: bool, mut digits: Vec<u32>) -> BigInt {
        trim(&mut digits);
        BigInt { negative: negative && !digits.is_empty(), digits }
    }

    fn checked(self) -> Option<BigInt> {
        (self.digits.len() <= MAX_DIGITS).then_some(self)
    }

    pub fn is_zero(&self) -> bool {
        self.digits.is_empty()
    }

    pub fn is_negative(&self) -> bool {
        self.negative
    }

    pub fn from_i64(v: i64) -> BigInt {
        let m = v.unsigned_abs();
        BigInt::new(v < 0, vec![m as u32, (m >> 32) as u32])
    }

    pub fn from_u64(v: u64) -> BigInt {
        BigInt::new(false, vec![v as u32, (v >> 32) as u32])
    }

    pub fn from_i128(v: i128) -> BigInt {
        let n = v.unsigned_abs();
        BigInt::new(v < 0, (0..4).map(|i| (n >> (32 * i)) as u32).collect())
    }

    pub fn to_i128(&self) -> Option<i128> {
        if self.digits.len() > 4 {
            return None;
        }
        let n = self.digits.iter().rev().fold(0u128, |n, d| n << 32 | u128::from(*d));
        let n = i128::try_from(n).ok()?;
        Some(if self.negative { -n } else { n })
    }

    /// `None` unless the number is whole.
    pub fn from_f64(v: f64) -> Option<BigInt> {
        if !v.is_finite() || v.fract() != 0.0 {
            return None;
        }
        let bits = v.abs().to_bits();
        let exponent = (bits >> 52) as i32 - 1075;
        let mantissa = BigInt::from_u64(bits & ((1 << 52) - 1) | 1 << 52);
        let d = if v == 0.0 {
            Vec::new()
        } else if exponent >= 0 {
            shl(&mantissa.digits, exponent as usize)
        } else {
            shr(&mantissa.digits, -exponent as usize)
        };
        Some(BigInt::new(v < 0.0, d))
    }

    /// Decimal, or with a `0x`, `0o` or `0b` prefix.
    /// `StringToBigInt` of the standard.
    pub fn from_text(s: &crate::value::Str) -> Option<BigInt> {
        let s = crate::convert::trim(s, true, true).to_text();
        if s.is_empty() { Some(BigInt::default()) } else { BigInt::parse(&s) }
    }

    pub fn parse(s: &str) -> Option<BigInt> {
        let (negative, body) = match s.strip_prefix('-') {
            Some(b) => (true, b),
            None => (false, s.strip_prefix('+').unwrap_or(s)),
        };
        let prefix =
            |p: &str| (body.len() == s.len()).then(|| body.get(..2)).flatten().filter(|b| b.eq_ignore_ascii_case(p));
        let (radix, body) = if prefix("0x").is_some() {
            (16, &body[2..])
        } else if prefix("0o").is_some() {
            (8, &body[2..])
        } else if prefix("0b").is_some() {
            (2, &body[2..])
        } else {
            (10, body)
        };
        BigInt::parse_radix(body, radix).map(|b| BigInt::new(negative, b.digits))
    }

    pub fn parse_radix(body: &str, radix: u32) -> Option<BigInt> {
        if body.is_empty() || body.len() > MAX_DIGITS * 8 {
            return None;
        }
        let mut digits: Vec<u32> = Vec::new();
        // As many digits at once as fit.
        let step = match radix {
            2 => 31,
            8 => 10,
            16 => 7,
            _ => 5,
        };
        for chunk in body.as_bytes().chunks(step) {
            let mut carry = 0u32;
            for b in chunk {
                carry = carry * radix + (*b as char).to_digit(radix)?;
            }
            let mut carry = u64::from(carry);
            let factor = u64::from(radix.pow(chunk.len() as u32));
            for d in &mut digits {
                carry += u64::from(*d) * factor;
                *d = carry as u32;
                carry >>= 32;
            }
            if carry > 0 {
                digits.push(carry as u32);
            }
        }
        Some(BigInt::new(false, digits))
    }

    pub fn to_string_radix(&self, radix: u32) -> String {
        if self.is_zero() {
            return "0".into();
        }
        let mut count = 1;
        while u64::from(radix).pow(count + 1) < 1 << 32 {
            count += 1;
        }
        let step = radix.pow(count);
        let mut out: Vec<u8> = Vec::new();
        let mut rest = self.digits.clone();
        while !rest.is_empty() {
            let (q, mut r) = div_small(&rest, step);
            rest = q;
            for _ in 0..count {
                if rest.is_empty() && r == 0 {
                    break;
                }
                out.push(char::from_digit(r % radix, radix).unwrap_or('0') as u8);
                r /= radix;
            }
        }
        if self.negative {
            out.push(b'-');
        }
        out.reverse();
        String::from_utf8_lossy(&out).into_owned()
    }

    pub fn to_f64(&self) -> f64 {
        let n = self.digits.len();
        let bits = n * 32 - self.digits.last().map_or(0, |d| d.leading_zeros() as usize);
        if bits > 1024 {
            return if self.negative { f64::NEG_INFINITY } else { f64::INFINITY };
        }
        // The top 64 bits; whatever is below only matters for rounding.
        let drop = bits.saturating_sub(64);
        let top = shr(&self.digits, drop);
        let mut m = u64::from(top.first().copied().unwrap_or(0)) | u64::from(top.get(1).copied().unwrap_or(0)) << 32;
        let sticky = drop > 0 && shl(&top, drop) != self.digits;
        m |= u64::from(sticky);
        let v = m as f64 * 2f64.powi(drop as i32);
        if self.negative { -v } else { v }
    }

    pub fn neg(&self) -> BigInt {
        BigInt::new(!self.negative, self.digits.clone())
    }

    pub fn add(&self, o: &BigInt) -> Option<BigInt> {
        if self.negative == o.negative {
            return BigInt::new(self.negative, add(&self.digits, &o.digits)).checked();
        }
        Some(match cmp(&self.digits, &o.digits) {
            Ordering::Less => BigInt::new(o.negative, sub(&o.digits, &self.digits)),
            _ => BigInt::new(self.negative, sub(&self.digits, &o.digits)),
        })
    }

    pub fn sub(&self, o: &BigInt) -> Option<BigInt> {
        self.add(&o.neg())
    }

    pub fn mul(&self, o: &BigInt) -> Option<BigInt> {
        if self.digits.len() + o.digits.len() > MAX_DIGITS {
            return None;
        }
        Some(BigInt::new(self.negative != o.negative, mul(&self.digits, &o.digits)))
    }

    /// Quotient, rounded towards zero, and remainder. `None` for division by zero.
    pub fn div_rem(&self, o: &BigInt) -> Option<(BigInt, BigInt)> {
        if o.is_zero() {
            return None;
        }
        let (q, r) = div(&self.digits, &o.digits);
        Some((BigInt::new(self.negative != o.negative, q), BigInt::new(self.negative, r)))
    }

    pub fn pow(&self, mut e: u32) -> Option<BigInt> {
        let mut base = self.clone();
        let mut out = BigInt::from_i64(1);
        while e > 0 {
            if e & 1 == 1 {
                out = out.mul(&base)?;
            }
            e >>= 1;
            if e > 0 {
                base = base.mul(&base)?;
            }
        }
        Some(out)
    }

    /// Shifts left, or right for negative `n`, rounding down.
    pub fn shift(&self, n: i64) -> Option<BigInt> {
        if n >= 0 {
            let fits = self.is_zero() || (n as usize) / 32 + self.digits.len() < MAX_DIGITS;
            return fits.then(|| {
                BigInt::new(self.negative, if self.is_zero() { Vec::new() } else { shl(&self.digits, n as usize) })
            });
        }
        let n = n.unsigned_abs().min(1 << 40) as usize;
        let d = shr(&self.digits, n);
        let lost = self.negative && (n / 32 > self.digits.len() || shl(&d, n) != self.digits);
        let r = BigInt::new(self.negative, d);
        if lost { r.sub(&BigInt::from_i64(1)) } else { Some(r) }
    }

    /// Two's complement with at least `n` digits.
    fn complement(&self, n: usize) -> Vec<u32> {
        let mut d = self.digits.clone();
        d.resize(n, 0);
        if self.negative {
            let mut carry = true;
            for x in &mut d {
                let (v, c) = (!*x).overflowing_add(u32::from(carry));
                (*x, carry) = (v, c);
            }
        }
        d
    }

    fn from_complement(mut d: Vec<u32>) -> BigInt {
        let negative = d.last().is_some_and(|t| t >> 31 == 1);
        if negative {
            let mut carry = true;
            for x in &mut d {
                let (v, c) = (!*x).overflowing_add(u32::from(carry));
                (*x, carry) = (v, c);
            }
        }
        BigInt::new(negative, d)
    }

    pub fn bits(&self, o: &BigInt, f: impl Fn(u32, u32) -> u32) -> BigInt {
        let n = self.digits.len().max(o.digits.len()) + 1;
        let (a, b) = (self.complement(n), o.complement(n));
        BigInt::from_complement(a.into_iter().zip(b).map(|(a, b)| f(a, b)).collect())
    }

    /// The lowest `bits` bits, read as signed or unsigned.
    pub fn wrap(&self, bits: usize, signed: bool) -> BigInt {
        if bits == 0 {
            return BigInt::default();
        }
        let n = (bits / 32 + 2).min(self.digits.len() + 2);
        if bits >= n * 32 && (signed || !self.negative) {
            return self.clone();
        }
        let n = bits / 32 + 2;
        let mut d = self.complement(n.min(MAX_DIGITS + 2));
        let sign = d.get((bits - 1) / 32).is_some_and(|x| x >> ((bits - 1) % 32) & 1 == 1);
        let fill = if signed && sign { u32::MAX } else { 0 };
        for (i, x) in d.iter_mut().enumerate() {
            if i > bits / 32 {
                *x = fill;
            } else if i == bits / 32 {
                let mask = (1u32 << (bits % 32)) - 1;
                *x = *x & mask | fill & !mask;
            }
        }
        BigInt::from_complement(d)
    }

    pub fn low_u64(&self) -> u64 {
        let d = self.complement(2);
        u64::from(d[0]) | u64::from(d[1]) << 32
    }
}

impl PartialOrd for BigInt {
    fn partial_cmp(&self, o: &BigInt) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for BigInt {
    fn cmp(&self, o: &BigInt) -> Ordering {
        match (self.negative, o.negative) {
            (false, true) => Ordering::Greater,
            (true, false) => Ordering::Less,
            (false, false) => cmp(&self.digits, &o.digits),
            (true, true) => cmp(&o.digits, &self.digits),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(s: &str) -> BigInt {
        BigInt::parse(s).expect(s)
    }

    #[test]
    fn arithmetic() {
        let show = |v: Option<BigInt>| v.expect("in range").to_string_radix(10);
        let (x, y) = (b("123456789012345678901234567890"), b("-987654321098765432109"));
        assert_eq!(show(x.add(&y)), "123456788024691357802469135781");
        assert_eq!(show(x.mul(&y)), "-121932631137021795226076817523485749121223746380010");
        let (q, r) = x.div_rem(&y).expect("not zero");
        assert_eq!(
            (show(Some(q.clone())), show(Some(r.clone()))),
            ("-124999998".into(), "850308642085140432108".into())
        );
        assert_eq!(q.mul(&y).and_then(|p| p.add(&r)), Some(x.clone()));
        assert_eq!(show(b("2").pow(100)), "1267650600228229401496703205376");
        assert_eq!(b("0xff").to_string_radix(2), "11111111");
        assert_eq!(
            (show(b("-5").shift(-1)), show(b("-4").shift(-1)), show(b("1").shift(70))),
            ("-3".into(), "-2".into(), "1180591620717411303424".into())
        );
        assert_eq!(show(Some(b("-6").bits(&b("11"), |a, b| a & b))), "10");
        assert_eq!(
            (show(Some(b("255").wrap(8, true))), show(Some(b("-1").wrap(64, false)))),
            ("-1".into(), "18446744073709551615".into())
        );
        assert!(
            b("-3") < b("2") && b("-3") > b("-4") && BigInt::parse("1x").is_none() && BigInt::parse("-0x1").is_none()
        );
    }

    #[test]
    fn division_agrees_with_multiplication() {
        let mut seed = 1u64;
        let mut next = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as u32
        };
        for i in 0..2000 {
            let mut make = |n: usize| {
                // Extreme digits are where long division goes wrong.
                let d = (0..n)
                    .map(|_| match next() % 4 {
                        0 => u32::MAX,
                        1 => 0,
                        _ => next(),
                    })
                    .collect();
                BigInt::new(false, d)
            };
            let (a, d) = (make(i % 9), make(1 + i % 5));
            let Some((q, r)) = a.div_rem(&d) else { continue };
            assert!(r < d && q.mul(&d).and_then(|p| p.add(&r)) == Some(a));
        }
    }

    #[test]
    fn numbers() {
        for v in [0.0, 1.0, -7.0, 9007199254740993.0, 1e300, -4294967296.0] {
            assert_eq!(BigInt::from_f64(v).map(|b| b.to_f64()), Some(v));
        }
        assert_eq!(b("9007199254740993").to_f64(), 9007199254740992.0);
        assert_eq!(b("9007199254740995").to_f64(), 9007199254740996.0);
        assert!(BigInt::from_f64(0.5).is_none() && b("10").pow(400).expect("fits").to_f64().is_infinite());
    }
}
