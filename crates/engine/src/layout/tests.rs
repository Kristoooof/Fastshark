use super::*;
use crate::css::sheet::Stylesheet;
use crate::image::ImageCache;
use crate::paint::{Canvas, Painter, Rect};
use crate::text::{FontContext, Metrics};
use crate::{html, style};

/// Every character is 10px wide at any size, 8px above and 2px below the baseline.
struct Mono;

impl TextBackend for Mono {
    fn shape(&self, text: &str, s: &ComputedStyle) -> Arc<Shaped> {
        Arc::new(Shaped {
            text: text.into(),
            glyphs: Box::default(),
            width: 10.0 * text.chars().count() as f32,
            size: s.font_size,
            tall: None,
        })
    }
    fn metrics(&self, _: &ComputedStyle) -> Metrics {
        Metrics {
            ascent: 8.0,
            descent: 2.0,
            line_gap: 0.0,
            x_height: 4.0,
            cap_height: 7.0,
            underline_offset: 1.0,
            underline_size: 1.0,
        }
    }
}

fn run(src: &str) -> (Document, Layout) {
    let doc = html::parse(&format!("<!doctype html><style></style>{src}"));
    let css = "body{margin:0} p{margin:0}";
    let own = doc.descendants(Document::ROOT).filter(|n| doc.tag(*n) == Some("style"));
    let css = own.map(|n| doc.text_content(n)).fold(css.to_string(), |a, b| a + &b);
    let v = Viewport { width: 200.0, height: 100.0 };
    let styles = style::compute(&doc, &[Arc::new(Stylesheet::parse(&css, None))], v, &Default::default());
    let l = layout(&doc, &styles, &Resources::default(), v, &Mono);
    (doc, l)
}

/// Border boxes of all elements with an id, as "id:x,y,w,h".
fn boxes(src: &str) -> String {
    fn walk(f: &Fragment, x: f32, y: f32, doc: &Document, out: &mut Vec<(String, String)>) {
        if matches!(f.kind, FragmentKind::Box | FragmentKind::Image(..))
            && let Some(id) = doc.attr(f.node, "id")
        {
            out.push((id.to_string(), format!("{id}:{},{},{},{}", x, y, f.w, f.h)));
        }
        f.children.iter().for_each(|c| walk(&c.frag, x + c.x, y + c.y, doc, out));
    }
    let (doc, l) = run(src);
    let mut out = Vec::new();
    walk(&l.root, 0.0, 0.0, &doc, &mut out);
    l.fixed.iter().for_each(|c| walk(&c.frag, c.x, c.y, &doc, &mut out));
    out.sort();
    out.into_iter().map(|o| o.1).collect::<Vec<_>>().join(" ")
}

/// Text lines as "x,y:words" in paint order.
fn lines(src: &str) -> String {
    fn walk(f: &Fragment, x: f32, y: f32, out: &mut Vec<String>) {
        if let FragmentKind::Text { words, .. } = &f.kind {
            let w: Vec<String> = words.iter().map(|w| (w.1.width / 10.0).to_string()).collect();
            out.push(format!("{x},{y}:{}", w.join("+")));
        }
        f.children.iter().for_each(|c| walk(&c.frag, x + c.x, y + c.y, out));
    }
    let mut out = Vec::new();
    walk(&run(src).1.root, 0.0, 0.0, &mut out);
    out.join(" ")
}

#[test]
fn block_sizes() {
    assert_eq!(
        boxes(
            "<div id=a style='padding:5px;border:1px solid;margin:3px'><div id=b style='width:50%;height:7px'></div></div>"
        ),
        "a:3,3,194,19 b:9,9,91,7"
    );
    assert_eq!(boxes("<div id=a style='width:100px;margin:0 auto;height:1px'></div>"), "a:50,0,100,1");
    assert_eq!(
        boxes("<div id=a style='width:100px;padding:10px;box-sizing:border-box;min-height:30px'></div>"),
        "a:0,0,100,30"
    );
    assert_eq!(boxes("<div id=a style='max-width:80px;width:100%;height:1px'></div>"), "a:0,0,80,1");
}

