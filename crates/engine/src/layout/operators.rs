//! How much room the signs in a formula want, and which of them grow, as the
//! standard has it (MathML Core, the operator dictionary).

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    Prefix,
    Infix,
    Postfix,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Manner {
    /// Room before and after it, as parts of the font size.
    pub left: f32,
    pub right: f32,
    pub stretchy: bool,
    pub symmetric: bool,
    pub large: bool,
    /// What belongs above and below stands beside it in a line of text.
    pub movable: bool,
}

type Ranges = &'static [(u32, u32)];

const ARROWS: Ranges = &[
    (0x2190, 0x2195),
    (0x219A, 0x21AE),
    (0x21B0, 0x21B5),
    (0x21B9, 0x21B9),
    (0x21BC, 0x21D5),
    (0x21DA, 0x21F0),
    (0x21F3, 0x21FF),
    (0x2794, 0x2794),
    (0x2799, 0x2799),
    (0x279B, 0x27A1),
    (0x27A5, 0x27A6),
    (0x27A8, 0x27AF),
    (0x27B1, 0x27B1),
    (0x27B3, 0x27B3),
    (0x27B5, 0x27B5),
    (0x27B8, 0x27B8),
    (0x27BA, 0x27BE),
    (0x27F0, 0x27F1),
    (0x27F4, 0x27FF),
    (0x2900, 0x2920),
    (0x2934, 0x2937),
    (0x2942, 0x2975),
    (0x297C, 0x297F),
    (0x2B04, 0x2B07),
    (0x2B0C, 0x2B11),
    (0x2B30, 0x2B3E),
    (0x2B40, 0x2B4C),
    (0x2B60, 0x2B65),
    (0x2B6A, 0x2B6D),
    (0x2B70, 0x2B73),
    (0x2B7A, 0x2B7D),
    (0x2B80, 0x2B87),
    (0x2B95, 0x2B95),
    (0x2BA0, 0x2BAF),
    (0x2BB8, 0x2BB8),
];

const SUMS: Ranges = &[
    (0x2B, 0x2B),
    (0x2D, 0x2D),
    (0x2F, 0x2F),
    (0xB1, 0xB1),
    (0xF7, 0xF7),
    (0x0322, 0x0322),
    (0x2044, 0x2044),
    (0x2212, 0x2216),
    (0x2227, 0x222A),
    (0x2236, 0x2236),
    (0x2238, 0x2238),
    (0x228C, 0x228E),
    (0x2293, 0x2296),
    (0x2298, 0x2298),
    (0x229D, 0x229F),
    (0x22BB, 0x22BD),
    (0x22CE, 0x22CF),
    (0x22D2, 0x22D3),
    (0x2795, 0x2797),
    (0x29B8, 0x29B8),
    (0x29BC, 0x29BC),
    (0x29C4, 0x29C5),
    (0x29F5, 0x29FB),
    (0x2A1F, 0x2A2E),
    (0x2A38, 0x2A3A),
    (0x2A3E, 0x2A3E),
    (0x2A40, 0x2A4F),
    (0x2A51, 0x2A63),
    (0x2ADB, 0x2ADB),
    (0x2AF6, 0x2AF6),
    (0x2AFB, 0x2AFB),
    (0x2AFD, 0x2AFD),
];

const PRODUCTS: Ranges = &[
    (0x25, 0x25),
    (0x2A, 0x2A),
    (0x2E, 0x2E),
    (0x3F, 0x40),
    (0x5E, 0x5E),
    (0xB7, 0xB7),
    (0xD7, 0xD7),
    (0x0323, 0x0323),
    (0x032E, 0x032E),
    (0x2022, 0x2022),
    (0x2043, 0x2043),
    (0x2217, 0x2219),
    (0x2240, 0x2240),
    (0x2297, 0x2297),
    (0x2299, 0x229B),
    (0x22A0, 0x22A1),
    (0x22BA, 0x22BA),
    (0x22C4, 0x22C7),
    (0x22C9, 0x22CC),
    (0x2305, 0x2306),
    (0x27CB, 0x27CB),
    (0x27CD, 0x27CD),
    (0x29C6, 0x29C8),
    (0x29D4, 0x29D7),
    (0x29E2, 0x29E2),
    (0x2A1D, 0x2A1E),
    (0x2A2F, 0x2A37),
    (0x2A3B, 0x2A3D),
    (0x2A3F, 0x2A3F),
    (0x2A50, 0x2A50),
    (0x2A64, 0x2A65),
    (0x2ADC, 0x2ADD),
    (0x2AFE, 0x2AFE),
];

