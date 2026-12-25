//! What Unicode knows about characters: which ones make a name, properties
//! for regular expressions, and letters that only differ in case.

use icu_casemap::{CaseMapper, CaseMapperBorrowed};
use icu_properties::props::{
    EmojiModifierBase, EmojiPresentation, GeneralCategory, GeneralCategoryGroup, IdContinue, IdStart,
    RegionalIndicator, Script, WhiteSpace,
};
use icu_properties::script::ScriptWithExtensions;
use icu_properties::{CodePointMapData, CodePointSetData, CodePointSetDataBorrowed, PropertyParser};
use std::ops::RangeInclusive;
use std::sync::OnceLock;

const STARTS: CodePointSetDataBorrowed<'static> = CodePointSetData::new::<IdStart>();
const PARTS: CodePointSetDataBorrowed<'static> = CodePointSetData::new::<IdContinue>();
const CASES: CaseMapperBorrowed<'static> = CaseMapper::new();

pub fn is_name_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '$' || c == '_' || !c.is_ascii() && STARTS.contains(c)
}

pub fn is_name_part(c: char) -> bool {
    c.is_ascii_alphanumeric()
        || c == '$'
        || c == '_'
        || !c.is_ascii() && (PARTS.contains(c) || matches!(c, '\u{200C}' | '\u{200D}'))
}

pub type Ranges = Vec<(u32, u32)>;

fn ranges(all: impl Iterator<Item = RangeInclusive<u32>>) -> Ranges {
    all.map(|r| (*r.start(), *r.end())).collect()
}

fn category(name: &str) -> Option<Ranges> {
    let group = PropertyParser::<GeneralCategoryGroup>::new().get_strict(name)?;
    Some(ranges(CodePointMapData::<GeneralCategory>::new().iter_ranges_for_group(group)))
}

/// The characters behind `\p{name}` or `\p{name=value}`.
pub fn property(text: &str) -> Option<Ranges> {
    let script = |name| PropertyParser::<Script>::new().get_strict(name);
    match text.split_once('=') {
        Some(("General_Category" | "gc", v)) => category(v),
        Some(("Script" | "sc", v)) => Some(ranges(CodePointMapData::<Script>::new().iter_ranges_for_value(script(v)?))),
        Some(("Script_Extensions" | "scx", v)) => {
            Some(ranges(ScriptWithExtensions::new().get_script_extensions_ranges(script(v)?)))
        }
        Some(_) => None,
        None => match text {
            "Any" => Some(vec![(0, 0x10_FFFF)]),
            "ASCII" => Some(vec![(0, 127)]),
            // The parser of the library has forgotten the long name.
            "White_Space" | "space" => Some(ranges(CodePointSetData::new::<WhiteSpace>().iter_ranges())),
            "Assigned" => {
                let cn = CodePointMapData::<GeneralCategory>::new();
                Some(ranges(cn.iter_ranges_for_value_complemented(GeneralCategory::Unassigned)))
            }
            _ => match CodePointSetData::new_for_ecma262(text.as_bytes()) {
                Some(s) => Some(ranges(s.iter_ranges())),
                None => category(text),
            },
        },
    }
}

/// Emoji made of several characters. The first line has the flags, the others
/// those joined by U+200D (`-`), where `*` stands for the colours of the skin:
/// without any, two of 25 kinds, two different ones, and one.
const EMOJI: &str = include_str!("emoji.txt");

fn skin(i: u32) -> char {
    char::from_u32(0x1F3FB + i).unwrap_or_default()
}

