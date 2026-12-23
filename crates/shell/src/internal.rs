//! Built-in pages and address bar parsing.

use crate::headless::rss_mb;
use fastshark_engine::{Engine, Page, Url, page};
use std::fmt::Write;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

pub const START: &str = "fastshark://start";

pub fn start_url() -> Url {
    Url::parse(START).expect("constant address")
}

/// Loads any address, including the built-in ones.
pub fn open(engine: &Engine, url: &Url) -> Result<Arc<Page>, String> {
    if url.scheme() != "fastshark" {
        return page::load(engine, url);
    }
    match url.host_str() {
        Some("start") => Ok(page::from_html(engine, url, include_str!("start.html"))),
        Some("memory") => Ok(page::from_html(engine, url, &memory_page(engine))),
        _ => Err("Nincs ilyen beépített oldal.".into()),
    }
}

/// Turns what the user typed into an address or a web search.
pub fn address_to_url(input: &str) -> Url {
    let s = input.trim();
    if s.is_empty() {
        return start_url();
    }
    if (s.contains("://") || s.starts_with("data:"))
        && let Ok(u) = Url::parse(s)
    {
        return u;
    }
    if let Ok(path) = Path::new(s).canonicalize()
        && path.is_file()
        && let Ok(u) = Url::from_file_path(path)
    {
        return u;
    }
    let host = s.split(['/', '?', '#']).next().unwrap_or_default();
    let name = host.split(':').next().unwrap_or_default();
    let local = name == "localhost" || name.parse::<std::net::Ipv4Addr>().is_ok();
    let looks_like_host = local || name.contains('.') && !name.starts_with('.') && !name.ends_with('.');
    if looks_like_host && !s.contains(char::is_whitespace) {
        let scheme = if local { "http" } else { "https" };
        if let Ok(u) = Url::parse(&format!("{scheme}://{s}")) {
            return u;
        }
    }
    // This search page works without scripts.
    let mut u = Url::parse("https://html.duckduckgo.com/html/").expect("constant address");
    u.query_pairs_mut().append_pair("q", s);
    u
}

fn mb(bytes: usize) -> String {
    format!("{:.2} MB", bytes as f64 / 1048576.0)
}

fn memory_page(engine: &Engine) -> String {
    let mut rows = String::new();
    let mut total = [0usize; 5];
    for site in engine.store.live() {
        let pages = site.pages.live();
        let mut css = 0;
        let (mut docs, mut layouts) = (0, 0);
        for p in &pages {
            let (d, embedded, l) = p.memory();
            css += embedded;
            docs += d;
            layouts += l;
        }
        css += site.sheets.live().iter().map(|s| s.memory()).sum::<usize>();
        let images: usize = site.images.live().iter().map(|i| i.memory()).sum::<usize>() + site.vectors.memory();
        let fonts: usize = site.fonts.live().iter().map(|f| f.memory()).sum();
        if pages.is_empty() {
            continue;
        }
        let _ = write!(
            rows,
            "<tr><td>{}<td>{}<td>{}<td>{}<td>{}<td>{}<td>{}",
            site.key,
            pages.len(),
            mb(docs),
            mb(css),
            mb(layouts),
            mb(images),
            mb(fonts)
        );
        for (t, v) in total.iter_mut().zip([docs, css, layouts, images, fonts]) {
            *t += v;
        }
    }
    if rows.is_empty() {
        rows.push_str("<tr><td colspan=7>Nincs megnyitott weboldal.");
    }
    let (words, glyphs, glyph_bytes) = engine.fonts.stats();
    let (bitmaps, bitmap_bytes) = engine.images.stats();
    let c = &engine.store.counters;
    let n = |a: &std::sync::atomic::AtomicU64| a.load(Ordering::Relaxed);
    format!(
        include_str!("memory.html"),
        rss = format_args!("{:.1} MB", rss_mb()),
        rows = rows,
        docs = mb(total[0]),
        css = mb(total[1]),
        layouts = mb(total[2]),
        images = mb(total[3]),
        fonts = mb(total[4]),
        bitmaps = bitmaps,
        bitmap_bytes = mb(bitmap_bytes),
        words = words,
        glyphs = glyphs,
        glyph_bytes = mb(glyph_bytes),
        hits = n(&c.hits),
        same = n(&c.same_bytes),
        misses = n(&c.misses),
        requests = n(&engine.net.requests),
        bytes = mb(n(&engine.net.bytes) as usize),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        let a = |s: &str| address_to_url(s).to_string();
        assert_eq!(a("example.com/x?y"), "https://example.com/x?y");
        assert_eq!(a("localhost:3000"), "http://localhost:3000/");
        assert_eq!(a("http://a.hu"), "http://a.hu/");
        assert_eq!(a("  "), START);
        assert_eq!(a("mi az a cápa"), "https://html.duckduckgo.com/html/?q=mi+az+a+c%C3%A1pa");
        assert_eq!(a("node.js tutorial"), "https://html.duckduckgo.com/html/?q=node.js+tutorial");
    }
}
