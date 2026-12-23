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