#[test]
fn margins_collapse() {
    let d = "height:10px;margin:";
    assert_eq!(
        boxes(&format!("<div id=a style='{d}10px 0'></div><div id=b style='{d}20px 0'></div>")),
        "a:0,10,200,10 b:0,40,200,10"
    );
    // Through the parent, and with a negative margin.
    assert_eq!(
        boxes(&format!("<div id=p><div id=a style='{d}10px 0'></div></div><div id=b style='{d}-4px 0'></div>")),
        "a:0,10,200,10 b:0,26,200,10 p:0,10,200,10"
    );
    // Padding stops it.
    assert_eq!(
        boxes(&format!("<div id=p style='padding:1px 0'><div id=a style='{d}10px 0'></div></div>")),
        "a:0,11,200,10 p:0,0,200,32"
    );
    // An empty box collapses with itself.
    assert_eq!(
        boxes(&format!("<div id=e style='margin:15px 0'></div><div id=b style='{d}5px 0'></div>")),
        "b:0,15,200,10 e:0,15,200,0"
    );
}

#[test]
fn text_wraps() {
    assert_eq!(lines("<p style='width:100px'>aaaa bbb cc dddd"), "0,0:4+3 0,10:2+4");
    assert_eq!(lines("<p style='width:50px'>aaaaaaaa bb"), "0,0:8 0,10:2");
    assert_eq!(lines("<p style='width:100px;text-wrap:balance'>aa aa aa aa"), "0,0:2+2 0,10:2+2");
    assert_eq!(lines("<p style='width:50px;overflow-wrap:anywhere'>aaaaaaa"), "0,0:1+1+1+1+1 0,10:1+1");
    assert_eq!(lines("<p style='width:50px;white-space:nowrap'>aaaa bbbb"), "0,0:4+4");
    assert_eq!(lines("<p style='width:50px'>aa<br><br>bb"), "0,0:2 0,20:2");
    assert_eq!(lines("<pre style='margin:0'>a\n  b</pre>"), "0,0:1 0,10:1");
    assert_eq!(lines("<p style='width:50px'><a> aa bb </a></p>"), "0,0:2+2");
    // No break where an element starts in the middle of a word.
    assert_eq!(lines("<p style='width:50px'>aa bb<b>bb</b>"), "0,0:2 0,10:2 20,10:2");
    assert_eq!(lines("<p style='width:60px'>aaa-bbb"), "0,0:4 0,10:3");
}

#[test]
fn long_text_is_cut() {
    let css = "width:60px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap";
    assert_eq!(lines(&format!("<p style='{css}'>aa bb cc dd")), "0,0:2+2 50,0:1");
    assert_eq!(lines(&format!("<p style='{css}'>aa bb")), "0,0:2+2");
    let css = "width:50px;display:-webkit-box;-webkit-line-clamp:2;overflow:hidden";
    assert_eq!(lines(&format!("<p style='{css}'>aa bb cc dd ee")), "0,0:2+2 0,10:2+1 40,10:1");
}

#[test]
fn items_keep_the_margins_inside() {
    let html =
        "<div style='display:flex;flex-direction:column;width:90px'><div><p style='margin:10px 0'>aa</p></div><div>bb";
    assert_eq!(lines(html), "0,10:2 0,30:2");
    // Cells that want everything, and places that belong to a cell.
    let html = "<div style='width:90px'><table style='border-spacing:0'><td style='padding:0'>aa<td style='padding:0;width:100%;position:relative'>\
        <p style='position:absolute;margin:0;top:0;right:0'>b</table>";
    assert_eq!(lines(html), "0,0:2 80,0:1");
}

#[test]
fn text_alignment() {
    assert_eq!(lines("<p style='width:100px;text-align:right'>aa bb "), "50,0:2+2");
    assert_eq!(lines("<p style='width:100px;text-align:center'>aa"), "40,0:2");
    assert_eq!(lines("<p style='line-height:30px'>a"), "0,10:1");
}

/// Words in reading order with their distance from the left.
fn words(src: &str) -> String {
    let (_, l) = run(src);
    let text = crate::select::Text::new(&l, (0.0, 0.0), &Default::default());
    text.words.iter().map(|w| format!("{}:{}", w.x, w.text())).collect::<Vec<_>>().join(" ")
}

