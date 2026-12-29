//! Ways of writing the numbers of lists: those that browsers know, and those
//! of `@counter-style`.

use super::syntax::{Cv, parse_values, words};
use super::values::number;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

#[derive(Clone, Debug, PartialEq)]
enum System {
    Cyclic,
    /// Counts from this number and ends with the last symbol.
    Fixed(i32),
    Symbolic,
    Alphabetic,
    Numeric,
    Additive,
    /// Chinese numbers: the words for powers of ten, and what a zero in
    /// between is.
    Chinese {
        units: [&'static str; 4],
        large: [&'static str; 3],
        formal: bool,
        zeros: bool,
        minus: &'static str,
    },
    Ethiopic,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Numbering {
    system: System,
    symbols: Vec<Box<str>>,
    /// For `Additive`: how much each is, the largest first.
    values: Vec<i32>,
    pub prefix: Box<str>,
    pub suffix: Box<str>,
    negative: (Box<str>, Box<str>),
    range: Option<Vec<(i32, i32)>>,
    pad: (usize, Box<str>),
    fallback: Box<str>,
}

/// The rules of a page by name.
pub type Custom = HashMap<Box<str>, Arc<Numbering>>;

const MOST: i32 = 100_000;

impl Numbering {
    fn new(system: System, symbols: Vec<Box<str>>) -> Numbering {
        Numbering {
            system,
            symbols,
            values: Vec::new(),
            prefix: "".into(),
            suffix: ". ".into(),
            negative: ("-".into(), "".into()),
            range: None,
            pad: (0, "".into()),
            fallback: "decimal".into(),
        }
    }

    fn covers(&self, n: i32) -> bool {
        if let Some(r) = &self.range {
            return r.iter().any(|r| (r.0..=r.1).contains(&n));
        }
        match self.system {
            System::Symbolic | System::Alphabetic => n >= 1,
            System::Additive => n >= 0,
            System::Ethiopic => n >= 1,
            _ => true,
        }
    }

    /// Only the number itself. `None` if it cannot say this one.
    fn bare(&self, n: i32) -> Option<String> {
        let len = self.symbols.len();
        if !self.covers(n) || len == 0 && self.system != System::Ethiopic {
            return None;
        }
        let is_signed = matches!(
            self.system,
            System::Symbolic | System::Alphabetic | System::Numeric | System::Additive | System::Chinese { .. }
        );
        let minus = is_signed && n < 0;
        let v = if minus { n.unsigned_abs() } else { n.max(0) as u32 };
        let mut out = match &self.system {
            System::Cyclic => self.symbols[(n - 1).rem_euclid(len as i32) as usize].to_string(),
            System::Fixed(first) => self.symbols.get(usize::try_from(n.checked_sub(*first)?).ok()?)?.to_string(),
            System::Symbolic => {
                let i = v.checked_sub(1)? as usize;
                if i / len > 200 {
                    return None;
                }
                self.symbols[i % len].repeat(i / len + 1)
            }
            System::Alphabetic if len > 1 => {
                let (mut v, mut parts) = (v, Vec::new());
                while v > 0 {
                    v -= 1;
                    parts.push(&*self.symbols[v as usize % len]);
                    v /= len as u32;
                }
                parts.iter().rev().copied().collect()
            }
            System::Numeric if len > 1 => {
                let (mut v, mut parts) = (v, Vec::new());
                loop {
                    parts.push(&*self.symbols[v as usize % len]);
                    v /= len as u32;
                    if v == 0 {
                        break;
                    }
                }
                parts.iter().rev().copied().collect()
            }
            System::Additive => {
                if v > MOST as u32 {
                    return None;
                }
                let (mut v, mut out) = (v as i32, String::new());
                if v == 0 {
                    return Some(self.symbols[self.values.iter().position(|x| *x == 0)?].to_string());
                }
                for (s, value) in self.symbols.iter().zip(&self.values).filter(|x| *x.1 > 0) {
                    out += &s.repeat((v / value) as usize);
                    v %= value;
                }
                if v != 0 {
                    return None;
                }
                out
            }
            System::Chinese { units, large, formal, zeros, .. } => {
                chinese(v, &self.symbols, units, large, (*formal, *zeros))
            }
            System::Ethiopic => ethiopic(v),
            _ => return None,
        };
        let count = out.chars().count() + if minus { self.negative.0.chars().count() } else { 0 };
        if count < self.pad.0 {
            out = self.pad.1.repeat((self.pad.0 - count).min(200)) + &out;
        }
        if minus {
            out = match self.system {
                System::Chinese { minus, .. } => format!("{minus}{out}"),
                _ => format!("{}{out}{}", self.negative.0, self.negative.1),
            };
        }
        Some(out)
    }
}

fn chinese(
    v: u32,
    digits: &[Box<str>],
    units: &[&str; 4],
    large: &[&str; 3],
    (formal, has_zeros): (bool, bool),
) -> String {
    if v == 0 {
        return digits[0].to_string();
    }
    // The informal ones say "ten" and not "one ten", and Japanese as well as
    // Korean leave out zeros.
    let mut groups = Vec::new();
    let mut rest = v;
    while rest > 0 {
        groups.push(rest % 10_000);
        rest /= 10_000;
    }
    let (mut out, mut gap) = (String::new(), false);
    for (i, g) in groups.iter().enumerate().rev() {
        if *g == 0 {
            gap = !out.is_empty();
            continue;
        }
        for (power, unit) in units.iter().enumerate().rev() {
            let d = g / 10u32.pow(power as u32) % 10;
            if d == 0 {
                gap |= !out.is_empty();
                continue;
            }
            if std::mem::take(&mut gap) && has_zeros {
                out += &digits[0];
            }
            let is_first = out.is_empty();
            let is_short = d == 1 && power > 0 && !formal && (!has_zeros || power == 1 && is_first);
            if !is_short {
                out += &digits[d as usize];
            }
            out += unit;
        }
        gap = false;
        if i > 0 {
            out += large.get(i - 1).copied().unwrap_or_default();
        }
    }
    out
}

/// Pairs of digits from the right, with a sign for a hundred or ten thousand
/// between them.
fn ethiopic(v: u32) -> String {
    let one = |d: u32| char::from_u32(0x1368 + d).map(String::from).unwrap_or_default();
    let ten = |d: u32| char::from_u32(0x1371 + d).map(String::from).unwrap_or_default();
    if v == 1 {
        return one(1);
    }
    let mut groups = Vec::new();
    let mut rest = v;
    while rest > 0 {
        groups.push(rest % 100);
        rest /= 100;
    }
    let mut out = String::new();
    let top = groups.len() - 1;
    for (i, g) in groups.iter().enumerate().rev() {
        let is_silent = *g == 0 || *g == 1 && i == top || *g == 1 && i % 2 == 1;
        if !is_silent {
            out += &if g / 10 > 0 { ten(g / 10) } else { String::new() };
            out += &if g % 10 > 0 { one(g % 10) } else { String::new() };
        }
        if i % 2 == 1 && *g != 0 {
            out.push('\u{137B}');
        } else if i > 0 && i % 2 == 0 {
            out.push('\u{137C}');
        }
    }
    out
}

/// Ten digits, one after the other from this one on.
const DIGITS: [(&str, u32); 19] = [
    ("decimal", 0x30),
    ("arabic-indic", 0x660),
    ("bengali", 0x9E6),
    ("cambodian", 0x17E0),
    ("devanagari", 0x966),
    ("gujarati", 0xAE6),
    ("gurmukhi", 0xA66),
    ("kannada", 0xCE6),
    ("khmer", 0x17E0),
    ("lao", 0xED0),
    ("malayalam", 0xD66),
    ("mongolian", 0x1810),
    ("myanmar", 0x1040),
    ("oriya", 0xB66),
    ("persian", 0x6F0),
    ("tamil", 0xBE6),
    ("telugu", 0xC66),
    ("thai", 0xE50),
    ("tibetan", 0xF20),
];

const LETTERS: [(&str, &str); 7] = [
    ("lower-greek", "αβγδεζηθικλμνξοπρστυφχψω"),
    ("hiragana", "あいうえおかきくけこさしすせそたちつてとなにぬねのはひふへほまみむめもやゆよらりるれろわゐゑをん"),
    (
        "hiragana-iroha",
        "いろはにほへとちりぬるをわかよたれそつねならむうゐのおくやまけふこえてあさきゆめみしゑひもせす",
    ),
    ("katakana", "アイウエオカキクケコサシスセソタチツテトナニヌネノハヒフヘホマミムメモヤユヨラリルレロワヰヱヲン"),
    (
        "katakana-iroha",
        "イロハニホヘトチリヌルヲワカヨタレソツネナラムウヰノオクヤマケフコエテアサキユメミシヱヒモセス",
    ),
    ("lower-latin", "abcdefghijklmnopqrstuvwxyz"),
    ("upper-latin", "ABCDEFGHIJKLMNOPQRSTUVWXYZ"),
];

const ARMENIAN: &str = "9000Ք 8000Փ 7000Ւ 6000Ց 5000Ր 4000Տ 3000Վ 2000Ս 1000Ռ 900Ջ 800Պ 700Չ 600Ո 500Շ 400Ն 300Յ 200Մ 100Ճ 90Ղ 80Ձ 70Հ 60Կ 50Ծ 40Խ 30Լ 20Ի 10Ժ 9Թ 8Ը 7Է 6Զ 5Ե 4Դ 3Գ 2Բ 1Ա";
const GEORGIAN: &str = "10000ჵ 9000ჰ 8000ჯ 7000ჴ 6000ხ 5000ჭ 4000წ 3000ძ 2000ც 1000ჩ 900შ 800ყ 700ღ 600ქ 500ფ 400ჳ 300ტ 200ს 100რ 90ჟ 80პ 70ო 60ჲ 50ნ 40მ 30ლ 20კ 10ი 9თ 8ჱ 7ზ 6ვ 5ე 4დ 3გ 2ბ 1ა";
const HEBREW: &str = "10000י׳ 9000ט׳ 8000ח׳ 7000ז׳ 6000ו׳ 5000ה׳ 4000ד׳ 3000ג׳ 2000ב׳ 1000א׳ 400ת 300ש 200ר 100ק 90צ 80פ 70ע 60ס 50נ 40מ 30ל 20כ 19יט 18יח 17יז 16טז 15טו 10י 9ט 8ח 7ז 6ו 5ה 4ד 3ג 2ב 1א";
const ROMAN: &str = "1000M 900CM 500D 400CD 100C 90XC 50L 40XL 10X 9IX 5V 4IV 1I";

fn chars(s: &str) -> Vec<Box<str>> {
    s.chars().map(|c| c.to_string().into()).collect()
}

fn additive(table: &str, small: bool, most: i32) -> Numbering {
    let mut n = Numbering::new(System::Additive, Vec::new());
    for part in table.split(' ') {
        let end = part.find(|c: char| !c.is_ascii_digit()).unwrap_or(0);
        n.values.push(part[..end].parse().unwrap_or(1));
        n.symbols.push(if small { part[end..].to_lowercase() } else { part[end..].into() }.into());
    }
    n.range = Some(vec![(1, most)]);
    n
}

fn usual() -> &'static Custom {
    static ALL: OnceLock<Custom> = OnceLock::new();
    ALL.get_or_init(|| {
        let mut all: HashMap<&str, Numbering> = HashMap::new();
        for (name, first) in DIGITS {
            let symbols = (0..10).filter_map(|d| char::from_u32(first + d)).collect::<String>();
            all.insert(name, Numbering::new(System::Numeric, chars(&symbols)));
        }
        for (name, letters) in LETTERS {
            let mut n = Numbering::new(System::Alphabetic, chars(letters));
            if name.contains("gana") || name.contains("kana") {
                n.suffix = "、".into();
            }
            all.insert(name, n);
        }
        all.insert("lower-alpha", all["lower-latin"].clone());
        all.insert("upper-alpha", all["upper-latin"].clone());
        all.insert("decimal-leading-zero", Numbering { pad: (2, "0".into()), ..all["decimal"].clone() });
        all.insert(
            "cjk-decimal",
            Numbering {
                suffix: "、".into(),
                range: Some(vec![(0, i32::MAX)]),
                ..Numbering::new(System::Numeric, chars("〇一二三四五六七八九"))
            },
        );
        for (name, symbols) in
            [("cjk-earthly-branch", "子丑寅卯辰巳午未申酉戌亥"), ("cjk-heavenly-stem", "甲乙丙丁戊己庚辛壬癸")]
        {
            let n = Numbering::new(System::Fixed(1), chars(symbols));
            all.insert(name, Numbering { suffix: "、".into(), fallback: "cjk-decimal".into(), ..n });
        }
        for (name, table, small, most) in [
            ("armenian", ARMENIAN, false, 9999),
            ("upper-armenian", ARMENIAN, false, 9999),
            ("lower-armenian", ARMENIAN, true, 9999),
            ("georgian", GEORGIAN, false, 19_999),
            ("hebrew", HEBREW, false, 10_999),
            ("upper-roman", ROMAN, false, 3999),
            ("lower-roman", ROMAN, true, 3999),
        ] {
            all.insert(name, additive(table, small, most));
        }
        for (name, sign) in
            [("disc", "•"), ("circle", "◦"), ("square", "▪"), ("disclosure-open", "▾"), ("disclosure-closed", "▸")]
        {
            all.insert(name, Numbering { suffix: " ".into(), ..Numbering::new(System::Cyclic, chars(sign)) });
        }
        let ethiopic = Numbering::new(System::Ethiopic, Vec::new());
        all.insert("ethiopic-numeric", Numbering { suffix: "/ ".into(), ..ethiopic });
        const JAPANESE: ([&str; 4], [&str; 3]) = (["", "十", "百", "千"], ["万", "億", "兆"]);
        const SIMPLE: ([&str; 4], [&str; 3]) = (["", "十", "百", "千"], ["万", "亿", "兆"]);
        const OLD: ([&str; 4], [&str; 3]) = (["", "十", "百", "千"], ["萬", "億", "兆"]);
        const FORMAL: ([&str; 4], [&str; 3]) = (["", "拾", "佰", "仟"], ["萬", "億", "兆"]);
        for (name, digits, (units, large), formal, minus, suffix) in [
            ("japanese-informal", "〇一二三四五六七八九", JAPANESE, false, "マイナス", "、"),
            (
                "japanese-formal",
                "零壱弐参四伍六七八九",
                (["", "拾", "百", "阡"], ["萬", "億", "兆"]),
                true,
                "マイナス",
                "、",
            ),
            (
                "korean-hangul-formal",
                "영일이삼사오육칠팔구",
                (["", "십", "백", "천"], ["만", "억", "조"]),
                true,
                "마이너스 ",
                ", ",
            ),
            ("korean-hanja-informal", "零一二三四五六七八九", OLD, false, "마이너스 ", ", "),
            (
                "korean-hanja-formal",
                "零壹貳參四五六七八九",
                (["", "拾", "百", "仟"], ["萬", "億", "兆"]),
                true,
                "마이너스 ",
                ", ",
            ),
            ("simp-chinese-informal", "零一二三四五六七八九", SIMPLE, false, "负", "、"),
            ("simp-chinese-formal", "零壹贰叁肆伍陆柒捌玖", (FORMAL.0, SIMPLE.1), true, "负", "、"),
            ("trad-chinese-informal", "零一二三四五六七八九", OLD, false, "負", "、"),
            ("trad-chinese-formal", "零壹貳參肆伍陸柒捌玖", FORMAL, true, "負", "、"),
            ("cjk-ideographic", "零一二三四五六七八九", OLD, false, "負", "、"),
        ] {
            let zeros = name.contains("chinese") || name.starts_with("cjk");
            let system = System::Chinese { units, large, formal, zeros, minus };
            let n = Numbering::new(system, chars(digits));
            let range = Some(vec![(-9999, 9999)]);
            all.insert(name, Numbering { suffix: suffix.into(), range, fallback: "cjk-decimal".into(), ..n });
        }
        all.into_iter().map(|(k, v)| (k.into(), Arc::new(v))).collect()
    })
}

fn find<'c>(custom: &'c Custom, name: &str) -> Option<&'c Arc<Numbering>> {
    custom.get(name).or_else(|| usual().get(name))
}

