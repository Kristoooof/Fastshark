//! Pages: everything loaded for one document, shared by all tabs showing it.

use crate::css::property::Display;
use crate::css::sheet::{MediaQuery, Stylesheet, Viewport};
use crate::dom::{Document, NodeId};
use crate::image::{ImageCache, ImageData};
use crate::layout::{Images, Layout, layout};
use crate::net::{Kind, Net, Response};
use crate::store::{Fetched, Site, Store};
use crate::text::FontContext;
use crate::{STACK_SIZE, html, style};
use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;
use url::Url;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Process-wide services. One instance serves every tab.
pub struct Engine {
    pub fonts: FontContext,
    pub images: Arc<ImageCache>,
    pub store: Store,
    pub net: Net,
}

impl Engine {
    /// `image_budget` limits the decoded pixels kept in memory, in bytes.
    pub fn new(image_budget: usize) -> Engine {
        Engine {
            fonts: FontContext::new(),
            images: ImageCache::new(image_budget),
            store: Store::default(),
            net: Net::new(),
        }
    }
}

type Sheets = Vec<(Arc<Stylesheet>, MediaQuery)>;

pub struct Page {
    pub url: Url,
    pub title: String,
    pub doc: Document,
    base: Url,
    sheets: Sheets,
    images: Mutex<PageImages>,
    /// Layouts in use by some tab, one per viewport size.
    layouts: Mutex<Vec<(u64, Weak<Layout>)>>,
    /// Keeps the shared store of this site alive.
    pub site: Arc<Site>,
}

#[derive(Default)]
struct PageImages {
    loaded: Images,
    requested: HashSet<NodeId>,
    /// Grows with every loaded batch, which makes older layouts outdated.
    version: u64,
}

/// What a tab shows.
#[derive(Clone)]
pub struct View {
    pub page: Arc<Page>,
    pub layout: Arc<Layout>,
    version: u64,
}

impl View {
    /// Whether images arrived since this layout was made.
    pub fn is_outdated(&self) -> bool {
        lock(&self.page.images).version != self.version
    }
}

pub fn load(engine: &Engine, url: &Url) -> Result<Arc<Page>, String> {
    let site = engine.store.site(url);
    // The fragment only matters for scrolling, not for the content.
    let mut key = url.clone();
    key.set_fragment(None);
    let page = site.pages.get(
        key.as_str(),
        &engine.store.counters,
        || {
            let mut r = engine.net.get(&key, Kind::Document)?;
            // Documents are always asked for again; only equal bytes are shared.
            Ok(Fetched { body: std::mem::take(&mut r.body), fresh_for: Duration::ZERO, meta: r })
        },
        |body, r| {
            // A redirect may lead to another site, whose store then applies.
            let site =
                if crate::store::site_key(&r.url) == site.key { site.clone() } else { engine.store.site(&r.url) };
            let source = to_html(&r, body)?;
            Ok(build(engine, r.url, &source, site))
        },
    )?;
    Ok(page)
}