#[test]
fn right_to_left() {
    // Each letter is 10px wide, the box 200px; words come from the right.
    assert_eq!(words("<p dir=rtl>אב גדה"), "180:אב 140:גדה");
    assert_eq!(words("<p dir=rtl>אב xyz ג"), "180:אב 140:xyz 120:ג");
    // Punctuation stands at the left end, or the right one in an English line.
    assert_eq!(words("<p dir=rtl>אב!"), "180:אב 170:!");
    assert_eq!(words("<p>אב!"), "0:אב 20:!");
    assert_eq!(words("<p>a אב גד b"), "0:a 50:אב 20:גד 80:b");
    assert_eq!(words("<p dir=rtl style='text-align:left'>אב"), "0:אב");
    assert_eq!(words("<p dir=rtl style='text-align:center'>אב"), "90:אב");
    assert_eq!(words("<p dir=auto>1 אב (x)"), "190:1 160:אב 140:( 130:x 120:)");
    // The start is on the right, for edges as well.
    let b = "background:red;padding-inline-start:5px;margin-inline-end:7px";
    assert_eq!(boxes(&format!("<p dir=rtl>א<b id=b style='{b}'>בג</b>ד")), "b:165,0,25,10");
    assert_eq!(boxes(&format!("<p>א<b id=b style='{b}'>x</b>ד")), "b:10,0,15,10");
    assert_eq!(boxes("<div dir=rtl><p id=p style='width:50px;margin-right:10px'>"), "p:140,0,50,0");
    let kids = "<i id=a style='width:20px;margin-inline-start:5px'></i><i id=b style='width:30px'></i>";
    assert_eq!(boxes(&format!("<div dir=rtl style='display:flex'>{kids}")), "a:175,0,20,0 b:145,0,30,0");
    let row = "display:flex;flex-direction:row-reverse";
    assert_eq!(boxes(&format!("<div dir=rtl style='{row}'>{kids}")), "a:0,0,20,0 b:25,0,30,0");
    let grid = "display:grid;grid-template-columns:50px 1fr";
    assert_eq!(boxes(&format!("<div dir=rtl style='{grid}'><i id=a></i><i id=b></i>")), "a:150,0,50,0 b:0,0,150,0");
    assert_eq!(words("<ol dir=rtl><li>א"), "150:א 180:1 170:. 160:\u{A0}");
}

#[test]
fn inline_blocks_and_nested_blocks() {
    assert_eq!(
        boxes("<p id=p>a <span id=s style='display:inline-block;width:30px;height:20px'></span></p>"),
        "p:0,0,200,22 s:20,0,30,20"
    );
    assert_eq!(
        lines("<pre style='margin:0;width:30px'>aa<button style='all:unset'>bb</button>cc</pre>"),
        "0,0:2 20,0:2 40,0:2"
    );
    // The block splits the inline element.
    assert_eq!(lines("<span>a<div>b</div>c</span>"), "0,0:1 0,10:1 0,20:1");
    assert_eq!(boxes("<p>x<b id=b style='background:red;padding:0 3px'>yy</b></p>"), "b:10,0,26,10");
}

#[test]
fn flex_rows() {
    let row = |css: &str, kids: &str| boxes(&format!("<div style='display:flex;{css}'>{kids}</div>"));
    assert_eq!(row("", "<i id=a>aa</i><i id=b style='flex:1'>b</i>"), "a:0,0,20,10 b:20,0,180,10");
    assert_eq!(
        row("gap:10px", "<i id=a style='flex:1'></i><i id=b style='flex:2;height:5px'></i>"),
        "a:0,0,63.333332,5 b:73.33333,0,126.666664,5"
    );
    assert_eq!(
        row("justify-content:space-between;align-items:center;height:50px", "<i id=a>a</i><i id=b>b</i>"),
        "a:0,20,10,10 b:190,20,10,10"
    );
    assert_eq!(row("", "<i id=a>a</i><i id=b style='margin-left:auto'>b</i>"), "a:0,0,10,10 b:190,0,10,10");
    assert_eq!(
        row("", "<i id=a style='width:150px'></i><i id=b style='width:150px;height:1px'></i>"),
        "a:0,0,100,1 b:100,0,100,1"
    );
    assert_eq!(
        row("flex-wrap:wrap", "<i id=a style='width:150px;height:3px'></i><i id=b style='width:80px;height:4px'></i>"),
        "a:0,0,150,3 b:0,3,80,4"
    );
}