/// Number `n` in the way with this name, and what stands around it in a list.
pub fn format(custom: &Custom, name: &str, n: i32) -> (Box<str>, String, Box<str>) {
    let plain = || (Box::<str>::default(), n.to_string(), Box::<str>::from(". "));
    let Some(first) = find(custom, name) else { return plain() };
    let (mut at, mut tries) = (first, 0);
    let text = loop {
        if let Some(t) = at.bare(n) {
            break t;
        }
        tries += 1;
        match find(custom, &at.fallback) {
            Some(next) if tries < 10 => at = next,
            _ => break n.to_string(),
        }
    };
    (first.prefix.clone(), text, first.suffix.clone())
}

fn symbol(c: &Cv) -> Option<Box<str>> {
    match c {
        Cv::Str(s) => Some(s.as_str().into()),
        c => c.ident().map(Into::into),
    }
}

/// The inside of an `@counter-style`. `known` has those before it.
pub fn parse(name: &str, body: &str, known: &Custom) -> Option<Numbering> {
    if matches!(name.to_ascii_lowercase().as_str(), "none" | "decimal" | "disc" | "inherit" | "initial" | "unset") {
        return None;
    }
    let mut parts: Vec<(String, Vec<Cv>)> = Vec::new();
    for d in body.split(';') {
        if let Some((k, v)) = d.split_once(':') {
            parts.push((k.trim().to_ascii_lowercase(), parse_values(v.trim())));
        }
    }
    let of = |k: &str| parts.iter().rev().find(|p| p.0 == k).map(|p| words(&p.1));
    let system = of("system");
    let first = |i: usize| system.as_ref().and_then(|w| w.get(i)?.ident().map(str::to_ascii_lowercase));
    let mut out = match first(0).as_deref() {
        Some("extends") => (**find(known, &first(1)?)?).clone(),
        k => {
            let kind = match k {
                None | Some("symbolic") => System::Symbolic,
                Some("cyclic") => System::Cyclic,
                Some("fixed") => {
                    let from = system.as_ref().and_then(|w| number(w.get(1)?));
                    System::Fixed(from.map_or(1, |n| n as i32))
                }
                Some("alphabetic") => System::Alphabetic,
                Some("numeric") => System::Numeric,
                Some("additive") => System::Additive,
                _ => return None,
            };
            let mut n = Numbering::new(kind, Vec::new());
            if n.system == System::Additive {
                for pair in of("additive-symbols")?.split(|c| **c == Cv::Comma) {
                    let [a, b] = pair else { return None };
                    let (value, sign) = number(a).map(|v| (v, b)).or_else(|| Some((number(b)?, a)))?;
                    n.values.push(value.max(0.0) as i32);
                    n.symbols.push(symbol(sign)?);
                }
                if !n.values.is_sorted_by(|a, b| a > b) {
                    return None;
                }
            } else {
                n.symbols = of("symbols")?.into_iter().map(symbol).collect::<Option<_>>()?;
            }
            let least = if matches!(n.system, System::Alphabetic | System::Numeric) { 2 } else { 1 };
            if n.symbols.len() < least {
                return None;
            }
            n
        }
    };
    if let Some(s) = of("prefix").and_then(|w| symbol(w.first()?)) {
        out.prefix = s;
    }
    if let Some(s) = of("suffix").and_then(|w| symbol(w.first()?)) {
        out.suffix = s;
    }
    if let Some(w) = of("negative") {
        let get = |i: usize| w.get(i).and_then(|c| symbol(c)).unwrap_or_default();
        out.negative = (get(0), get(1));
    }
    if let Some(w) = of("pad") {
        let n = w.iter().find_map(|c| number(c)).unwrap_or(0.0).clamp(0.0, 200.0);
        out.pad = (n as usize, w.iter().find_map(|c| symbol(c)).unwrap_or_default());
    }
    if let Some(s) = of("fallback").and_then(|w| symbol(w.first()?)) {
        out.fallback = s;
    }
    if let Some(w) = of("range") {
        let end = |c: &Cv, infinite: i32| if c.is("infinite") { Some(infinite) } else { number(c).map(|n| n as i32) };
        let one = |p: &[&Cv]| match p {
            [a, b] => Some((end(a, i32::MIN)?, end(b, i32::MAX)?)),
            _ => None,
        };
        out.range = w.split(|c| **c == Cv::Comma).map(one).collect();
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_ways() {
        let none = Custom::new();
        let f = |name: &str, n: i32| {
            let (a, t, b) = format(&none, name, n);
            format!("{a}{t}{b}")
        };
        for (name, n, want) in [
            ("decimal-leading-zero", 5, "05. "),
            ("lower-greek", 25, "αα. "),
            ("armenian", 1987, "ՌՋՁԷ. "),
            ("hebrew", 16, "טז. "),
            ("hebrew", 115, "קטו. "),
            ("georgian", 11, "ია. "),
            ("arabic-indic", -10, "-١٠. "),
            ("cjk-decimal", 105, "一〇五、"),
            ("simp-chinese-informal", 11, "十一、"),
            ("simp-chinese-informal", 105, "一百零五、"),
            ("simp-chinese-formal", 110, "壹佰壹拾、"),
            ("trad-chinese-informal", 6001, "六千零一、"),
            ("cjk-ideographic", 105, "一百零五、"),
            ("korean-hanja-informal", 105, "百五, "),
            ("japanese-informal", 111, "百十一、"),
            ("japanese-formal", 1010, "壱阡壱拾、"),
            ("korean-hangul-formal", 21, "이십일, "),
            ("ethiopic-numeric", 100, "፻/ "),
            ("ethiopic-numeric", 2024, "፳፻፳፬/ "),
            ("cjk-heavenly-stem", 11, "一一、"),
            ("upper-roman", 4000, "4000. "),
            ("nobody", 7, "7. "),
        ] {
            assert_eq!(f(name, n), want, "{name} {n}");
        }
    }

    #[test]
    fn rules_of_pages() {
        let mut all = Custom::new();
        for (name, body) in [
            ("thumbs", "system: cyclic; symbols: '👍' '👎'; suffix: ' '"),
            ("abc", "system: fixed 3; symbols: a b; prefix: '('; suffix: ')'; fallback: upper-roman"),
            ("dice", "system: additive; additive-symbols: 6 '⚅', 5 '⚄', 1 '⚀'; pad: 3 '·'"),
            ("mine", "system: extends dice; suffix: ':'; range: 1 6, 9 infinite"),
            ("stars", "symbols: '*'"),
        ] {
            let n = parse(name, body, &all).expect(name);
            all.insert(name.into(), Arc::new(n));
        }
        let f = |name: &str, n: i32| {
            let (a, t, b) = format(&all, name, n);
            format!("{a}{t}{b}")
        };
        assert_eq!((f("thumbs", 4), f("abc", 4), f("abc", 9)), ("👎 ".into(), "(b)".into(), "(IX)".into()));
        assert_eq!((f("dice", 11), f("mine", 7), f("mine", 9)), ("·⚅⚄. ".into(), "7:".into(), "⚅⚀⚀⚀:".into()));
        assert_eq!((f("stars", 3), f("stars", 100_000)), ("***. ".into(), "100000. ".into()));
        for bad in
            ["system: numeric; symbols: a", "system: x; symbols: a", "system: additive; additive-symbols: 1 a, 2 b", ""]
        {
            assert!(parse("bad", bad, &all).is_none(), "{bad}");
        }
        assert!(parse("decimal", "symbols: a", &all).is_none());
    }
}
