//! Time zones by their names. The rules are in the program, because a page
//! that has no rights cannot ask the system for them.

use std::cell::RefCell;
use temporal_rs::{TimeZone, ZonedDateTime};

/// Whether there is such a zone.
pub fn is_zone(name: &str) -> bool {
    TimeZone::try_from_str(name).is_ok()
}

const PLACES: usize = 64;

/// A zone, and what was asked for lately: pages do so all the time.
struct Known {
    zone: String,
    all: [Option<(i64, i32)>; PLACES],
}

/// Minutes that a zone is ahead of UTC, `t` seconds after 1970.
pub fn offset(name: &str, t: i64) -> Option<i32> {
    /// Clocks are only changed at such moments.
    const STEP: i64 = 900;
    thread_local! {
        static KNOWN: RefCell<Known> = const { RefCell::new(Known { zone: String::new(), all: [None; PLACES] }) };
    }
    KNOWN.with_borrow_mut(|Known { zone, all }| {
        if zone != name {
            (*zone, *all) = (name.into(), [None; PLACES]);
        }
        let step = t.div_euclid(STEP);
        let place = &mut all[step.rem_euclid(PLACES as i64) as usize];
        if let Some((_, o)) = place.filter(|p| p.0 == step) {
            return Some(o);
        }
        let z = TimeZone::try_from_str(name).ok()?;
        let z = ZonedDateTime::try_new_iso(i128::from(t) * 1_000_000_000, z).ok()?;
        let o = (z.offset_nanoseconds() / 60_000_000_000) as i32;
        *place = Some((step, o));
        Some(o)
    })
}

