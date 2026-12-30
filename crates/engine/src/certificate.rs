//! Who a server is, for people who want to look it up. Whether that is true
//! has been checked by the system before.

use crate::crypto::enter;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Certificate {
    /// Whom it was given to, if that is more than an address.
    pub owner: Option<String>,
    pub issuer: String,
    /// Year, month and day.
    pub from: (u16, u8, u8),
    pub until: (u16, u8, u8),
}

/// The next item of any kind.
fn any<'a>(at: &mut &'a [u8]) -> Option<(u8, &'a [u8])> {
    let tag = *at.first()?;
    Some((tag, enter(at, tag)?))
}

/// The organization, otherwise the common name.
fn name(mut list: &[u8]) -> Option<(bool, String)> {
    let mut found = None;
    while !list.is_empty() {
        let mut set = enter(&mut list, 0x31)?;
        let mut one = enter(&mut set, 0x30)?;
        let (kind, (_, text)) = (enter(&mut one, 6)?, any(&mut one)?);
        let is_company = kind == [0x55, 4, 10];
        if is_company || kind == [0x55, 4, 3] && found.is_none() {
            // Nothing that could turn the rest of the text around.
            let text = String::from_utf8_lossy(text);
            let is_good = |c: &char| {
                !c.is_control()
                    && !matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}')
            };
            let text: String = text.chars().filter(is_good).take(80).collect();
            if !text.trim().is_empty() {
                found = Some((is_company, text));
            }
        }
    }
    found
}

fn day(at: &mut &[u8]) -> Option<(u16, u8, u8)> {
    let (tag, text) = any(at)?;
    let digits = |r: std::ops::Range<usize>| std::str::from_utf8(text.get(r)?).ok()?.parse::<u16>().ok();
    let (year, rest) = match tag {
        0x17 => (digits(0..2).map(|y| if y < 50 { 2000 + y } else { 1900 + y })?, 2),
        0x18 => (digits(0..4)?, 4),
        _ => return None,
    };
    Some((year, digits(rest..rest + 2)? as u8, digits(rest + 2..rest + 4)? as u8))
}

impl Certificate {
    pub fn read(mut der: &[u8]) -> Option<Certificate> {
        let mut inside = enter(&mut der, 0x30)?;
        let mut all = enter(&mut inside, 0x30)?;
        // The version is only there if it is not the first one.
        if all.first() == Some(&0xA0) {
            any(&mut all)?;
        }
        enter(&mut all, 2)?;
        enter(&mut all, 0x30)?;
        let issuer = name(enter(&mut all, 0x30)?).map(|n| n.1)?;
        let mut time = enter(&mut all, 0x30)?;
        let (from, until) = (day(&mut time)?, day(&mut time)?);
        let owner = name(enter(&mut all, 0x30)?).filter(|n| n.0).map(|n| n.1);
        Some(Certificate { owner, issuer, from, until })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::item;

    fn made() -> Vec<u8> {
        let name = |all: &[(u8, &str)]| {
            let one = |(k, t): &(u8, &str)| {
                item(0x31, &item(0x30, &[item(6, &[0x55, 4, *k]), item(0x0C, t.as_bytes())].concat()))
            };
            item(0x30, &all.iter().flat_map(one).collect::<Vec<_>>())
        };
        let inside = [
            item(0xA0, &item(2, &[2])),
            item(2, &[1, 2, 3]),
            item(0x30, &item(6, &[1])),
            name(&[(6, "US"), (10, "Próba\u{202E} Hitelesítő\n"), (3, "R3")]),
            item(0x30, &[item(0x17, b"261102000000Z"), item(0x18, b"20500131235959Z")].concat()),
            name(&[(3, "example.com")]),
        ];
        item(0x30, &item(0x30, &inside.concat()))
    }

    #[test]
    fn who_it_is() {
        let c = Certificate::read(&made()).expect("read");
        assert_eq!((c.owner, c.issuer.as_str()), (None, "Próba Hitelesítő"));
        assert_eq!((c.from, c.until), ((2026, 11, 2), (2050, 1, 31)));
    }

    #[test]
    fn nonsense() {
        let good = made();
        for i in 0..good.len() {
            assert!(Certificate::read(&good[..i]).is_none());
            for v in [0, 0x30, 0x7F, 0x80, 0x84, 0xFF] {
                let mut b = good.clone();
                b[i] = v;
                let _ = Certificate::read(&b);
            }
        }
    }
}