/// A page from markup that did not come from the network.
pub fn from_html(engine: &Engine, url: &Url, source: &str) -> Arc<Page> {
    Arc::new(build(engine, url.clone(), source, engine.store.site(url)))
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

pub fn error_page(engine: &Engine, url: &Url, why: &str) -> Arc<Page> {
    let html = format!(
        "<!doctype html><title>Nem sikerült megnyitni</title><style>body{{font:16px/1.5 system-ui;max-width:560px;\
         margin:80px auto;padding:0 20px;color:#222}}h1{{font-size:24px}}code{{color:#666;overflow-wrap:anywhere}}</style>\
         <h1>Az oldal nem érhető el</h1><p>{}</p><p><code>{}</code></p>",
        escape(why),
        escape(url.as_str())
    );
    from_html(engine, url, &html)
}

/// Wraps other content types into a document.
fn to_html(r: &Response, body: Vec<u8>) -> Result<String, String> {
    let mime = r.content_type.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    match mime.as_str() {
        "" | "text/html" | "application/xhtml+xml" => {
            if body.is_empty() && r.status >= 400 {
                return Err(format!("A kiszolgáló hibát jelzett: {}", r.status));
            }
            Ok(decode(&body, &r.content_type))
        }
        m if m.starts_with("image/") => Ok(format!(
            "<!doctype html><title>{0}</title><body style='margin:0;background:#1a1a1a;text-align:center'>\
             <img src=\"{0}\" style='max-width:100%'>",
            escape(r.url.as_str())
        )),
        m if m.starts_with("text/") || m.ends_with("json") || m.ends_with("javascript") || m.ends_with("xml") => {
            Ok(format!(
                "<!doctype html><title>{}</title><pre style='white-space:pre-wrap;overflow-wrap:anywhere'>{}</pre>",
                escape(r.url.as_str()),
                escape(&decode(&body, &r.content_type))
            ))
        }
        m => Err(format!("Ezt a tartalomtípust még nem tudom megjeleníteni: {m}")),
    }
}

/// Encoding by byte order mark, header, `<meta>`, and finally by content.
fn decode(body: &[u8], content_type: &str) -> String {
    let label = |s: &str| {
        let lower = s.to_ascii_lowercase();
        let rest = &s[lower.find("charset=")? + 8..];
        let rest = rest.trim_start_matches(['"', '\'']);
        let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || "-_:.".contains(c))).unwrap_or(rest.len());
        encoding_rs::Encoding::for_label(&rest.as_bytes()[..end])
    };
    let head = String::from_utf8_lossy(&body[..body.len().min(2048)]);
    let enc = label(content_type).or_else(|| label(&head)).unwrap_or_else(|| {
        if std::str::from_utf8(body).is_ok() { encoding_rs::UTF_8 } else { encoding_rs::WINDOWS_1252 }
    });
    enc.decode(body).0.into_owned()
}

/// Runs `f` on every item with a few threads, keeping the order of results.
fn parallel<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    const WORKERS: usize = 6;
    if items.len() <= 1 {
        return items.iter().map(f).collect();
    }
    let next = AtomicUsize::new(0);
    let results: Vec<Mutex<Option<R>>> = items.iter().map(|_| Mutex::new(None)).collect();
    std::thread::scope(|s| {
        for _ in 0..WORKERS.min(items.len()) {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = items.get(i) else { break };
                    let r = f(item);
                    *lock(&results[i]) = Some(r);
                }
            });
        }
    });
    results.into_iter().filter_map(|m| m.into_inner().unwrap_or_else(PoisonError::into_inner)).collect()
}

/// Subresource address: resolved, and never less secure than the page.
fn resolve(base: &Url, page: &Url, href: &str) -> Option<Url> {
    let mut u = base.join(href.trim()).ok()?;
    if u.scheme() == "file" && page.scheme() != "file" {
        return None; // web pages must not look at local files
    }
    if page.scheme() == "https" && u.scheme() == "http" {
        u.set_scheme("https").ok()?;
    }
    u.set_fragment(None);
    Some(u)
}

enum SheetSource {
    Inline(String),
    Link(Url),
}

fn build(engine: &Engine, url: Url, source: &str, site: Arc<Site>) -> Page {
    let doc = html::parse(source);
    let base = doc
        .descendants(Document::ROOT)
        .find(|n| doc.tag(*n) == Some("base"))
        .and_then(|n| url.join(doc.attr(n, "href")?).ok())
        .unwrap_or_else(|| url.clone());
    let mut sources = Vec::new();
    for n in doc.descendants(Document::ROOT) {
        let query = || MediaQuery::parse(doc.attr(n, "media").unwrap_or_default());
        match doc.tag(n) {
            Some("style") => sources.push((SheetSource::Inline(doc.text_content(n)), query())),
            Some("link") => {
                let rel = doc.attr(n, "rel").unwrap_or_default().to_ascii_lowercase();
                let has = |r: &str| rel.split_ascii_whitespace().any(|x| x == r);
                if has("stylesheet")
                    && !has("alternate")
                    && doc.attr(n, "disabled").is_none()
                    && let Some(u) = doc.attr(n, "href").and_then(|h| resolve(&base, &url, h))
                {
                    sources.push((SheetSource::Link(u), query()));
                }
            }
            _ => {}
        }
    }
    let sheets = parallel(&sources, |(s, q)| load_sheet(engine, &site, &url, &base, s, q, 0)).concat();
    Page {
        title: doc.title().unwrap_or_default(),
        doc,
        url,
        base,
        sheets,
        images: Mutex::default(),
        layouts: Mutex::default(),
        site,
    }
}