const NOTHING: Ranges = &[(0x5C, 0x5C), (0x5F, 0x5F), (0x2061, 0x2064), (0x2206, 0x2206)];
const COMMAS: Ranges = &[(0x2C, 0x2C), (0x3A, 0x3B)];

const SIGNS: Ranges = &[
    (0x21, 0x21),
    (0x2B, 0x2B),
    (0x2D, 0x2D),
    (0xAC, 0xAC),
    (0xB1, 0xB1),
    (0x0331, 0x0331),
    (0x2018, 0x2018),
    (0x201C, 0x201C),
    (0x2200, 0x2201),
    (0x2203, 0x2204),
    (0x2207, 0x2207),
    (0x2212, 0x2213),
    (0x221F, 0x2222),
    (0x2234, 0x2235),
    (0x223C, 0x223C),
    (0x22BE, 0x22BF),
    (0x2310, 0x2310),
    (0x2319, 0x2319),
    (0x2795, 0x2796),
    (0x27C0, 0x27C0),
    (0x299B, 0x29AF),
    (0x2AEC, 0x2AED),
];

const MARKS: Ranges = &[
    (0x21, 0x22),
    (0x25, 0x27),
    (0x60, 0x60),
    (0xA8, 0xA8),
    (0xB0, 0xB0),
    (0xB2, 0xB4),
    (0xB8, 0xB9),
    (0x02CA, 0x02CB),
    (0x02D8, 0x02DA),
    (0x02DD, 0x02DD),
    (0x0311, 0x0311),
    (0x0320, 0x0320),
    (0x0325, 0x0325),
    (0x0327, 0x0327),
    (0x0331, 0x0331),
    (0x2019, 0x201B),
    (0x201D, 0x201F),
    (0x2032, 0x2037),
    (0x2057, 0x2057),
    (0x20DB, 0x20DC),
    (0x23CD, 0x23CD),
];

const OPENING: Ranges = &[
    (0x28, 0x28),
    (0x5B, 0x5B),
    (0x7B, 0x7C),
    (0x2016, 0x2016),
    (0x2308, 0x2308),
    (0x230A, 0x230A),
    (0x2329, 0x2329),
    (0x2772, 0x2772),
];

const CLOSING: Ranges = &[
    (0x29, 0x29),
    (0x5D, 0x5D),
    (0x7C, 0x7D),
    (0x2016, 0x2016),
    (0x2309, 0x2309),
    (0x230B, 0x230B),
    (0x232A, 0x232A),
    (0x2773, 0x2773),
];

const INTEGRALS: Ranges = &[(0x222B, 0x2233), (0x2A0B, 0x2A1C)];

const ACCENTS: Ranges = &[
    (0x5E, 0x5F),
    (0x7E, 0x7E),
    (0xAF, 0xAF),
    (0x02C6, 0x02C7),
    (0x02C9, 0x02C9),
    (0x02CD, 0x02CD),
    (0x02DC, 0x02DC),
    (0x02F7, 0x02F7),
    (0x0302, 0x0302),
    (0x203E, 0x203E),
    (0x2322, 0x2323),
    (0x23B4, 0x23B5),
    (0x23DC, 0x23E1),
    (0x1_EEF0, 0x1_EEF1),
];

const LARGE: Ranges =
    &[(0x220F, 0x2211), (0x22C0, 0x22C3), (0x2A00, 0x2A0A), (0x2A1D, 0x2A1E), (0x2AFC, 0x2AFC), (0x2AFF, 0x2AFF)];

const LETTERS: Ranges = &[(0x2145, 0x2146), (0x2202, 0x2202), (0x221A, 0x221C)];

/// Those that come in pairs, one after the other.
fn is_bracket(c: u32, closing: bool) -> bool {
    let pairs = [(0x27E6, 0x27EF), (0x2983, 0x2998), (0x29D8, 0x29DB), (0x29FC, 0x29FD)];
    if matches!(c, 0x2980 | 0x2999) {
        return true;
    }
    pairs.iter().any(|(a, b)| (*a..=*b).contains(&c) && ((c - a) % 2 == 1) == closing)
}

