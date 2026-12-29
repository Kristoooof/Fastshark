//! Which of its files an `<img>` shows: by its own `srcset`, or by the
//! `<source>` elements before it in a `<picture>`.

use crate::css::sheet::{MediaQuery, Viewport};
use crate::css::syntax::{Cv, parse_values};
use crate::css::values::{UnitContext, length};
use crate::dom::{Document, NodeId};

/// An address, and how many pixels of the file lie on one of the page.
type Choice<'a> = (&'a str, f32);

/// Of each candidate the address, a width and a density.
fn candidates(mut s: &str) -> Vec<(&str, Option<f32>, Option<f32>)> {
    let mut out = Vec::new();
    loop {
        s = s.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == ',');
        if s.is_empty() {
            return out;
        }
        let end = s.find(|c: char| c.is_ascii_whitespace()).unwrap_or(s.len());
        let (url, rest) = s.split_at(end);
        // A comma right behind the address belongs to the list.
        let short = url.trim_end_matches(',');
        if short.len() < url.len() {
            out.push((short, None, None));
            s = rest;
            continue;
        }
        // One in parentheses belongs to something of the future.
        let mut depth = 0;
        let end = rest.find(|c| {
            depth += i32::from(c == '(') - i32::from(c == ')' && depth > 0);
            c == ',' && depth == 0
        });
        let end = end.unwrap_or(rest.len());
        let (mut width, mut density, mut is_good) = (None, None, true);
        for d in rest[..end].split_ascii_whitespace() {
            let (n, unit) = d.split_at(d.len() - d.chars().next_back().map_or(0, char::len_utf8));
            match (unit, n.parse::<f32>().map(|v| if n.starts_with('+') { f32::NAN } else { v })) {
                ("w", Ok(n)) if n > 0.0 && n.is_finite() => width = Some(n),
                ("x", Ok(n)) if n >= 0.0 && n.is_finite() => density = Some(n),
                ("h", Ok(_)) => {}
                _ => is_good = false,
            }
        }
        if is_good && !(width.is_some() && density.is_some()) {
            out.push((url, width, density));
        }
        s = &rest[end..];
    }
}

/// How wide the picture will be, as the page says it.
fn slot(sizes: Option<&str>, v: Viewport) -> f32 {
    let units =
        UnitContext { em: 16.0, rem: 16.0, zero: 0.5, zoom: 1.0, vw: v.width, vh: v.height, cw: v.width, ch: v.height };
    for part in sizes.unwrap_or_default().split(',').map(str::trim) {
        // The length comes last, after what has to be true for it.
        let values = parse_values(part);
        let mut own = values.iter().rev().skip_while(|v| matches!(v, Cv::Space));
        let Some(l) = own.next().and_then(length).map(|c| c.absolute(&units).eval(v.width)) else { continue };
        let end = match part.strip_suffix(')') {
            Some(_) => function_start(part),
            None => part.rfind(|c: char| c.is_ascii_whitespace() || c == ')').map_or(0, |i| i + 1),
        };
        let query = part[..end].trim();
        if l >= 0.0 && (query.is_empty() || MediaQuery::parse(query).matches(v)) {
            return l;
        }
    }
    v.width
}

/// Where the last function of a text begins, such as `calc(…)`.
fn function_start(s: &str) -> usize {
    let mut depth = 0;
    for (i, c) in s.char_indices().rev() {
        match c {
            ')' => depth += 1,
            '(' => {
                depth -= 1;
                if depth == 0 {
                    let name = |c: char| c.is_ascii_alphanumeric() || c == '-';
                    return s[..i].rfind(|c| !name(c)).map_or(0, |i| i + 1);
                }
            }
            _ => {}
        }
    }
    0
}

/// The best of a list for a screen with so many dots for one pixel.
fn best<'a>(set: &'a str, sizes: Option<&str>, src: Option<&'a str>, v: Viewport, dots: f32) -> Option<Choice<'a>> {
    let all = candidates(set);
    let by_width = all.iter().any(|c| c.1.is_some());
    let slot = if by_width { slot(sizes, v) } else { 0.0 };
    let mut list: Vec<Choice> = Vec::new();
    for (url, width, density) in all {
        let d = width.map_or(density.unwrap_or(1.0), |w| w / slot.max(0.01));
        if !list.iter().any(|c| c.1 == d) {
            list.push((url, d));
        }
    }
    if let Some(s) = src.filter(|_| !by_width && !list.iter().any(|c| c.1 == 1.0)) {
        list.push((s, 1.0));
    }
    list.sort_by(|a, b| a.1.total_cmp(&b.1));
    // Like in Chromium: the next one, once it is nearer.
    let mut i = 0;
    while i + 1 < list.len() && list[i].1 < dots {
        let (now, next) = (list[i].1, list[i + 1].1);
        if !(dots <= 1.0 || dots >= (now * next).sqrt()) {
            break;
        }
        i += 1;
    }
    list.get(i).copied()
}