#[test]
fn flex_columns() {
    assert_eq!(
        boxes(
            "<div style='display:flex;flex-direction:column;height:100px'><i id=a>a</i><i id=b style='flex:1'>b</i></div>"
        ),
        "a:0,0,200,10 b:0,10,200,90"
    );
    // `flex: 1` without a height keeps the content height.
    assert_eq!(
        boxes("<div id=d style='display:flex;flex-direction:column'><i id=a style='flex:1'>a</i><i id=b>b</i></div>"),
        "a:0,0,200,10 b:0,10,200,10 d:0,0,200,20"
    );
    assert_eq!(
        boxes("<div style='display:flex;flex-direction:column;align-items:center'><i id=a>aaa</i></div>"),
        "a:85,0,30,10"
    );
}

#[test]
fn positioning() {
    assert_eq!(
        boxes(
            "<div style='position:relative;height:50px;margin:10px'><i id=a style='position:absolute;right:5px;bottom:0;width:10px;height:10px'></i></div>"
        ),
        "a:175,50,10,10"
    );
    assert_eq!(
        boxes("<i id=a style='position:fixed;inset:0;margin:auto;width:20px;height:20px'></i>"),
        "a:90,40,20,20"
    );
    assert_eq!(
        boxes("<i id=a style='position:fixed;inset:0;margin:auto;width:20px;aspect-ratio:1'></i>"),
        "a:90,40,20,20"
    );
    assert_eq!(boxes("<div id=r style='position:relative;left:7px;top:3px;height:1px'></div>"), "r:7,3,200,1");
    assert_eq!(boxes("<div id=a style='position:absolute;left:10px'>aa bb</div>"), "a:10,0,50,10");
}

#[test]
fn tables() {
    assert_eq!(
        boxes("<table cellspacing=0 cellpadding=0><tr><td id=a>aa<td id=b>bbbb<tr><td id=c colspan=2>c</table>"),
        "a:0,0,20,10 b:20,0,40,10 c:0,10,60,10"
    );
    assert_eq!(
        boxes("<table cellspacing=0 cellpadding=0 width=100%><tr><td id=a width=50>a<td id=b>b</table>"),
        "a:0,0,50,10 b:50,0,150,10"
    );
    assert_eq!(
        boxes("<table cellspacing=0 cellpadding=0><tr><td id=a rowspan=2>a<td id=b>b<tr><td id=c>c</table>"),
        "a:0,0,10,20 b:10,0,10,10 c:10,10,10,10"
    );
}

#[test]
fn collapsed_borders_overlap() {
    assert_eq!(
        boxes(
            "<style>td{border:2px solid;padding:0}table{border-collapse:collapse}</style><table><tr><td id=a>a<td id=b>b<tr><td id=c>c</table>"
        ),
        "a:0,0,14,14 b:12,0,14,14 c:0,12,14,14"
    );
}

#[test]
fn lists_have_markers() {
    assert_eq!(lines("<ul style='margin:0'><li>a</ul>"), "40,0:1");
    assert_eq!(boxes("<ul style='margin:0'><li id=l>a</ul>"), "l:27,4,3,3 l:40,0,160,10");
    assert_eq!(lines("<ol style='margin:0' start=9><li>a<li>b</ol>"), "40,0:1 10,0:3 40,10:1 0,10:4");
}

#[test]
fn deep_nesting_is_fast_and_safe() {
    let on_small_stack = |src: String| {
        // Same stack size as the engine thread in a debug build.
        std::thread::Builder::new()
            .stack_size(crate::STACK_SIZE)
            .spawn(move || {
                let t = std::time::Instant::now();
                run(&src);
                t.elapsed()
            })
            .expect("spawn")
            .join()
            .expect("no overflow")
    };
    for open in [
        "<div>",
        "<div style='display:flex'>",
        "<div style='display:flex;flex-direction:column'>",
        "<b>",
        "<div style='display:grid'>",
        "<div style='float:left'>",
        "<table><td>",
    ] {
        let t = on_small_stack(open.repeat(2000) + "x");
        assert!(t.as_secs() < 5, "{open} took {t:?}");
    }
}