/// Sequences of characters that have a property only together, and those that
/// have it alone.
pub fn sequences(name: &str) -> Option<(Ranges, Vec<String>)> {
    let mut lines = EMOJI.lines();
    let flags = lines.next().unwrap_or_default();
    Some(match name {
        "Emoji_Keycap_Sequence" => {
            (Vec::new(), "0123456789#*".chars().map(|c| format!("{c}\u{FE0F}\u{20E3}")).collect())
        }
        "RGI_Emoji_Flag_Sequence" => {
            let letter = |b: u8| char::from_u32(0x1F1E6 + u32::from(b) - 65).unwrap_or_default();
            (Vec::new(), flags.as_bytes().chunks(2).map(|p| p.iter().map(|b| letter(*b)).collect()).collect())
        }
        "RGI_Emoji_Tag_Sequence" => {
            let tag = |s: &str| {
                let tags = s.bytes().map(|b| char::from_u32(0xE_0000 + u32::from(b)).unwrap_or_default());
                std::iter::once('\u{1F3F4}').chain(tags).chain(['\u{E007F}']).collect()
            };
            (Vec::new(), ["gbeng", "gbsct", "gbwls"].map(tag).to_vec())
        }
        "RGI_Emoji_Modifier_Sequence" => {
            let bases = CodePointSetData::new::<EmojiModifierBase>().iter_ranges().flatten();
            // A family cannot have one colour.
            let bases = bases.filter(|c| *c != 0x1F46A).filter_map(char::from_u32);
            (Vec::new(), bases.flat_map(|c| (0..5).map(move |i| [c, skin(i)].iter().collect())).collect())
        }
        "RGI_Emoji_ZWJ_Sequence" => {
            let mut out = Vec::new();
            for (kind, line) in lines.enumerate() {
                for s in line.split(' ').map(|s| s.replace('-', "\u{200D}")) {
                    let two = |a: u32, b: u32| {
                        s.replacen('*', &skin(a).to_string(), 1).replacen('*', &skin(b).to_string(), 1)
                    };
                    match kind {
                        0 => out.push(s),
                        3 => out.extend((0..5).map(|a| s.replace('*', &skin(a).to_string()))),
                        _ => {
                            let pairs = (0..5).flat_map(|a| (0..5).map(move |b| (a, b)));
                            out.extend(pairs.filter(|(a, b)| kind == 1 || a != b).map(|(a, b)| two(a, b)));
                        }
                    }
                }
            }
            (Vec::new(), out)
        }
        "Basic_Emoji" => {
            let alone = CodePointSetData::new::<EmojiPresentation>();
            let flags = CodePointSetData::new::<RegionalIndicator>();
            let all = alone.iter_ranges().flatten().filter(|c| !flags.contains32(*c));
            let emoji = property("Emoji")?.into_iter().flat_map(|(a, b)| a..=b);
            let others = emoji.filter(|c| *c >= 128 && !alone.contains32(*c)).filter_map(char::from_u32);
            (all.map(|c| (c, c)).collect(), others.map(|c| format!("{c}\u{FE0F}")).collect())
        }
        "RGI_Emoji" => {
            let mut out = (Vec::new(), Vec::new());
            for n in [
                "Basic_Emoji",
                "Emoji_Keycap_Sequence",
                "RGI_Emoji_Modifier_Sequence",
                "RGI_Emoji_Flag_Sequence",
                "RGI_Emoji_Tag_Sequence",
                "RGI_Emoji_ZWJ_Sequence",
            ] {
                let (a, b) = sequences(n)?;
                out.0.extend(a);
                out.1.extend(b);
            }
            out
        }
        _ => return None,
    })
}

/// Letters that only differ in case give the same result. `unicode`: by the
/// rules of the `u` flag.
pub fn fold(c: u32, unicode: bool) -> u32 {
    if c < 128 {
        let from = if unicode { 65..=90 } else { 97..=122 };
        return if from.contains(&c) { c ^ 32 } else { c };
    }
    let Some(ch) = char::from_u32(c) else { return c };
    if unicode {
        return CASES.simple_fold(ch) as u32;
    }
    let mut up = ch.to_uppercase();
    match (up.next(), up.next()) {
        // One unit must stay one unit, and nothing becomes ASCII.
        (Some(u), None) if (128..0x1_0000).contains(&(u as u32)) && c < 0x1_0000 => u as u32,
        _ => c,
    }
}

/// All characters that `fold` changes, with what they become.
pub fn folding(unicode: bool) -> &'static [(u32, u32)] {
    static ALL: [OnceLock<Vec<(u32, u32)>>; 2] = [OnceLock::new(), OnceLock::new()];
    ALL[usize::from(unicode)].get_or_init(|| {
        // Nothing beyond has two cases.
        (0..0x1_F000).map(|c| (c, fold(c, unicode))).filter(|(a, b)| a != b).collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emoji() {
        let count = |n: &str| sequences(n).map(|s| s.0.len() + s.1.len());
        assert_eq!(count("RGI_Emoji"), Some(3953));
        assert_eq!(count("RGI_Emoji_ZWJ_Sequence"), Some(1614));
        assert_eq!(count("Emoji"), None);
        let zwj = sequences("RGI_Emoji_ZWJ_Sequence").expect("known").1;
        assert!(zwj.contains(&"👩🏽‍🔬".to_string()) && zwj.iter().all(|s| !s.contains(['*', '-'])));
    }

    #[test]
    fn letters() {
        assert_eq!(
            [(0x17F, true), (0x17F, false), (0x212A, true), (0xDF, false), (0x1E9E, true)].map(|(c, u)| fold(c, u)),
            [0x73, 0x17F, 0x6B, 0xDF, 0xDF]
        );
        let last = |u| folding(u).last().map(|p| p.0);
        assert!(last(true) > Some(0x1E900) && last(false) < Some(0x1_0000));
        assert!(is_name_start('℘') && !is_name_start('\u{2E2F}') && is_name_part('·') && !is_name_start('·'));
        assert!(property("Script=Greek").is_some() && property("Script=greek").is_none() && property("Lu=1").is_none());
    }
}
