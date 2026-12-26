use super::color::{self, Color};
use super::property::*;
use super::selector::parse_list;
use super::sheet::*;
use super::syntax::parse_values;
use super::values::*;
use crate::html;
use crate::state::State;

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
    let u = UnitContext::new(10.0, 16.0, 1000.0, 500.0);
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
    assert_eq!(f[6], Property::LineHeight(LineHeightValue::Factor(1.5)));
    assert_eq!(parse_declaration("flex", "1")[2], Property::Basis(Size::Len(Calc::Pct(0.0))));
    assert_eq!(parse_declaration("flex", "none")[..2], [Property::Grow(0.0), Property::Shrink(0.0)]);
    assert!(parse_declaration("width", "10").is_empty());
    assert_eq!(parse_declaration("border-top-left-radius", "4px"), [Property::Radius(0, Calc::Px(4.0))]);
    assert_eq!(
        parse_declaration("border-inline-start-width", "2px"),
        [Property::Flow(Box::new(Property::BorderWidth(3, Calc::Px(2.0))))]
    );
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
            .filter(|n| {
                doc.is_element(*n) && l.iter().any(|s| s.pseudo.is_none() && s.matches(&doc, *n, &State::default()))
            })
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
    let p = doc.find("p").expect("p");
    let mut state = State::default();
    state.hover = doc.first_child(p);
    let one = |s: &str| parse_list(s).expect("valid").remove(0);
    assert!(one("div:hover > p:hover").matches(&doc, p, &state) && !one("p.z:hover").matches(&doc, p, &state));
    assert!(one("p:hover b").reacts_to(&doc, p) && !one("a:hover").reacts_to(&doc, p) && !one("p").is_dynamic());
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
    for yes in [
        "(color)",
        "(color: 8)",
        "(min-color: 1)",
        "(monochrome: 0)",
        "(grid: 0)",
        "(color-gamut: srgb)",
        "(dynamic-range: standard)",
        "(display-mode: browser)",
        "(update: fast)",
        "(overflow-block: scroll)",
        "(forced-colors: none)",
        "(prefers-reduced-motion: no-preference)",
        "(prefers-contrast: no-preference)",
        "(aspect-ratio: 4/3)",
        "(aspect-ratio: 8 / 6)",
        "(min-aspect-ratio: 1/1)",
        "(aspect-ratio > 1)",
        "(1 < aspect-ratio <= 4/3)",
        "(resolution: 1dppx)",
        "(min-resolution: 96dpi)",
        "(resolution >= 1x)",
        "(-webkit-min-device-pixel-ratio: 1)",
        "(-webkit-device-pixel-ratio: 1)",
        "(width = 800px)",
        "(width: 800px)",
        "(height > 500px) and (height < 601px)",
        "not (monochrome)",
    ] {
        assert!(m(yes), "{yes}");
    }
    for no in [
        "(prefers-reduced-motion)",
        "(prefers-reduced-motion: reduce)",
        "(monochrome)",
        "(grid)",
        "(color-gamut: p3)",
        "(display-mode: standalone)",
        "(max-aspect-ratio: 1/1)",
        "(min-resolution: 1.5dppx)",
        "(-webkit-min-device-pixel-ratio: 1.25)",
        "(width < 800px)",
        "(width = 801px)",
        "(min-color: 9)",
        "(min-hover: hover)",
        "(min-width)",
        "(nonsense: 1)",
    ] {
        assert!(!m(no), "{no}");
    }

    let s = Stylesheet::parse(
        "@import url(a.css);/* } */ @media (min-width:900px){p{color:red}} a{color:blue !important;content:'}'}
         @supports (display:flex){b{display:flex}} @supports not (display:flex){i{display:flex}}
         @font-face{font-family:x} @layer base{u{color:red}} broken{{}} em{color:red}",
        None,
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
        Stylesheet::parse(s, None);
    }
    Stylesheet::parse(&"a{width:".chars().chain("(".repeat(100_000).chars()).collect::<String>(), None);
    Stylesheet::parse(&"@media all{".repeat(10_000), None);
    parse_list(&":not(".repeat(10_000));
}

#[test]
fn backgrounds() {
    use super::background::*;
    let layers = |css: &str| {
        let u = UnitContext::new(10.0, 16.0, 1000.0, 500.0);
        let mut l = Layers::default();
        for p in super::sheet::parse_declarations(css) {
            if let Property::Layers { part, .. } = &p.property {
                l.apply(part, &u);
            }
        }
        l
    };
    let l =
        layers("background: url(a.png) no-repeat right 10px center / 20px auto, linear-gradient(red, blue 50px) #fff");
    assert_eq!(l.images[0], Image::Url("a.png".into()));
    assert_eq!(l.position(0), (Lp::Linear { px: -10.0, pct: 100.0 }, Lp::Linear { px: 0.0, pct: 50.0 }));
    assert_eq!(l.size(0), Size::Length(Some(Lp::px(20.0)), None));
    assert_eq!((l.repeat(0), l.repeat(1)), ((false, false), (true, true)));
    let Image::Gradient(g) = &l.images[1] else { panic!("gradient") };
    assert_eq!((&g.shape, g.stops[1].1.clone()), (&Shape::Angle(180.0), Some(Lp::px(50.0))));
    let l = layers("background-image: radial-gradient(circle at top left, red, blue); background-size: cover");
    assert_eq!(l.size(0), Size::Cover);
    assert!(matches!(&l.images[0], Image::Gradient(g) if matches!(&g.shape, Shape::Radial { circle: true, .. })));
}