/// Damages a real page in thousands of ways; nothing may panic or hang.
#[test]
fn damaged_pages_do_not_panic() {
    let pages: [Vec<char>; 4] = [
        include_str!("../../../../tests/pages/basics.html"),
        include_str!("../../../../tests/pages/effects.html"),
        include_str!("../../../../tests/pages/forms.html"),
        include_str!("../../../../tests/pages/rtl.html"),
    ]
    .map(|p| p.chars().collect());
    let extra = [
        "<table>",
        "</table>",
        "<td colspan=999>",
        "<div style='display:flex;flex-wrap:wrap;width:0'>",
        "</div>",
        "<b>",
        "</b>",
        "<p>",
        "&#x",
        "<!--",
        "'",
        "\"",
        "{",
        "}",
        "(",
        ";",
        "position:absolute;",
        "width:calc(100% - 1e9px);",
        "<li value=2147483647>",
        "margin:-99999px;",
        "font-size:0;",
        "min-width:max-content;",
        "display:table;",
        "display:inline-flex;",
        "var(--gap)",
        "ű",
        "ש(",
        "\u{202E}",
        "\u{2069}",
        " dir=rtl",
        "direction:rtl;unicode-bidi:bidi-override;",
        "\0",
        "<svg viewBox='0 0 0 0'>",
        "float:left;",
        "float:right;clear:both;",
        "display:grid;grid-template-columns:repeat(auto-fit,minmax(10px,1fr)) 9px;",
        "grid-area:3/-2/span 9/1;",
        "transform:scale(1e9) rotate(1deg);",
        "transform:matrix(0,0,0,0,1e9,1e9);",
        "filter:blur(999px) drop-shadow(1e9px 0 9px);",
        "box-shadow:0 0 1e9px 1e9px red,inset 0 0 99px;",
        "background:url(x) 1e9px 1e9px/0.0001px repeat,linear-gradient(red,blue 1e9px);",
        "clip-path:polygon(0 0,1e9px 1e9px,50% -9px);",
        "position:sticky;top:-1e9px;",
        "anchor-name:--a;anchor-scope:all;",
        "position:absolute;position-anchor:--a;position-area:top left;position-try:flip-block,flip-start,bottom;",
        "position:fixed;top:anchor(--a bottom,1e9px);width:anchor-size(--a height);place-self:anchor-center;",
        "overflow:auto;",
        "text-overflow:ellipsis;-webkit-line-clamp:1;",
        "border:999px solid;border-color:red blue;",
        "opacity:.5;",
        "<input size=9e9>",
        "aspect-ratio:0/0;",
        "white-space:pre;",
        "-",
    ];
    // xorshift: the same damage on every run.
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut random = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let inputs: Vec<String> = (0..1500)
        .map(|_| {
            let mut p = pages[random(pages.len())].clone();
            for _ in 0..1 + random(12) {
                let at = random(p.len());
                let end = (at + random(40)).min(p.len());
                match random(3) {
                    0 => drop(p.drain(at..end)),
                    1 => p.splice(at..at, extra[random(extra.len())].chars()).for_each(drop),
                    _ => {
                        let copy: Vec<char> = p[at..end].to_vec();
                        let to = random(p.len());
                        p.splice(to..to, copy).for_each(drop);
                    }
                }
            }
            p.into_iter().collect()
        })
        .collect();
    let work = move || {
        let (fonts, images) = (FontContext::new(), ImageCache::new(1 << 20));
        for src in inputs {
            let all = || {
                let layout = run(&src).1;
                let scrolls = Scrolls::from_iter([(NodeId(20), (5.0, 7.0))]);
                layout.hit(50.0, 40.0, 3.0, &scrolls);
                let painter = Painter {
                    fonts: &fonts,
                    images: &images,
                    layout: &layout,
                    scale: 1.5,
                    scrolls: &scrolls,
                    stash: None,
                };
                let mut pixels = vec![0; 120 * 90];
                painter.page(&mut Canvas::new(&mut pixels, 120, 90), 10.0, Rect::new(0, 0, 120, 90), true);
                assert!(pixels.iter().all(|p| p >> 24 == 0), "alpha leaked into the window");
            };
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(all)).is_err() {
                panic!("panicked on:\n{src}");
            }
        }
    };
    let thread = std::thread::Builder::new().stack_size(crate::STACK_SIZE).spawn(work).expect("spawn");
    assert!(thread.join().is_ok());
}

