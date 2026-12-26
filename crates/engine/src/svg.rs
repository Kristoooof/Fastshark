//! SVG: turns an `<svg>` element of the page into a standalone document that
//! can be drawn like any other image, with the page's CSS applied.

use crate::css::color;
use crate::css::syntax::parse_values;
use crate::dom::{Document, NodeId};
use crate::fast::{HashMap, HashSet};
use crate::image::ImageData;
use crate::layout::Resources;
use crate::style::StyleTree;
use sha2::{Digest, Sha256};
use std::fmt::Write;
use std::sync::{Arc, Mutex, PoisonError, Weak};

/// CSS properties that only matter inside SVG and are passed on as text.
pub const PROPERTIES: [&str; 14] = [
    "fill",
    "stroke",
    "stroke-width",
    "stroke-linecap",
    "stroke-linejoin",
    "stroke-dasharray",
    "stroke-dashoffset",
    "stroke-opacity",
    "stroke-miterlimit",
    "fill-opacity",
    "fill-rule",
    "clip-rule",
    "stop-color",
    "stop-opacity",
];

pub type Props = Vec<(&'static str, Arc<str>)>;

/// Rewrites colours the SVG renderer does not know (`oklch()`…).
pub fn value(name: &str, raw: &str) -> Option<Arc<str>> {
    if matches!(name, "fill" | "stroke" | "stop-color") {
        if let Some((id, rest)) = reference(raw) {
            // What to use if there is no such thing.
            let other = value(name, rest).filter(|v| !v.starts_with("url("));
            return Some(
                format!("url(#{id}){}{}", if other.is_some() { " " } else { "" }, other.unwrap_or_default()).into(),
            );
        }
        if raw.trim().eq_ignore_ascii_case("none") {
            return Some("none".into());
        }
        let v = parse_values(raw);
        return match v.first()? {
            c if color::parse(c) == Some(None) => Some("currentColor".into()),
            c => match color::parse(c) {
                Some(Some(c)) => Some(css_color(c).into()),
                _ => None,
            },
        };
    }
    let ok = raw.chars().all(|c| c.is_ascii_alphanumeric() || " .,-%".contains(c));
    ok.then(|| raw.trim().into())
}

/// `url("#icon") red` → (`icon`, ` red`).
fn reference(raw: &str) -> Option<(&str, &str)> {
    let (inside, rest) = raw.trim_start().strip_prefix("url(")?.split_once(')')?;
    let id = inside.trim().trim_matches(['"', '\'']).trim().strip_prefix('#')?;
    Some((id, rest)).filter(|r| !r.0.is_empty())
}

fn css_color(c: color::Color) -> String {
    let [r, g, b] = [16, 8, 0].map(|s| c.0 >> s & 255);
    if c.alpha() == 255 {
        format!("#{r:02x}{g:02x}{b:02x}")
    } else {
        format!("rgba({r},{g},{b},{:.3})", c.alpha() as f32 / 255.0)
    }
}

/// Inline icons, shared between all pages of a site.
#[derive(Default)]
pub struct Vectors(Mutex<HashMap<[u8; 32], Weak<ImageData>>>);

impl Vectors {
    /// `moves` tells that the next picture will be another one.
    /// `free`: it shows more of itself in a larger box, instead of a larger picture.
    pub fn get(&self, source: String, moves: bool, free: bool) -> Option<Arc<ImageData>> {
        let key = Sha256::digest(&source).into();
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(i) = all.get(&key).and_then(Weak::upgrade) {
            return Some(i);
        }
        if all.len() >= 256 && all.len().is_power_of_two() {
            all.retain(|_, i| i.strong_count() > 0);
        }
        let i = Arc::new(ImageData::new(source.into_bytes())?.hurried(moves).free(free));
        all.insert(key, Arc::downgrade(&i));
        Some(i)
    }

    pub fn memory(&self) -> usize {
        let all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.values().filter_map(Weak::upgrade).map(|i| i.memory()).sum()
    }
}

/// The HTML parser lower-cases names, SVG is case-sensitive.
fn tag_name(t: &str) -> &str {
    const MIXED: [&str; 36] = [
        "linearGradient",
        "radialGradient",
        "clipPath",
        "foreignObject",
        "textPath",
        "animateMotion",
        "animateTransform",
        "feBlend",
        "feColorMatrix",
        "feComponentTransfer",
        "feComposite",
        "feConvolveMatrix",
        "feDiffuseLighting",
        "feDisplacementMap",
        "feDistantLight",
        "feDropShadow",
        "feFlood",
        "feFuncA",
        "feFuncB",
        "feFuncG",
        "feFuncR",
        "feGaussianBlur",
        "feImage",
        "feMerge",
        "feMergeNode",
        "feMorphology",
        "feOffset",
        "fePointLight",
        "feSpecularLighting",
        "feSpotLight",
        "feTile",
        "feTurbulence",
        "glyphRef",
        "altGlyph",
        "altGlyphDef",
        "altGlyphItem",
    ];
    MIXED.iter().find(|m| m.eq_ignore_ascii_case(t)).copied().unwrap_or(t)
}

fn attr_name(a: &str) -> &str {
    const MIXED: [&str; 38] = [
        "viewBox",
        "preserveAspectRatio",
        "gradientUnits",
        "gradientTransform",
        "spreadMethod",
        "patternUnits",
        "patternContentUnits",
        "patternTransform",
        "clipPathUnits",
        "maskUnits",
        "maskContentUnits",
        "markerWidth",
        "markerHeight",
        "markerUnits",
        "refX",
        "refY",
        "filterUnits",
        "primitiveUnits",
        "stdDeviation",
        "baseFrequency",
        "numOctaves",
        "stitchTiles",
        "tableValues",
        "kernelMatrix",
        "kernelUnitLength",
        "edgeMode",
        "surfaceScale",
        "specularConstant",
        "specularExponent",
        "diffuseConstant",
        "limitingConeAngle",
        "pointsAtX",
        "pointsAtY",
        "pointsAtZ",
        "xChannelSelector",
        "yChannelSelector",
        "pathLength",
        "startOffset",
    ];
    MIXED.iter().find(|m| m.eq_ignore_ascii_case(a)).copied().unwrap_or(a)
}

fn escape(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '"' => out.push_str("&quot;"),
            c if c.is_control() && !c.is_whitespace() => {}
            c => out.push(c),
        }
    }
}