fn has(r: Ranges, c: u32) -> bool {
    r.iter().any(|(a, b)| (*a..=*b).contains(&c))
}

const USUAL: Manner =
    Manner { left: 5.0 / 18.0, right: 5.0 / 18.0, stretchy: false, symmetric: false, large: false, movable: false };

fn room(left: f32, right: f32) -> Manner {
    Manner { left: left / 18.0, right: right / 18.0, ..USUAL }
}

fn find(text: &str, form: Form) -> Option<Manner> {
    let mut all = text.chars();
    let c = match (all.next(), all.next(), all.next()) {
        (Some(c), None, _) => c as u32,
        // A sign that is crossed out is like the same without that.
        (Some(c), Some('\u{338}' | '\u{20D2}'), None) => c as u32,
        (Some(_), Some(_), None) => return pair(text, form),
        _ => return None,
    };
    let grows = |m: Manner| Manner { stretchy: true, ..m };
    let even = |m: Manner| Manner { symmetric: true, ..m };
    Some(match form {
        Form::Infix if c == 0x7C || c == 0x7E => USUAL,
        Form::Infix if has(ARROWS, c) => grows(USUAL),
        Form::Infix if has(SUMS, c) => room(4.0, 4.0),
        Form::Infix if has(PRODUCTS, c) => room(3.0, 3.0),
        Form::Infix if has(NOTHING, c) => room(0.0, 0.0),
        Form::Infix if has(COMMAS, c) => room(0.0, 3.0),
        Form::Prefix if has(OPENING, c) || is_bracket(c, false) => grows(even(room(0.0, 0.0))),
        Form::Prefix if has(INTEGRALS, c) => Manner { large: true, ..even(room(3.0, 3.0)) },
        Form::Prefix if has(LARGE, c) => Manner { large: true, movable: true, ..even(room(3.0, 3.0)) },
        Form::Prefix if has(SIGNS, c) => room(0.0, 0.0),
        Form::Prefix if has(LETTERS, c) => room(3.0, 0.0),
        Form::Postfix if has(CLOSING, c) || is_bracket(c, true) => grows(even(room(0.0, 0.0))),
        Form::Postfix if has(ACCENTS, c) => grows(room(0.0, 0.0)),
        Form::Postfix if has(MARKS, c) => room(0.0, 0.0),
        _ => return None,
    })
}

/// Signs of two letters.
fn pair(text: &str, form: Form) -> Option<Manner> {
    Some(match (form, text) {
        (Form::Infix, "&&") => room(4.0, 4.0),
        (Form::Infix, "**" | "<>") => room(3.0, 3.0),
        (Form::Prefix, "||") => Manner { stretchy: true, symmetric: true, ..room(0.0, 0.0) },
        (Form::Postfix, "||") => Manner { stretchy: true, symmetric: true, ..room(0.0, 0.0) },
        (Form::Postfix, "!!" | "++" | "--") => room(0.0, 0.0),
        (Form::Prefix, "++" | "--") => room(0.0, 0.0),
        _ => return None,
    })
}

/// `said`: the page itself has said which form it is.
pub fn manner(text: &str, form: Form, said: bool) -> Manner {
    let found = find(text, form);
    if said {
        return found.unwrap_or(USUAL);
    }
    let others = || [Form::Infix, Form::Postfix, Form::Prefix].into_iter().find_map(|f| find(text, f));
    found.or_else(others).unwrap_or(USUAL)
}

/// Whether it grows sideways instead of upwards.
pub fn lies(text: &str) -> bool {
    let Some(c) = text.chars().next().map(|c| c as u32) else { return false };
    has(ACCENTS, c)
        || matches!(c, 0x3D | 0x2190 | 0x2192 | 0x2194 | 0x2198..=0x21FF | 0x23DC..=0x23E1 | 0x27F5..=0x27FF)
            && !matches!(c, 0x2191 | 0x2193 | 0x2195 | 0x21A5 | 0x21A7 | 0x21A8 | 0x21BE..=0x21BF | 0x21C2..=0x21C3
                | 0x21C5 | 0x21C8 | 0x21CA | 0x21D1 | 0x21D3 | 0x21D5 | 0x21DE..=0x21DF | 0x21E1 | 0x21E3 | 0x21EA..=0x21F3)
}