#[test]
fn font_faces() {
    let base = url::Url::parse("https://a.com/css/x.css").expect("url");
    let s = Stylesheet::parse(
        "@font-face{font-family:'My Font';font-weight:100 900;font-style:italic;unicode-range:U+0-FF,U+4??;
         src:url(a.woff) format('woff'),url(../f/a.woff2) format('woff2'),url(x.svg) format('svg')}
         p{background:url(i.png)}",
        Some(&base),
    );
    let f = &s.fonts[0];
    assert_eq!((&*f.family, f.cut.weight, f.cut.italic), ("my font", (100, 900), true));
    assert_eq!(f.sources, ["https://a.com/f/a.woff2", "https://a.com/css/a.woff"]);
    assert_eq!(f.ranges, [(0, 0xFF), (0x400, 0x4FF)]);
    assert!(format!("{:?}", s.rules[0].declarations).contains("https://a.com/css/i.png"));
}

#[test]
fn lengths_with_functions() {
    use super::values::length;
    let u = UnitContext::new(10.0, 16.0, 1000.0, 500.0);
    let of = |s: &str| length(super::syntax::parse_values(s).first()?).map(|c| c.compute(&u).resolve(90.0));
    assert_eq!(of("round(up, 101px, 25px)"), Some(125.0));
    assert_eq!(of("round(100%, 20px)"), Some(100.0));
    assert_eq!(of("round(down, 5em, 20px)"), Some(40.0));
    assert_eq!(of("round(to-zero, -35px, 20px)"), Some(-20.0));
    assert_eq!(of("round(up, 5px, 0px)"), Some(5.0));
    assert_eq!(of("env(safe-area-inset-top, 20px)"), Some(0.0));
    assert_eq!(of("calc(env(nothing, 7px) + 1px)"), Some(8.0));
    for bad in ["env(nothing)", "round()", "round(up)", "round(sideways, 1px, 2px)", "env()", "env(,)"] {
        assert_eq!(of(bad), None, "{bad}");
    }
}

#[test]
fn border_images() {
    use super::frame::*;
    let all = |css: &str| {
        let u = UnitContext::new(10.0, 16.0, 1000.0, 500.0);
        let mut b = BorderImage::default();
        let d = super::sheet::parse_declarations(css);
        for p in &d {
            let Property::Frame(part) = &p.property else { panic!("{p:?}") };
            b.apply(part, &u);
        }
        (!d.is_empty()).then_some(b)
    };
    let b = all("border-image: url(a.png) 10 20% fill / 1px auto / 2 round space").expect("all parts");
    assert_eq!((b.slice, b.middle), ([(10.0, false), (20.0, true), (10.0, false), (20.0, true)], true));
    assert_eq!((&b.width[0], &b.width[1]), (&Extent::Length(Lp::px(1.0)), &Extent::Auto));
    assert_eq!((&b.outset[3], b.fills), (&Extent::Times(2.0), [Fill::Round, Fill::Space]));
    assert_eq!(all("border-image-slice: 1; border-image-repeat: repeat").expect("longhands").fills, [Fill::Repeat; 2]);
    for bad in
        ["10 space / 1", "url(a) -1", "url(a) 1 2 3 4 5", "url(a) 1 / 2 / 3 / foo", "stretch round space", "/ / /"]
    {
        assert_eq!(all(&format!("border-image: {bad}")), None, "{bad}");
    }
}

#[test]
fn background_details() {
    use super::background::*;
    let u = UnitContext::new(10.0, 16.0, 1000.0, 500.0);
    let mut l = Layers::default();
    let css = "background: url(a), url(b); background-position-x: right 4px, 10px; background-position-y: center;
               background-blend-mode: screen, normal";
    for p in super::sheet::parse_declarations(css) {
        if let Property::Layers { part, .. } = &p.property {
            l.apply(part, &u);
        }
    }
    assert_eq!(l.position(0), (Lp::Linear { px: -4.0, pct: 100.0 }, Lp::Linear { px: 0.0, pct: 50.0 }));
    assert_eq!(l.position(1).0, Lp::px(10.0));
    assert_eq!((l.blend(0), l.blend(1), l.is_blended()), (Blend::Screen, Blend::Normal, true));
}