#[test]
fn grids() {
    let grid = |css: &str, kids: &str| {
        boxes(&format!("<style>i{{height:10px}}</style><div style='display:grid;{css}'>{kids}</div>"))
    };
    let three = "<i id=a></i><i id=b></i><i id=c></i>";
    assert_eq!(grid("grid-template-columns:50px 1fr 2fr;gap:0 6px", three), "a:0,0,50,10 b:56,0,46,10 c:108,0,92,10");
    assert_eq!(
        grid("grid-template-columns:repeat(2,1fr);row-gap:5px", three),
        "a:0,0,100,10 b:100,0,100,10 c:0,15,100,10"
    );
    assert_eq!(
        grid("grid-template-columns:repeat(auto-fill,minmax(45px,1fr))", three),
        "a:0,0,50,10 b:50,0,50,10 c:100,0,50,10"
    );
    assert_eq!(
        grid("grid-template-columns:repeat(auto-fit,minmax(40px,1fr))", "<i id=a></i><i id=b></i>"),
        "a:0,0,100,10 b:100,0,100,10"
    );
    assert_eq!(
        grid(
            "grid-template:&quot;h h&quot; &quot;n m&quot; / 40px 1fr",
            "<i id=a style='grid-area:m'></i><i id=b style='grid-area:h'></i><i id=c style='grid-area:n'></i>"
        ),
        "a:40,10,160,10 b:0,0,200,10 c:0,10,40,10"
    );
    assert_eq!(
        grid(
            "grid-template-columns:repeat(4,1fr)",
            "<i id=a style='grid-column:2/-1'></i><i id=b style='grid-column:span 2'></i>"
        ),
        "a:50,0,150,10 b:0,10,100,10"
    );
    assert_eq!(grid("place-items:center;height:50px", "<i id=a style='width:20px'></i>"), "a:90,20,20,10");
    assert_eq!(
        boxes("<div style='display:grid;grid-template-columns:auto 1fr'><b id=a>aaa</b><b id=b>b<br>b</b></div>"),
        "a:0,0,30,20 b:30,0,170,20"
    );
}

#[test]
fn floats() {
    // Text flows around, then below.
    assert_eq!(
        lines("<div style='width:80px'><b style='float:left;width:40px;height:15px'></b>aa bb cc dd</div>"),
        "40,0:2 40,10:2 0,20:2+2"
    );
    assert_eq!(
        boxes(
            "<b id=a style='float:left;width:50px;height:10px'></b><b id=b style='float:right;width:60px;height:10px'></b><b id=c style='float:left;width:100px;height:5px'></b>"
        ),
        "a:0,0,50,10 b:140,0,60,10 c:0,10,100,5"
    );
    // Clearing, and containing floats.
    assert_eq!(
        boxes(
            "<div id=o style='overflow:hidden'><b style='float:left;width:9px;height:30px'></b></div><div id=p><b style='float:left;width:9px;height:7px'></b></div><p id=q style='clear:both;height:1px'></p>"
        ),
        "o:0,0,200,30 p:0,30,200,0 q:0,37,200,1"
    );
    assert_eq!(
        boxes(
            "<style>#p::after{content:'';display:table;clear:both}</style><div id=p><b style='float:left;width:9px;height:7px'></b></div>"
        ),
        "p:0,0,200,7 p:0,7,200,0"
    );
    // A formatting context sits next to the float.
    assert_eq!(
        boxes("<b style='float:left;width:50px;height:30px'></b><div id=a style='overflow:hidden;height:5px'></div>"),
        "a:50,0,150,5"
    );
}

#[test]
fn the_mouse_goes_through() {
    let below = "<div id=a style='height:40px'></div><div style='position:absolute;inset:0;pointer-events:none'><b id=b style='display:block;height:20px;pointer-events:auto'></b></div>";
    let (doc, layout) = run(below);
    let at =
        |y: f32| layout.hit(5.0, y, 0.0, &Default::default()).node.and_then(|n| doc.attr(n, "id").map(str::to_string));
    assert_eq!((at(10.0).as_deref(), at(30.0).as_deref()), (Some("b"), Some("a")));
}