/// Kinds of pictures that can be shown.
fn is_known(kind: &str) -> bool {
    let kind = kind.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    let all = ["png", "apng", "jpeg", "jpg", "pjpeg", "gif", "webp", "avif", "svg+xml"];
    kind.is_empty() || kind.strip_prefix("image/").is_some_and(|k| all.contains(&k))
}

/// The file for an `<img>`, as it is written in the page.
pub fn choose(doc: &Document, id: NodeId, v: Viewport, dots: f32) -> Option<Choice<'_>> {
    let text = |id: NodeId, name: &str| doc.attr(id, name).filter(|s| !s.trim().is_empty());
    if let Some(p) = doc.parent(id).filter(|p| doc.tag(*p) == Some("picture")) {
        for s in doc.children(p).take_while(|n| *n != id).filter(|n| doc.tag(*n) == Some("source")) {
            let fits = doc.attr(s, "type").is_none_or(is_known)
                && text(s, "media").is_none_or(|m| MediaQuery::parse(m).matches(v));
            if let Some(set) = text(s, "srcset").filter(|_| fits)
                && let Some(c) = best(set, doc.attr(s, "sizes"), None, v, dots)
            {
                return Some(c);
            }
        }
    }
    let src = text(id, "src");
    match text(id, "srcset") {
        Some(set) => best(set, doc.attr(id, "sizes"), src, v, dots).or(src.map(|s| (s, 1.0))),
        None => src.map(|s| (s, 1.0)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDE: Viewport = Viewport { width: 1000.0, height: 800.0 };

    #[test]
    fn lists() {
        assert_eq!(candidates("a.png 1x, b.png 2x"), [("a.png", None, Some(1.0)), ("b.png", None, Some(2.0))]);
        assert_eq!(candidates(" a,b.png 300w,c 5q, d 2x 3w,, e,"), [("a,b.png", Some(300.0), None), ("e", None, None)]);
        assert_eq!(candidates("data:,a ( , ) 1x, b ő"), []);
    }

    #[test]
    fn widths() {
        let at = |s| slot(Some(s), WIDE);
        assert_eq!(at("(max-width: 600px) 100vw, 50vw"), 500.0);
        assert_eq!(at("(min-width: 600px) 300px, 50vw"), 300.0);
        assert_eq!(at("(min-width: 600px) calc(100vw - (2 * 10px)), 5px"), 980.0);
        assert_eq!(at("auto, 20em"), 320.0);
        assert_eq!((at("nonsense"), at(""), slot(None, WIDE)), (1000.0, 1000.0, 1000.0));
    }

    #[test]
    fn choices() {
        let of = |html: &str, dots: f32| {
            let doc = crate::html::parse(html);
            let c = choose(&doc, doc.find("img").expect("img"), WIDE, dots);
            c.map(|c| (c.0.to_string(), c.1))
        };
        let is = |s: &str, d: f32| Some((s.to_string(), d));
        let two = "<img src=a srcset='b 2x, c 3x'>";
        assert_eq!(
            (of(two, 1.0), of(two, 1.25), of(two, 1.5), of(two, 2.0)),
            (is("a", 1.0), is("a", 1.0), is("b", 2.0), is("b", 2.0))
        );
        assert_eq!(of("<img src=a srcset='s 500w, m 1000w, l 2000w' sizes=50vw>", 1.0), is("s", 1.0));
        assert_eq!(of("<img src=a srcset='s 500w, m 1000w, l 2000w'>", 2.0), is("l", 2.0));
        assert_eq!(of("<img srcset='x 1x'>", 2.0), is("x", 1.0));
        let p = "<picture><source media='(max-width: 500px)' srcset=m><source type=image/jxl srcset=j><source type=image/webp srcset='w 1x, v 2x'><img src=a></picture>";
        assert_eq!((of(p, 1.0), of(p, 2.0)), (is("w", 1.0), is("v", 2.0)));
        assert_eq!(
            (of("<img>", 1.0), of("<img srcset=' , '>", 1.0), of("<img src=a srcset=','>", 1.0)),
            (None, None, is("a", 1.0))
        );
    }
}