struct Writer<'a> {
    styles: &'a StyleTree,
    resources: &'a Resources<'a>,
    out: String,
    /// Names already present, and names some `<use>` still needs. The file is
    /// empty for the page itself.
    ids: HashSet<(String, String)>,
    wanted: Vec<(String, String)>,
}

/// Where nodes are copied from. Sprite files carry no page styles.
#[derive(Clone, Copy)]
struct Source<'a> {
    doc: &'a Document,
    file: &'a str,
}

/// Markup of a standalone SVG document. `size` replaces its own dimensions.
pub fn serialize(doc: &Document, styles: &StyleTree, resources: &Resources, id: NodeId, size: (f32, f32)) -> String {
    let mut w = Writer { styles, resources, out: String::new(), ids: HashSet::default(), wanted: Vec::new() };
    let page = Source { doc, file: "" };
    let _ = write!(
        w.out,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" width=\"{}\" height=\"{}\"",
        size.0, size.1
    );
    if doc.attr(id, "viewbox").is_none() {
        let _ = write!(w.out, " viewBox=\"0 0 {} {}\"", size.0, size.1);
    }
    w.attributes(page, id, true);
    w.out.push('>');
    doc.children(id).for_each(|c| w.node(page, c, 0));
    // Icons often point to a sprite sheet elsewhere in the page.
    let mut rounds = 0;
    while let Some((file, name)) = w.wanted.pop() {
        rounds += 1;
        if rounds > 200 || !w.ids.insert((file.clone(), name.clone())) {
            continue;
        }
        let source = match resources.sprites.get(&*file) {
            _ if file.is_empty() => page,
            Some(d) => Source { doc: d, file: &file },
            None => continue,
        };
        let target = source.doc.descendants(Document::ROOT).find(|n| source.doc.attr(*n, "id") == Some(&name));
        if let Some(t) = target {
            w.out.push_str("<defs>");
            w.node(source, t, 0);
            w.out.push_str("</defs>");
        }
    }
    w.out.push_str("</svg>");
    w.out
}