#[test]
fn positioned_boxes_lie_in_document_order() {
    let on_top = |kind: &str| {
        let css = "position:absolute;inset:0;z-index:1";
        let (doc, l) = run(&format!(
            "<div style='position:relative;display:{kind}'><i id=a style='{css}'></i><p id=b style='position:relative;z-index:1;width:50px;height:20px'></p><u><b id=c style='position:absolute;top:0;left:20px;width:5px;height:20px;z-index:1'></b></u><p id=d style='position:relative;z-index:1;height:20px;width:50px;margin-top:-20px'></p></div>"
        ));
        let at =
            |x| l.hit(x, 5.0, 0.0, &Default::default()).node.and_then(|n| doc.attr(n, "id")).unwrap_or("-").to_string();
        at(5.0) + &at(150.0)
    };
    assert_eq!(on_top("block"), "da");
    assert_eq!(on_top("flex"), "ba");
}

#[test]
fn several_columns() {
    let of = |style: &str, inside: &str| {
        boxes(&format!("<style>#m{{column-gap:20px;{style}}}</style><div id=m>{inside}</div>"))
    };
    let four = "<p id=a>a<p id=b>b<p id=c>c<p id=d>d";
    // Alike, or one after the other.
    assert_eq!(of("columns:2", four), "a:0,0,90,10 b:0,10,90,10 c:110,0,90,10 d:110,10,90,10 m:0,0,200,20");
    let filled = "a:0,0,90,10 b:0,10,90,10 c:0,20,90,10 d:110,0,90,10 m:0,0,200,30";
    assert_eq!(of("columns:2;height:30px;column-fill:auto", four), filled);
    // As many as fit.
    assert_eq!(of("columns:80px", "<p id=a>a<p id=b>b"), "a:0,0,90,10 b:110,0,90,10 m:0,0,200,10");
    assert_eq!(of("columns:80px 1", "<p id=a>a<p id=b>b"), "a:0,0,200,10 b:0,10,200,10 m:0,0,200,20");
    // No column begins with a margin.
    let margins = of("columns:2", "<p id=a>a<p id=b style='margin-top:30px'>b");
    assert_eq!(margins, "a:0,0,90,10 b:110,0,90,10 m:0,0,200,10");
    // A box in two parts, and one that must not be.
    let long = "<div id=a STYLE>x<br>x<br>x<br>x</div>";
    assert_eq!(of("columns:2", &long.replace("STYLE", "")), "a:0,0,90,20 a:110,0,90,20 m:0,0,200,20");
    let whole = long.replace("STYLE", "style='break-inside:avoid'");
    assert_eq!(of("columns:2", &whole), "a:0,0,90,40 m:0,0,200,40");
    let span = "<p id=a>a<p id=b>b<p id=c style='column-span:all'>c<p id=d>d";
    assert_eq!(of("columns:2", span), "a:0,0,90,10 b:110,0,90,10 c:0,10,200,10 d:0,20,90,10 m:0,0,200,30");
    let first = "<p id=a>a<p id=b style='break-before:column'>b<p id=c>c";
    assert!(of("columns:3;column-fill:auto;height:50px", first).contains("b:73.33"), "{first}");
    // Nothing of this may take for ever.
    for bad in ["columns:1000", "columns:0px", "columns:1e9px 1000", "columns:3;column-gap:-9px", "columns:2;height:0"]
    {
        let deep = "<div style='columns:2'>".repeat(12);
        assert!(of(bad, &format!("{four}{deep}x<br>y<p>z")).contains("m:0,0,200,"), "{bad}");
    }
}

fn same(a: &Fragment, b: &Fragment) {
    let all = |f: &Fragment| {
        let style = matches!(f.kind, FragmentKind::Box).then(|| f.style.clone());
        ((f.node, f.w, f.h, (f.fade, f.over), f.ink, f.content), (f.glass, f.still, f.sticks, f.leaks), style)
    };
    assert_eq!(all(a), all(b));
    assert_eq!(a.children.len(), b.children.len());
    for (a, b) in a.children.iter().zip(&b.children) {
        assert_eq!((a.x, a.y), (b.x, b.y));
        same(&a.frag, &b.frag);
    }
}

