use super::parse;
use crate::dom::{Document, NodeId};

fn dump(doc: &Document, id: NodeId, out: &mut String) {
    for c in doc.children(id) {
        match doc.tag(c) {
            Some(t) => {
                out.push_str(&format!("<{t}>"));
                dump(doc, c, out);
                out.push_str(&format!("</{t}>"));
            }
            None => out.push_str(doc.text(c).unwrap_or_default()),
        }
    }
}

fn body(src: &str) -> String {
    let doc = parse(src);
    let mut s = String::new();
    dump(&doc, doc.find("body").expect("body"), &mut s);
    s
}

#[test]
fn implied_structure() {
    let doc = parse("<title>A &amp; B</title><p>x");
    let mut s = String::new();
    dump(&doc, Document::ROOT, &mut s);
    assert_eq!(s, "<html><head><title>A & B</title></head><body><p>x</p></body></html>");
    assert_eq!(doc.title().as_deref(), Some("A & B"));
}

#[test]
fn paragraphs_and_lists_close_themselves() {
    assert_eq!(body("<p>a<p>b<div>c</div>"), "<p>a</p><p>b</p><div>c</div>");
    assert_eq!(
        body("<ul><li>a<li>b<ul><li>c</ul><li>d</ul>"),
        "<ul><li>a</li><li>b<ul><li>c</li></ul></li><li>d</li></ul>"
    );
}

#[test]
fn adoption_agency() {
    assert_eq!(body("<b>1<i>2</b>3</i>4"), "<b>1<i>2</i></b><i>3</i>4");
    assert_eq!(body("<b>1<p>2</b>3</p>"), "<b>1</b><p><b>2</b>3</p>");
    assert_eq!(body("<a>1<a>2</a>"), "<a>1</a><a>2</a>");
}

#[test]
fn tables() {
    assert_eq!(
        body("<table><tr><td>a<td>b<tr><td>c</table>d"),
        "<table><tbody><tr><td>a</td><td>b</td></tr><tr><td>c</td></tr></tbody></table>d"
    );
    assert_eq!(body("<table>x<tr><td>a</table>"), "x<table><tbody><tr><td>a</td></tr></tbody></table>");
}

#[test]
fn raw_text_and_references() {
    assert_eq!(body("<body><script>if (a<b) '</p>'</script>x"), "<script>if (a<b) '</p>'</script>x");
    assert_eq!(body("&eacute;&#x41;&#8364;&notit; &amp"), "éA€¬it; &");
    let doc = parse("<a href='?a=1&copy=2&amp;b=3'>");
    assert_eq!(doc.attr(doc.find("a").expect("a"), "href"), Some("?a=1&copy=2&b=3"));
}

#[test]
fn hostile_input_does_not_panic() {
    for s in [
        "<",
        "</",
        "<a",
        "<a b",
        "<a b='",
        "<!--",
        "<!",
        "&#",
        "&#x;",
        "<á é=ű>",
        "<a =é>",
        "a<é",
        "\u{feff}<",
        "<table><b><td></b></table></b>",
    ] {
        parse(s);
    }
    let doc = parse(&"<div>".repeat(100_000));
    let mut depth = 0;
    let mut n = Document::ROOT;
    while let Some(c) = doc.first_child(n) {
        n = c;
        depth += 1;
    }
    assert!(depth <= 513, "depth {depth}");
}

#[test]
fn fragments() {
    let f = |context: &str, src: &str| {
        let (doc, root) = super::parse_fragment(context, src);
        let mut s = String::new();
        dump(&doc, root, &mut s);
        s
    };
    assert_eq!(f("div", "a<b>c</div></b>d<!--x-->"), "a<b>c</b>d");
    assert_eq!(f("div", "<tr><td>1<td>2</tr><tr><td>3"), "<tr><td>1</td><td>2</td></tr><tr><td>3</td></tr>");
    assert_eq!(f("tr", "<td>1</td></tr></table><td>2"), "<td>1</td><td>2</td>");
    assert_eq!(f("table", "<tr><td>1"), "<tbody><tr><td>1</td></tr></tbody>");
    assert_eq!(f("div", "<table><tr><td>1"), "<table><tbody><tr><td>1</td></tr></tbody></table>");
    assert_eq!(f("svg", "<path d=m /><g></g>"), "<path></path><g></g>");
    assert_eq!(
        body("a<template><tr><td>1</td></tr></template><p>x"),
        "a<template><tr><td>1</td></tr></template><p>x</p>"
    );
    assert_eq!(body("a<noscript><p>no</p></noscript>x"), "a<noscript><p>no</p></noscript>x");
    let doc = parse("<head><template><div>a</div></template><title>T</title></head><p>x");
    assert_eq!(doc.title().as_deref(), Some("T"));
    let c = parse("<p>a<!-- one --><!--><!---->b");
    let texts: Vec<_> = c.descendants(Document::ROOT).filter_map(|n| c.comment(n)).collect();
    assert_eq!(texts, [" one ", "", ""]);
    // What browsers make of things that are no tags.
    let c = parse("<p>a<?lit$1$>b<!odd x>c</ y>d</>e<?>f<?end");
    let texts: Vec<_> = c.descendants(Document::ROOT).filter_map(|n| c.comment(n)).collect();
    assert_eq!(texts, ["?lit$1$", "odd x", " y", "?", "?end"]);
    assert_eq!(c.text_content(Document::ROOT), "abcdef");
}

/// Random pieces of markup, in every context: no crash, and links that agree.
#[test]
fn damaged_fragments() {
    let pieces = [
        "<table>",
        "<tr>",
        "<td>",
        "</table>",
        "<template>",
        "</template>",
        "<svg>",
        "</svg>",
        "<b>",
        "</b>",
        "<p>",
        "</p>",
        "<select>",
        "<option>",
        "<!--",
        "-->",
        "<!",
        "<",
        "</",
        "text",
        "<li>",
        "<button>",
        "</div>",
        "<div a='",
        "'>",
        "<a href=x>",
        "<script>",
        "</script>",
        "<noscript>",
        "<caption>",
        "<col>",
        "</html>",
        "<body>",
        "<html>",
        "<head>",
        "&amp",
        "\0",
        "é",
    ];
    let mut seed = 3u32;
    let mut random = |n: usize| {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        (seed >> 16) as usize % n
    };
    for _ in 0..20_000 {
        let src: String = (0..random(14)).map(|_| pieces[random(pieces.len())]).collect();
        let context = ["div", "table", "tr", "tbody", "select", "svg", "template", "p"][random(8)];
        let (doc, root) = super::parse_fragment(context, &src);
        for n in doc.descendants(root) {
            assert!(doc.parent(n).is_some_and(|p| doc.children(p).any(|c| c == n)), "{context}: {src}");
        }
        parse(&src);
    }
}