/// The sheet preceded by everything it imports.
fn load_sheet(
    engine: &Engine,
    site: &Site,
    page: &Url,
    base: &Url,
    source: &SheetSource,
    query: &MediaQuery,
    depth: u32,
) -> Sheets {
    // Print styles are never needed, so do not even download them.
    if *query == MediaQuery::parse("print") {
        return Vec::new();
    }
    let (sheet, base) = match source {
        SheetSource::Inline(css) => (Arc::new(Stylesheet::parse(css)), base.clone()),
        SheetSource::Link(u) => {
            let fetch = || {
                let r = engine.net.get(u, Kind::Style)?;
                if r.status >= 400 {
                    return Err(format!("{}: {}", u, r.status));
                }
                Ok(Fetched { body: r.body, fresh_for: r.fresh_for, meta: r.content_type })
            };
            let build = |body: Vec<u8>, ct: String| {
                if ct.starts_with("text/html") {
                    return Err("nem stíluslap".to_string());
                }
                Ok(Stylesheet::parse(&decode(&body, &ct)))
            };
            match site.sheets.get(u.as_str(), &engine.store.counters, fetch, build) {
                Ok(s) => (s, u.clone()),
                Err(_) => return Vec::new(),
            }
        }
    };
    let mut out = Vec::new();
    if depth < 4 {
        for (href, q) in &sheet.imports {
            if let Some(u) = resolve(&base, page, href) {
                let q = MediaQuery::All(vec![query.clone(), q.clone()]);
                out.extend(load_sheet(engine, site, page, &base, &SheetSource::Link(u), &q, depth + 1));
            }
        }
    }
    out.push((sheet, query.clone()));
    out
}

impl Page {
    /// Address a link points to.
    pub fn link(&self, node: NodeId) -> Option<Url> {
        let a = self.doc.closest(node, "a")?;
        self.base.join(self.doc.attr(a, "href")?.trim()).ok()
    }

    /// Element that `#name` refers to.
    pub fn anchor(&self, name: &str) -> Option<NodeId> {
        self.doc.descendants(Document::ROOT).find(|n| {
            self.doc.attr(*n, "id") == Some(name)
                || self.doc.tag(*n) == Some("a") && self.doc.attr(*n, "name") == Some(name)
        })
    }

    fn styles(&self, v: Viewport) -> style::StyleTree {
        let sheets: Vec<_> = self.sheets.iter().filter(|(_, q)| q.matches(v)).map(|(s, _)| s.clone()).collect();
        style::compute(&self.doc, &sheets, v)
    }

    /// The layout for a viewport; tabs of the same size get the same one.
    pub fn view(self: &Arc<Self>, engine: &Engine, v: Viewport) -> View {
        let (images, version) = {
            let i = lock(&self.images);
            (i.loaded.clone(), i.version)
        };
        let key = (v.width.to_bits() as u64) << 32 | v.height.to_bits() as u64;
        let key = key ^ version.rotate_left(48);
        let mut layouts = lock(&self.layouts);
        layouts.retain(|(_, l)| l.strong_count() > 0);
        if let Some(l) = layouts.iter().find(|(k, _)| *k == key).and_then(|(_, l)| l.upgrade()) {
            return View { page: self.clone(), layout: l, version };
        }
        // On its own thread: deep markup needs more stack than the UI thread
        // may have, and a bug in here must not take the browser down.
        let result = std::thread::scope(|s| {
            let work = || layout(&self.doc, &self.styles(v), &images, v, &engine.fonts);
            let thread = std::thread::Builder::new().name("layout".into()).stack_size(STACK_SIZE).spawn_scoped(s, work);
            thread.ok().and_then(|t| t.join().ok())
        });
        let l = Arc::new(result.unwrap_or_else(|| {
            let doc = html::parse("<p>Az oldal elrendezése közben hiba történt.");
            layout(&doc, &style::compute(&doc, &[], v), &Images::new(), v, &engine.fonts)
        }));
        layouts.push((key, Arc::downgrade(&l)));
        View { page: self.clone(), layout: l, version }
    }