/// Whether `#x` could be changed in the finished layout. That must be the same
/// as a layout from the start.
fn restyles(style: &str, from: &str, to: &str) -> bool {
    let doc = html::parse(
        "<!doctype html><p>a<div id=o><div id=x><b>text</b><i id=q>u</i></div><div id=s>s</div></div><p>end",
    );
    let v = Viewport { width: 200.0, height: 100.0 };
    let make = |s: &str| {
        let css = format!("#o{{width:150px}} #s{{position:sticky;top:0}} #x{{{s}}} {style}");
        let styles = style::compute(&doc, &[Arc::new(Stylesheet::parse(&css, None))], v, &Default::default());
        let l = layout(&doc, &styles, &Resources::default(), v, &Mono);
        (styles, l)
    };
    let ((styles, before), (other, after)) = (make(from), make(to));
    let node = doc.by_id("x").unwrap();
    let c = restyle::Change {
        key: (node, None),
        old: styles.get(node).unwrap().clone(),
        new: other.get(node).unwrap().clone(),
    };
    assert!(c.old.is_placed_like(&c.new), "{from} {to}");
    let Some(l) = before.restyled(&doc, &styles, &[c]) else { return false };
    assert_eq!((l.width, l.height, l.room), (after.width, after.height, after.room));
    same(&l.root, &after.root);
    assert_eq!(l.fixed.len(), after.fixed.len());
    l.fixed.iter().zip(&after.fixed).for_each(|(a, b)| same(&a.frag, &b.frag));
    true
}

#[test]
fn other_looks_without_layout() {
    for style in ["", "#x{display:flex}", "#x{position:absolute;left:90px}", "#x{position:fixed}", "#x{float:left}"] {
        assert!(restyles(style, "transform:translate(10px)", "transform:translate(500px) rotate(10deg)"), "{style}");
        assert!(restyles(style, "opacity:.2;background:red", "opacity:.7;background:blue"), "{style}");
        assert!(restyles(style, "filter:blur(1px)", "filter:blur(9px)"), "{style}");
    }
    assert!(restyles("#o{display:flex}", "transform:scale(2)", "transform:scale(3)"));
    assert!(restyles("#o{display:grid;overflow:hidden}", "box-shadow:0 0 1px red", "box-shadow:0 0 90px red"));
    assert!(restyles("#o{display:flex} #x{display:inline-block}", "transform:scale(2)", "transform:scale(3)"));
    assert!(restyles("#q{position:absolute} #x{position:relative}", "opacity:.2", "opacity:.7"));
    // Whoever leaves the box takes its opacity along.
    assert!(!restyles("#q{position:absolute}", "opacity:.2", "opacity:.7"));
}

#[test]
fn strange_formulas() {
    let v = Viewport { width: 200.0, height: 100.0 };
    let run = |html: &str| {
        let doc = html::parse(html);
        let styles = style::compute(&doc, &[], v, &Default::default());
        layout(&doc, &styles, &Resources::default(), v, &Mono)
    };
    let parts = [
        "mrow",
        "mfrac",
        "msqrt",
        "mroot",
        "msub",
        "msup",
        "msubsup",
        "munder",
        "mover",
        "munderover",
        "mmultiscripts",
        "mprescripts",
        "mtable",
        "mtr",
        "mtd",
        "mo",
        "mi",
        "mspace",
        "mpadded",
        "semantics",
        "math",
        "none",
    ];
    // Too few, too many and the wrong ones inside.
    for a in parts {
        for b in parts {
            for n in 0..4 {
                let inside = format!("<{b}>x</{b}>").repeat(n);
                run(&format!(
                    "<math display=block><{a} width=1e30px lspace=-1e30em>{inside}<mo>(</mo></{a}><mo>)</mo></math>"
                ));
            }
        }
    }
    // Signs that grow, in each other: this must not take twice as long each time.
    for a in ["msub", "munder", "mrow", "mfrac", "mover"] {
        let deep = format!("<{a}>").repeat(200) + "<mo>(</mo>" + &format!("<mi>x</mi></{a}>").repeat(200);
        run(&format!("<math><mi>a</mi>{deep}</math>"));
    }
    for size in ["0", "-5em", "1e9em", "9e99px", "x", ""] {
        run(&format!(
            "<math mathsize='{size}' scriptlevel='{size}'><mo minsize='{size}' maxsize='{size}'>(</mo><mfrac \
            linethickness='{size}'><mi>a</mi><mi>b</mi></mfrac><mspace width='{size}' height='{size}' depth='{size}'/></math>"
        ));
    }
}