/// `sprite.svg#icon` → (`sprite.svg`, `icon`).
pub fn split_reference(href: &str) -> Option<(&str, &str)> {
    href.trim().split_once('#').filter(|(_, id)| !id.is_empty())
}

impl Writer<'_> {
    fn attributes(&mut self, from: Source, id: NodeId, root: bool) {
        let doc = from.doc;
        let style = self.styles.get(id).filter(|_| from.file.is_empty()).cloned();
        for (n, v) in doc.attrs(id) {
            let plain = n.starts_with(|c: char| c.is_ascii_alphabetic())
                && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
            let skip = matches!(n, "class" | "xmlns" | "color")
                || n == "style" && from.file.is_empty()
                || root && matches!(n, "width" | "height" | "x" | "y")
                || n.starts_with("data-")
                || n.starts_with("aria-")
                || n.starts_with("on");
            if skip || !(plain || n == "xlink:href") {
                continue;
            }
            let mut value = v.to_string();
            if v.contains("var(") {
                match style.as_ref().and_then(|s| s.resolve_vars(v)) {
                    Some(v) => value = v,
                    None => continue,
                }
            }
            if n == "id" {
                self.ids.insert((from.file.to_string(), v.to_string()));
            }
            if matches!(n, "href" | "xlink:href") {
                match doc.tag(id) {
                    Some("image") => {
                        // The drawing is self-contained, so the pixels go in.
                        let Some(data) = self.resources.images.get(v) else { continue };
                        value = data.data_url();
                    }
                    _ => {
                        if let Some((file, name)) = split_reference(v) {
                            let file = if file.is_empty() { from.file } else { file };
                            self.wanted.push((file.to_string(), name.to_string()));
                            value = format!("#{name}");
                        }
                    }
                }
            }
            if let Some((name, _)) = reference(&value) {
                self.wanted.push((from.file.to_string(), name.to_string()));
            }
            let _ = write!(self.out, " {}=\"", attr_name(n));
            escape(&value, &mut self.out);
            self.out.push('"');
        }
        let Some(s) = style else { return };
        let mut css = String::new();
        if root && let Some(inherited) = &s.svg {
            for (n, v) in inherited.iter().filter(|(n, _)| doc.attr(id, n).is_none()) {
                let _ = write!(css, "{n}:{v};");
            }
        }
        for (n, v) in s.svg_own.iter().flat_map(|p| p.iter()) {
            let _ = write!(css, "{n}:{v};");
        }
        let used = s.svg_own.iter().flat_map(|p| p.iter()).chain(s.svg.iter().filter(|_| root).flat_map(|p| p.iter()));
        for (name, _) in used.filter_map(|(_, v)| reference(v)) {
            self.wanted.push((String::new(), name.to_string()));
        }
        if !root && s.opacity < 1.0 {
            let _ = write!(css, "opacity:{};", s.opacity);
        }
        if s.hidden {
            css.push_str("visibility:hidden;");
        }
        let _ = write!(self.out, " color=\"{}\"", css_color(s.color));
        if !css.is_empty() {
            self.out.push_str(" style=\"");
            escape(&css, &mut self.out);
            self.out.push('"');
        }
    }

    fn node(&mut self, from: Source, id: NodeId, depth: u32) {
        let Some(tag) = from.doc.tag(id) else {
            if let Some(t) = from.doc.text(id) {
                escape(t, &mut self.out);
            }
            return;
        };
        let style = self.styles.get(id).filter(|_| from.file.is_empty());
        let hidden = style.is_some_and(|s| s.display == crate::css::property::Display::None);
        let shape = tag.bytes().all(|b| b.is_ascii_alphanumeric());
        // `<symbol>` content counts as hidden in HTML terms, but is used by reference.
        let skip = matches!(tag, "style" | "script" | "title" | "desc" | "metadata" | "foreignobject" | "animate");
        if depth > 64 || !shape || skip || hidden && !matches!(tag, "symbol" | "defs") {
            return;
        }
        let name = tag_name(tag);
        let _ = write!(self.out, "<{name}");
        self.attributes(from, id, false);
        self.out.push('>');
        from.doc.children(id).for_each(|c| self.node(from, c, depth + 1));
        let _ = write!(self.out, "</{name}>");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::sheet::{Stylesheet, Viewport};
    use crate::{html, style};

    fn convert(src: &str, css: &str) -> String {
        let doc = html::parse(src);
        let v = Viewport { width: 100.0, height: 100.0 };
        let styles = style::compute(&doc, &[Arc::new(Stylesheet::parse(css, None))], v, &Default::default());
        let sprite = Arc::new(html::parse("<svg><symbol id=far><path d='M7 7'/></symbol></svg>"));
        let resources =
            Resources { sprites: Arc::new(HashMap::from_iter([("s.svg".into(), sprite)])), ..Default::default() };
        serialize(&doc, &styles, &resources, doc.find("svg").expect("svg"), (24.0, 24.0))
    }

    #[test]
    fn page_styles_reach_the_drawing() {
        let s = convert(
            "<div><svg viewbox='0 0 24 24' @click='x' data-a=1><lineargradient id=g gradientunits=userSpaceOnUse /><path class=p d='M0 0' fill=red /></svg></div>",
            "div{color:#00ff00;stroke:currentColor} .p{fill:oklch(0 0 0)}",
        );
        assert!(s.contains("viewBox=\"0 0 24 24\"") && s.contains("<linearGradient id=\"g\" gradientUnits="), "{s}");
        assert!(s.contains("color=\"#00ff00\" style=\"stroke:currentColor;\""), "{s}");
        assert!(s.contains("fill=\"red\" color=\"#00ff00\" style=\"fill:#000000;\""), "{s}");
        assert!(!s.contains("@click") && !s.contains("data-a"));
        assert!(ImageData::new(s.into_bytes()).is_some());
    }

    #[test]
    fn sprites_are_embedded() {
        let s = convert("<svg><use href='#i' /></svg><svg hidden><symbol id=i><path d='M1 1'/></symbol></svg>", "");
        assert!(s.contains("<defs><symbol id=\"i\"") && s.contains("d=\"M1 1\""), "{s}");
        let s = convert("<svg><use href='s.svg#far' /></svg>", "");
        assert!(s.contains("href=\"#far\"") && s.contains("d=\"M7 7\""), "{s}");
        let s = convert("<svg><path fill='var(--x,#abc)' /></svg>", "");
        assert!(s.contains("fill=\"#abc\""), "{s}");
        // Colours of another drawing, and one that is used if there are none.
        let s = convert(
            "<svg><path class=a /><path fill='url(#g) red' /></svg><svg><linearGradient id=h x1=3 /><linearGradient id=g href='#h' /></svg>",
            ".a{fill:url(\"#g\") red}",
        );
        assert!(s.contains("style=\"fill:url(#g) #ff0000;\"") && s.contains("fill=\"url(#g) red\""), "{s}");
        assert!(s.contains("<defs><linearGradient id=\"g\"") && s.contains("<linearGradient id=\"h\""), "{s}");
    }
}
