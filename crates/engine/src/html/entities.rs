//! Character references, using the complete table of the HTML standard.

use std::sync::OnceLock;

static TABLE: OnceLock<Vec<(&'static str, [char; 2])>> = OnceLock::new();

fn table() -> &'static [(&'static str, [char; 2])] {
    TABLE.get_or_init(|| {
        include_str!("entities.txt")
            .lines()
            .filter_map(|l| {
                let mut it = l.split(' ');
                let name = it.next()?;
                let mut chars = it.map(|h| u32::from_str_radix(h, 16).ok().and_then(char::from_u32).unwrap_or('\0'));
                Some((name, [chars.next()?, chars.next().unwrap_or('\0')]))
            })
            .collect()
    })
}

/// Longest named reference that prefixes `s` (without the `&`).
fn named(s: &str) -> Option<(usize, [char; 2])> {
    let max = s.bytes().take(32).take_while(|b| b.is_ascii_alphanumeric()).count();
    let with_semicolon = max + usize::from(s.as_bytes().get(max) == Some(&b';'));
    let t = table();
    (1..=with_semicolon).rev().find_map(|n| {
        let i = t.binary_search_by(|(k, _)| k.as_bytes().cmp(&s.as_bytes()[..n])).ok()?;
        Some((n, t[i].1))
    })
}

fn numeric(s: &str) -> Option<(usize, char)> {
    let (radix, prefix) = if s.starts_with(['x', 'X']) { (16, 1) } else { (10, 0) };
    let digits = s[prefix..].bytes().take_while(|b| (*b as char).is_digit(radix)).count();
    if digits == 0 {
        return None;
    }
    let end = prefix + digits;
    let code = u32::from_str_radix(&s[prefix..end], radix).unwrap_or(u32::MAX);
    const C1: [u16; 32] = [
        0x20AC, 0x81, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039, 0x0152, 0x8D,
        0x017D, 0x8F, 0x90, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014, 0x02DC, 0x2122, 0x0161, 0x203A,
        0x0153, 0x9D, 0x017E, 0x0178,
    ];
    let ch = match code {
        0 => '\u{FFFD}',
        0x80..=0x9F => char::from_u32(C1[code as usize - 0x80] as u32).unwrap_or('\u{FFFD}'),
        _ => char::from_u32(code).unwrap_or('\u{FFFD}'),
    };
    let semicolon = usize::from(s.as_bytes().get(end) == Some(&b';'));
    Some((end + semicolon, ch))
}

/// Appends `s` to `out` with character references replaced.
pub fn decode_into(s: &str, in_attribute: bool, out: &mut String) {
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i + 1..];
        if let Some(num) = rest.strip_prefix('#') {
            if let Some((n, c)) = numeric(num) {
                out.push(c);
                rest = &num[n..];
                continue;
            }
        } else if let Some((n, [a, b])) = named(rest) {
            let next = rest.as_bytes().get(n);
            // `?a=1&copy=2` inside an attribute must stay untouched.
            let legacy = in_attribute
                && rest.as_bytes()[n - 1] != b';'
                && next.is_some_and(|c| *c == b'=' || c.is_ascii_alphanumeric());
            if !legacy {
                out.push(a);
                if b != '\0' {
                    out.push(b);
                }
                rest = &rest[n..];
                continue;
            }
        }
        out.push('&');
    }
    out.push_str(rest);
}