    /// Downloads the images that are visible at this viewport size. Returns
    /// whether anything new arrived. `progress` runs after every image.
    pub fn load_images(&self, engine: &Engine, v: Viewport, progress: impl Fn() + Sync) -> bool {
        let styles = self.styles(v);
        let mut wanted: Vec<(NodeId, Url)> = Vec::new();
        {
            let mut images = lock(&self.images);
            for n in self.doc.descendants(Document::ROOT) {
                let is_img = self.doc.tag(n) == Some("img");
                if !is_img || styles.get(n).is_none_or(|s| s.display == Display::None) {
                    continue;
                }
                let src = self.doc.attr(n, "src").filter(|s| !s.trim().is_empty());
                // Without `src`, any candidate of `srcset` is better than nothing.
                let src = src.or_else(|| self.doc.attr(n, "srcset")?.split_ascii_whitespace().next());
                if let Some(u) = src.and_then(|s| resolve(&self.base, &self.url, s))
                    && images.requested.insert(n)
                {
                    wanted.push((n, u));
                }
            }
        }
        let new = AtomicUsize::new(0);
        parallel(&wanted, |(node, url)| {
            let fetch = || {
                let r = engine.net.get(url, Kind::Image)?;
                Ok(Fetched { body: r.body, fresh_for: r.fresh_for, meta: () })
            };
            let build = |body, ()| ImageData::new(body).ok_or_else(|| "ismeretlen képformátum".to_string());
            if let Ok(i) = self.site.images.get(url.as_str(), &engine.store.counters, fetch, build) {
                let mut images = lock(&self.images);
                images.loaded.insert(*node, i);
                images.version += 1;
                drop(images);
                new.fetch_add(1, Ordering::Relaxed);
                progress();
            }
        });
        new.into_inner() > 0
    }

    /// `(document, embedded styles, layouts)` in bytes. Linked sheets and
    /// images belong to the site and are not included.
    pub fn memory(&self) -> (usize, usize, usize) {
        let embedded = self.sheets.iter().filter(|(s, _)| Arc::strong_count(s) == 1).map(|(s, _)| s.memory()).sum();
        let layouts = lock(&self.layouts).iter().filter_map(|(_, l)| l.upgrade()).map(|l| l.memory()).sum();
        (self.doc.memory(), embedded, layouts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodings() {
        assert_eq!(decode("ő".as_bytes(), "text/html"), "ő");
        assert_eq!(decode(b"\xf5", "text/html; charset=iso-8859-2"), "ő");
        assert_eq!(decode(b"<meta charset=\"windows-1250\">\xf5", ""), "<meta charset=\"windows-1250\">ő");
        assert_eq!(decode(b"\xe9", ""), "é");
    }

    #[test]
    fn subresources_cannot_leave_the_web() {
        let page = Url::parse("https://a.com/x/").expect("url");
        assert!(resolve(&page, &page, "file:///etc/passwd").is_none());
        assert_eq!(resolve(&page, &page, "http://b.com/i.png").expect("url").as_str(), "https://b.com/i.png");
        assert_eq!(resolve(&page, &page, "../y#z").expect("url").as_str(), "https://a.com/y");
    }

    #[test]
    fn parallel_keeps_order() {
        let v: Vec<u32> = (0..100).collect();
        assert_eq!(parallel(&v, |x| x * 2), v.iter().map(|x| x * 2).collect::<Vec<_>>());
    }

    #[test]
    fn tabs_share_pages_and_layouts() {
        let dir = std::env::temp_dir().join(format!("fastshark-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let file = dir.join("a.html");
        std::fs::write(&file, "<style>p{color:red}</style><p>x").expect("write");
        let url = Url::from_file_path(&file).expect("url");
        let e = Engine::new(1 << 20);
        let v = Viewport { width: 300.0, height: 200.0 };
        let (a, b) = (load(&e, &url).expect("a"), load(&e, &url).expect("b"));
        assert!(Arc::ptr_eq(&a, &b));
        let (va, vb) = (a.view(&e, v), b.view(&e, v));
        assert!(Arc::ptr_eq(&va.layout, &vb.layout));
        std::fs::write(&file, "<p>changed").expect("write");
        assert!(!Arc::ptr_eq(&a, &load(&e, &url).expect("c")));
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }
}
