//! Dates in HTTP headers, and the time zone of the computer.

use std::time::{SystemTime, UNIX_EPOCH};

/// Seconds since 1970.
pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// Minutes that local time is ahead of UTC at a moment.
pub fn zone_offset(t: i64) -> i32 {
    fastshark_js::builtins::zones::offset(zone(), t).unwrap_or_else(|| system_offset(t))
}

fn system_offset(t: i64) -> i32 {
    use chrono::{Local, Offset, TimeZone};
    Local.timestamp_opt(t, 0).single().map_or(0, |d| d.offset().fix().local_minus_utc() / 60)
}

static ZONE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// The name of the time zone, as `Europe/Budapest`.
///
/// A process without rights cannot find it out, so it has to be told by
/// `set_zone`.
pub fn zone() -> &'static str {
    ZONE.get_or_init(|| {
        let known = |z: &String| fastshark_js::builtins::zones::is_zone(z);
        // Some set another one for a single program.
        let own = std::env::var("TZ").ok().filter(|z| !z.is_empty() && known(z));
        let system = || iana_time_zone::get_timezone().ok().filter(known);
        own.or_else(system).unwrap_or_else(|| zone_like(system_offset(now())))
    })
}

pub fn set_zone(name: String) {
    let _ = ZONE.set(name);
}

/// A name for a zone of which only the distance is known. To say `UTC` would
/// contradict the clock.
fn zone_like(minutes: i32) -> String {
    match minutes {
        0 => "UTC".into(),
        // The signs of these names are the other way round.
        m if m % 60 == 0 => format!("Etc/GMT{:+}", -m / 60),
        m => format!("{}{:02}:{:02}", if m < 0 { '-' } else { '+' }, m.abs() / 60, m.abs() % 60),
    }
}

/// Days since 1970 of a calendar date.
pub(crate) fn days(year: i64, month: i64, day: i64) -> i64 {
    // Counting from March puts the leap day at the end of the year.
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// `(year, month, day, hour, minute)` in UTC.
pub fn calendar(t: i64) -> (i64, i64, i64, i64, i64) {
    let z = t.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let s = t.rem_euclid(86_400);
    (year, month, doy - (153 * mp + 2) / 5 + 1, s / 3600, s / 60 % 60)
}

/// Understands every date format seen in `Expires`, `Last-Modified` and
/// cookies, following the tolerant algorithm of the cookie standard.
pub fn parse(s: &str) -> Option<i64> {
    const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let (mut time, mut day, mut month, mut year) = (None, None, None, None);
    for t in s.split(|c: char| !(c.is_ascii_alphanumeric() || c == ':')).filter(|t| !t.is_empty()) {
        let digits: String = t.chars().take_while(char::is_ascii_digit).collect();
        if time.is_none() && t.contains(':') {
            let p: Vec<i64> = t.split(':').map_while(|p| p.parse().ok()).collect();
            if let [h @ 0..=23, m @ 0..=59, s @ 0..=60] = p[..] {
                time = Some(h * 3600 + m * 60 + s);
                continue;
            }
        }
        if day.is_none() && (1..=2).contains(&digits.len()) {
            day = digits.parse().ok().filter(|d: &i64| (1..=31).contains(d));
            continue;
        }
        if month.is_none()
            && let Some(m) = t.get(..3).and_then(|t| MONTHS.iter().position(|m| m.eq_ignore_ascii_case(t)))
        {
            month = Some(m as i64 + 1);
            continue;
        }
        if year.is_none() && (2..=4).contains(&digits.len()) {
            year = digits.parse().ok().map(|y: i64| match y {
                70..=99 => y + 1900,
                0..=69 => y + 2000,
                _ => y,
            });
        }
    }
    let year = year.filter(|y| *y >= 1601)?;
    Some(days(year, month?, day?) * 86_400 + time?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_zones() {
        let all = [0, 60, -300, 330].map(zone_like);
        assert_eq!(all, ["UTC", "Etc/GMT-1", "Etc/GMT+5", "+05:30"]);
    }

    #[test]
    fn dates() {
        assert_eq!(parse("Sun, 06 Nov 1994 08:49:37 GMT"), Some(784_111_777));
        assert_eq!(parse("Sunday, 06-Nov-94 08:49:37 GMT"), Some(784_111_777));
        assert_eq!(parse("Sun Nov  6 08:49:37 1994"), Some(784_111_777));
        assert_eq!(parse("Thu, 01 Jan 1970 00:00:00 GMT"), Some(0));
        assert_eq!(parse("Thu, 29 Feb 2024 12:00:00 GMT"), Some(1_709_208_000));
        assert_eq!(parse("0"), None);
        assert_eq!(parse("tomorrow"), None);
        assert_eq!(calendar(784_111_777), (1994, 11, 6, 8, 49));
        assert_eq!(calendar(1_709_208_000), (2024, 2, 29, 12, 0));
    }
}
