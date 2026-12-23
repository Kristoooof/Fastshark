use super::color::{self, Color};
use super::property::*;
use super::selector::parse_list;
use super::sheet::*;
use super::syntax::parse_values;
use super::values::*;
use crate::html;

fn color(s: &str) -> u32 {
    color::parse(&parse_values(s)[0]).expect("valid").expect("not currentcolor").0
}

#[test]
fn colors() {
    assert_eq!(color("#f80"), 0xFFFF8800);
    assert_eq!(color("#11223380"), 0x80112233);
    assert_eq!(color("rgb(255 0 0 / 50%)"), 0x80FF0000);
    assert_eq!(color("rgba(1,2,3,1)"), 0xFF010203);
    assert_eq!(color("hsl(120, 100%, 25%)"), 0xFF008000);
    assert_eq!(color("RebeccaPurple"), 0xFF663399);
    assert_eq!(color("oklch(0.628 0.2577 29.23)"), 0xFFFF0000);
    assert_eq!(Color::BLACK.mix(Color::TRANSPARENT, 0.5), Color(0x8000_0000));
}

#[test]
fn calc() {
    let u = UnitContext { em: 10.0, rem: 16.0, vw: 1000.0, vh: 500.0 };
    let get = |s: &str| length(&parse_values(s)[0]).map(|c| c.compute(&u));
    assert_eq!(get("calc(100% - 2 * 1em)"), Some(Lp::Linear { px: -20.0, pct: 100.0 }));
    assert_eq!(get("calc((10px + 5px) / 3)"), Some(Lp::px(5.0)));
    assert_eq!(get("min(100%, 600px)").map(|l| (l.resolve(400.0), l.resolve(900.0))), Some((400.0, 600.0)));
    assert_eq!(get("clamp(1rem, 5vw, 3rem)"), Some(Lp::px(48.0)));
    assert_eq!(get("5"), None);
    assert_eq!(get("calc(1px / 0)"), None);
}

#[test]
fn shorthands() {
    let m = parse_declaration("margin", "1px auto 2px");
    assert_eq!(m.len(), 4);
    assert_eq!(m[3], Property::Margin(3, Size::Auto));
    let f = parse_declaration("font", "italic bold 12px/1.5 \"My Font\", sans-serif");
    assert_eq!(f[0], Property::FontFamily("my font,sans-serif".into()));
    assert_eq!(f[4], Property::LineHeight(LineHeightValue::Factor(1.5)));
    assert_eq!(parse_declaration("flex", "1")[2], Property::Basis(Size::Len(Calc::Pct(0.0))));
    assert_eq!(parse_declaration("flex", "none")[..2], [Property::Grow(0.0), Property::Shrink(0.0)]);
    assert!(parse_declaration("width", "10").is_empty());
    assert_eq!(parse_declaration("border-top-left-radius", "4px"), [Property::Radius(0, Calc::Px(4.0))]);
    assert_eq!(parse_declaration("border-inline-start-width", "2px"), [Property::BorderWidth(3, Calc::Px(2.0))]);
    assert_eq!(parse_declaration("border-block", "1px solid red").len(), 6);
}

#[test]
fn selectors() {
    let doc = html::parse(
        "<div id=a class='x y'><p>1</p><p class=z data-k='foo bar'>2</p><span>3</span><p>4</p></div><a href=#>l</a>",
    );
    let hits = |s: &str| {
        let l = parse_list(s).unwrap_or_else(|| panic!("{s} does not parse"));
        doc.descendants(crate::dom::Document::ROOT)
            .filter(|n| doc.is_element(*n) && l.iter().any(|s| s.pseudo.is_none() && s.matches(&doc, *n)))
            .map(|n| doc.text_content(n))
            .collect::<Vec<_>>()
            .join("|")
    };
    assert_eq!(hits("#a > p"), "1|2|4");
    assert_eq!(hits(".x.y .z"), "2");
    assert_eq!(hits("p + p"), "2");
    assert_eq!(hits("p ~ p"), "2|4");
    assert_eq!(hits("body div p:last-of-type"), "4");
    assert_eq!(hits("p:nth-child(2n+1)"), "1");
    assert_eq!(hits("p:nth-child(even)"), "2|4");
    assert_eq!(hits("p:not(.z, :first-child)"), "4");
    assert_eq!(hits("[data-k~=bar]"), "2");
    assert_eq!(hits("[data-k^='foo b' i]"), "2");
    assert_eq!(hits(":is(span, a)"), "3|l");
    assert_eq!(hits("div:has(> span)"), "1234");
    assert_eq!(hits("a:link"), "l");
    assert_eq!(hits("p:hover"), "");
    assert!(parse_list("p >").is_none());
    assert!(parse_list("p, , a").is_none());
    assert!(parse_list("a, ::no-such-thing").is_none());
    assert_eq!(hits("a, ::backdrop, ::-webkit-scrollbar"), "l");
    let spec = |s: &str| parse_list(s).expect("valid")[0].specificity;
    assert!(spec("#a") > spec(".a.b.c") && spec(".a") > spec("div p a"));
    assert_eq!(spec(":where(#a)"), 0);
}

#[test]
fn media_and_at_rules() {
    let v = Viewport { width: 800.0, height: 600.0 };
    let m = |s: &str| MediaQuery::parse(s).matches(v);
    assert!(m("screen and (min-width: 50em)"));
    assert!(!m("(max-width: 600px)"));
    assert!(m("(max-width: 600px), (orientation: landscape)"));
    assert!(m("(400px <= width < 900px)"));
    assert!(!m("print"));
    assert!(m("not print"));
    assert!(!m("(prefers-color-scheme: dark)"));

    let s = Stylesheet::parse(
        "@import url(a.css);/* } */ @media (min-width:900px){p{color:red}} a{color:blue !important;content:'}'}
         @supports (display:flex){b{display:flex}} @supports not (display:flex){i{display:flex}}
         @font-face{font-family:x} @layer base{u{color:red}} broken{{}} em{color:red}",
    );
    assert_eq!(s.imports.len(), 1);
    let applied = s.rules.iter().filter(|r| s.applies(r, v)).count();
    assert_eq!((s.rules.len(), applied), (5, 4));
    assert!(s.rules[1].has_important);
    assert_eq!(s.rules[3].layer, 0);
}

#[test]
fn hostile_css_does_not_panic() {
    for s in [
        "a{",
        "}",
        "@",
        "@media",
        "a{b:c",
        "a{color:#ű}",
        "\\",
        "a{width:calc(((",
        "'",
        "/*",
        ":::{}",
        "@layer;",
        "a{b:'\\",
    ] {
        Stylesheet::parse(s);
    }
    Stylesheet::parse(&"a{width:".chars().chain("(".repeat(100_000).chars()).collect::<String>());
    Stylesheet::parse(&"@media all{".repeat(10_000));
    parse_list(&":not(".repeat(10_000));
}