/// English and Hungarian names, in winter and in summer.
type Names = [&'static str; 4];

const CENTRAL_EUROPE: Names = [
    "Central European Standard Time",
    "Central European Summer Time",
    "közép-európai téli idő",
    "közép-európai nyári idő",
];
const EASTERN_EUROPE: Names = [
    "Eastern European Standard Time",
    "Eastern European Summer Time",
    "kelet-európai téli idő",
    "kelet-európai nyári idő",
];
const WESTERN_EUROPE: Names = [
    "Western European Standard Time",
    "Western European Summer Time",
    "nyugat-európai téli idő",
    "nyugat-európai nyári idő",
];
const UTC: Names = [
    "Coordinated Universal Time",
    "Coordinated Universal Time",
    "koordinált egyetemes idő",
    "koordinált egyetemes idő",
];

fn plain(winter: &'static str, summer: &'static str) -> Names {
    [winter, summer, winter, summer]
}

fn names_of(zone: &str) -> Option<Names> {
    let (area, city) = zone.split_once('/').unwrap_or(("", zone));
    Some(match (area, city) {
        ("", "UTC" | "GMT" | "Z") | ("Etc", "UTC" | "GMT" | "UCT" | "Universal" | "Zulu") => UTC,
        ("Europe", "London") => plain("Greenwich Mean Time", "British Summer Time"),
        ("Europe", "Dublin") => plain("Greenwich Mean Time", "Irish Standard Time"),
        ("Europe", "Lisbon") | ("Atlantic", "Canary" | "Madeira" | "Faroe") => WESTERN_EUROPE,
        ("Atlantic", "Reykjavik") => plain("Greenwich Mean Time", "Greenwich Mean Time"),
        ("Europe", "Moscow" | "Simferopol") => plain("Moscow Standard Time", "Moscow Summer Time"),
        (
            "Europe",
            "Athens" | "Bucharest" | "Chisinau" | "Helsinki" | "Kiev" | "Kyiv" | "Mariehamn" | "Riga" | "Sofia"
            | "Tallinn" | "Vilnius",
        )
        | ("Asia", "Beirut" | "Nicosia" | "Famagusta")
        | ("Africa", "Cairo") => EASTERN_EUROPE,
        ("Europe", c)
            if !matches!(
                c,
                "Istanbul" | "Minsk" | "Samara" | "Volgograd" | "Kirov" | "Saratov" | "Ulyanovsk" | "Astrakhan"
            ) =>
        {
            CENTRAL_EUROPE
        }
        ("America", "New_York" | "Toronto" | "Detroit" | "Montreal" | "Nassau")
        | ("America", "Kentucky/Louisville") => plain("Eastern Standard Time", "Eastern Daylight Time"),
        ("America", "Chicago" | "Winnipeg" | "Menominee" | "Matamoros") => {
            plain("Central Standard Time", "Central Daylight Time")
        }
        ("America", "Denver" | "Edmonton" | "Boise" | "Phoenix") => {
            plain("Mountain Standard Time", "Mountain Daylight Time")
        }
        ("America", "Los_Angeles" | "Vancouver" | "Tijuana") => plain("Pacific Standard Time", "Pacific Daylight Time"),
        ("America", "Anchorage" | "Juneau") => plain("Alaska Standard Time", "Alaska Daylight Time"),
        ("Pacific", "Honolulu") => plain("Hawaii-Aleutian Standard Time", "Hawaii-Aleutian Daylight Time"),
        ("America", "Sao_Paulo") => plain("Brasilia Standard Time", "Brasilia Summer Time"),
        ("Asia", "Tokyo") => plain("Japan Standard Time", "Japan Daylight Time"),
        ("Asia", "Seoul") => plain("Korean Standard Time", "Korean Daylight Time"),
        ("Asia", "Shanghai") => plain("China Standard Time", "China Daylight Time"),
        ("Asia", "Kolkata" | "Calcutta") => plain("India Standard Time", "India Standard Time"),
        ("Asia", "Jerusalem") => plain("Israel Standard Time", "Israel Daylight Time"),
        ("Australia", "Sydney" | "Melbourne" | "Hobart" | "Canberra" | "Brisbane") => {
            plain("Australian Eastern Standard Time", "Australian Eastern Daylight Time")
        }
        ("Pacific", "Auckland") => plain("New Zealand Standard Time", "New Zealand Daylight Time"),
        _ => return None,
    })
}

/// What the zone is called at that moment, as dates say it in brackets.
pub fn long_name(zone: &str, language: &str, t: i64) -> Option<String> {
    let now = offset(zone, t)?;
    // Half a year before and after, one of them is in winter.
    let half = 182 * 86_400;
    let winter = now.min(offset(zone, t - half)?).min(offset(zone, t + half)?);
    let Some(n) = names_of(zone) else {
        let (sign, o) = (if now < 0 { '-' } else { '+' }, now.abs());
        return Some(format!("GMT{sign}{:02}:{:02}", o / 60, o % 60));
    };
    let is_hungarian = language.split('-').next() == Some("hu");
    Some(n[usize::from(is_hungarian) * 2 + usize::from(now > winter)].into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zones() {
        let (winter, summer) = (1_767_225_600, 1_782_864_000);
        let of = |z: &str| (offset(z, winter), offset(z, summer));
        assert_eq!(of("Europe/Budapest"), (Some(60), Some(120)));
        assert_eq!(of("America/Los_Angeles"), (Some(-480), Some(-420)));
        assert_eq!(of("Asia/Kolkata"), (Some(330), Some(330)));
        assert_eq!(of("Etc/GMT-1"), (Some(60), Some(60)));
        assert_eq!(of("+05:30"), (Some(330), Some(330)));
        assert_eq!(of("Nowhere/Else"), (None, None));
        // The last hour of summer, and the first one after it.
        assert_eq!(offset("Europe/Budapest", 1_792_889_999), Some(120));
        assert_eq!(offset("Europe/Budapest", 1_792_890_000), Some(60));
        let name = |z, l, t| long_name(z, l, t).unwrap();
        assert_eq!(name("Europe/Budapest", "en-US", winter), "Central European Standard Time");
        assert_eq!(name("Europe/Budapest", "hu-HU", summer), "közép-európai nyári idő");
        assert_eq!(name("Australia/Sydney", "en", winter), "Australian Eastern Daylight Time");
        assert_eq!(name("Asia/Kathmandu", "en", winter), "GMT+05:45");
    }
}
