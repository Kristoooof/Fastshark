//! Pages: everything loaded for one document, shared by all tabs showing it.

use crate::css::background::Image;
use crate::css::property::Display;
use crate::css::selector::Traits;
use crate::css::sheet::FontFace;
use crate::css::sheet::{MediaQuery, Room, Stylesheet, Viewport};
use crate::css::words::{SHAPE, Word};
use crate::dom::{Document, DomBuilder, NodeId};
use crate::fast::{HashMap, HashSet};
use crate::image::{ImageCache, ImageData};
use crate::layout::Scrolls;
use crate::layout::{Kept, Layout, Resources, image_source, layout, layout_again};
use crate::media::sound::Mixer;
use crate::motion::Animator;
use crate::net::{Credentials, Error, Fetch, Kind, Net, Peek, Post, Request, Response, Sink};
use crate::rules::{Asker, Rules, What};
use crate::script;
use crate::script::{Preloaded, preload};
use crate::select::Text;
use crate::services::Who;
use crate::state::State;
use crate::store::{Fetched, Site, Store};
use crate::style::StyleTree;
use crate::text::{FontContext, FontData, FontSet, PageFonts, WebFont};
use crate::{STACK_SIZE, html, style};
use encoding_rs::Encoding;
use std::cell::Cell;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};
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
    /// `localStorage` of all sites.
    pub storage: Arc<crate::script::storage::Storage>,
    /// Files of databases.
    pub depot: Arc<crate::depot::Depot>,
    pub services: crate::services::Services,
    /// All sound of this process.
    pub mixer: Arc<Mixer>,
    /// The voices of the system, if there are any.
    pub speech: Option<Arc<dyn crate::speech::Speech>>,
    /// For threads that go on by themselves, see `shared`.
    me: OnceLock<Weak<Engine>>,
}

impl Engine {
    /// Lets pages load their scripts ahead of time.
    pub fn shared(self) -> Arc<Engine> {
        let e = Arc::new(self);
        let _ = e.me.set(Arc::downgrade(&e));
        e
    }

    pub fn me(&self) -> Option<Arc<Engine>> {
        self.me.get()?.upgrade()
    }

    /// Something that a page needs, from its service worker or the network.
    pub fn get(&self, r: &Request) -> Result<Response, Error> {
        let served = self.me().and_then(|me| self.services.get(&me, r));
        served.unwrap_or_else(|| self.net.get(r))
    }

    /// The same for a script.
    pub fn fetch(&self, who: Who, f: &Fetch, sink: &mut Sink) -> Result<(), String> {
        let served = self.me().and_then(|me| self.services.fetch(&me, who, f, sink));
        served.unwrap_or_else(|| self.net.fetch(f, sink))
    }

    /// `image_budget` limits the decoded pixels kept in memory, in bytes.
    pub fn new(image_budget: usize) -> Engine {
        Engine::with_fonts(image_budget, FontContext::new())
    }

    pub fn with_fonts(image_budget: usize, fonts: FontContext) -> Engine {
        Engine {
            fonts,
            images: ImageCache::new(image_budget),
            store: Store::default(),
            net: Net::default(),
            storage: Arc::default(),
            depot: Arc::default(),
            services: Default::default(),
            mixer: Mixer::new(None),
            speech: None,
            me: OnceLock::new(),
        }
    }
}

/// Stylesheets in order, with the condition they apply under.
pub type Sheets = Vec<(Arc<Stylesheet>, MediaQuery)>;

pub struct Page {
    pub url: Url,
    pub title: String,
    pub doc: Arc<Document>,
    /// The answer to a submitted form; asking again would submit it again.
    pub posted: bool,
    /// `<meta http-equiv=refresh>`: seconds to wait and where to go.
    pub refresh: Option<(f32, Url)>,
    /// Forms are sent in the encoding of the page.
    pub encoding: &'static Encoding,
    /// The content type, if it is a kind of XML.
    pub xml: Option<&'static str>,
    /// The same for something else that is shown inside of a page.
    pub mime: Option<Box<str>>,
    pub base: Url,
    /// What it forbids itself.
    pub rules: Arc<Rules>,
    sheets: Sheets,
    /// Those of shadow trees, by their top.
    shadows: Vec<(NodeId, Sheets)>,
    /// The same by the elements they come from, with [`SheetSource::key`].
    parts: Vec<(NodeId, u64, Sheets)>,
    /// Also in the hands of the versions that a script makes of the page.
    loaded: Arc<Mutex<Loaded>>,
    /// Layouts in use by some tab, one per viewport size.
    layouts: Mutex<Vec<(u64, Weak<Layout>)>>,
    pub preloaded: Preloaded,
    /// Keeps the shared store of this site alive.
    pub site: Arc<Site>,
}

#[derive(Default)]
struct Loaded {
    images: Arc<HashMap<Arc<str>, Arc<ImageData>>>,
    failed: HashSet<Arc<str>>,
    /// Those of other sites that the page asks for openly, so that it may look
    /// at them, and those that it got that way.
    asked: HashSet<Arc<str>>,
    open: HashSet<Arc<str>>,
    sprites: Arc<HashMap<Arc<str>, Arc<Document>>>,
    /// Font files by address, with the rule that asked for them.
    fonts: Vec<(FontFace, Arc<FontData>)>,
    fonts_failed: HashSet<String>,
    font_set: Option<Arc<FontSet>>,
    requested: HashSet<Wanted>,
    /// Grows with every loaded resource, which makes older layouts outdated.
    version: u64,
}

/// The characters of a text, one bit for each.
#[derive(Default)]
struct Chars(Vec<u64>);

impl Chars {
    fn add(&mut self, t: &str) {
        for c in t.chars() {
            let (at, bit) = (c as usize / 64, c as usize % 64);
            if at >= self.0.len() {
                self.0.resize(at + 1, 0);
            }
            self.0[at] |= 1 << bit;
        }
    }

    fn iter(&self) -> impl Iterator<Item = char> {
        let bits = |w: u64| (0..64).filter(move |b| w >> b & 1 == 1);
        let all = self.0.iter().zip(0u32..).flat_map(move |(w, i)| bits(*w).map(move |b| i * 64 + b));
        all.filter_map(char::from_u32)
    }

    fn has_one(&self, from: u32, to: u32) -> bool {
        let (first, last) = (from as usize / 64, to as usize / 64);
        let inside = |(i, w): (usize, &u64)| {
            let low = if i == first { u64::MAX << (from % 64) } else { u64::MAX };
            let high = if i == last { u64::MAX >> (63 - to % 64) } else { u64::MAX };
            w & low & high != 0
        };
        from <= to && self.0.iter().enumerate().skip(first).take(last - first + 1).any(inside)
    }
}

/// The size of the screen in CSS pixels, if anybody has said so.
static SCREEN: Mutex<Option<(f32, f32)>> = Mutex::new(None);

pub fn set_screen(size: Option<(f32, f32)>) {
    *SCREEN.lock().unwrap_or_else(PoisonError::into_inner) = size.filter(|s| s.0 >= 1.0 && s.1 >= 1.0);
}

pub fn screen() -> Option<(f32, f32)> {
    *SCREEN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Device pixels for one of the pages.
static DENSITY: AtomicU32 = AtomicU32::new(1f32.to_bits());

pub fn set_density(scale: f32) {
    DENSITY.store(scale.to_bits(), Ordering::Relaxed);
}

pub fn density() -> f32 {
    f32::from_bits(DENSITY.load(Ordering::Relaxed))
}

/// A resource, by its address as it is written in the page.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Wanted {
    Image(Arc<str>),
    Font(String),
    Sprite(Arc<str>),
}

/// The addresses of the pictures around and behind a box.
pub fn images_of(s: &style::ComputedStyle) -> impl Iterator<Item = &Arc<str>> {
    let frame = s.frame.iter().filter_map(|f| if let Image::Url(u) = &f.source { Some(u) } else { None });
    [&s.layers, &s.mask]
        .into_iter()
        .flatten()
        .flat_map(|l| l.urls())
        .chain(frame)
        .chain(s.words.own_text(Word::ListImage))
        .chain(s.words.own_text(Word::ShapeImage))
}

/// What a tab shows.
#[derive(Clone)]
pub struct View {
    pub page: Arc<Page>,
    pub layout: Arc<Layout>,
    pub state: Arc<State>,
    /// Time the layout took; slow pages do not follow every mouse move.
    pub cost: Duration,
    /// What became necessary by the actions of the user or a script.
    pub missing: Arc<[(Wanted, Url)]>,
    version: u64,
}

impl View {
    /// The same page with a layout that only looks a bit different.
    pub fn with_layout(&self, l: Layout) -> View {
        View { layout: Arc::new(l), missing: Arc::default(), ..self.clone() }
    }

    /// The words on the screen, for selecting and searching.
    pub fn text(&self, scroll: f32, scrolls: &Scrolls) -> Text {
        Text::new(&self.layout, (-crate::layout::left_of(scrolls), scroll), scrolls)
    }

    pub fn with_fonts<T>(&self, engine: &Engine, f: impl FnOnce(&PageFonts) -> T) -> T {
        let set = lock(&self.page.loaded).font_set.clone();
        f(&PageFonts { context: &engine.fonts, set: set.as_ref() })
    }

    /// Changes with every image or font that arrives.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Whether images or fonts arrived since this layout was made.
    pub fn is_outdated(&self) -> bool {
        lock(&self.page.loaded).version != self.version
    }
}

/// Going somewhere.
#[derive(Clone, Debug)]
pub struct Navigation {
    pub url: Url,
    pub post: Option<Arc<Post>>,
    /// The page with the link or form; `None` when the user typed the address.
    pub referrer: Option<Url>,
    pub reload: bool,
    /// What a script wants to find in the new entry of the history.
    pub saved: Vec<u8>,
}

impl From<Url> for Navigation {
    fn from(url: Url) -> Navigation {
        Navigation { url, post: None, referrer: None, reload: false, saved: Vec::new() }
    }
}

/// Asks for the document. Which site it belongs to is only known afterwards,
/// as it may have been moved.
pub fn request(net: &Net, to: &Navigation) -> Result<Response, Error> {
    request_for(net, to, None)
}

/// The same, see [`Net::get_watched`].
pub fn request_watched(net: &Net, to: &Navigation, peek: Peek) -> Result<Response, Error> {
    net.get_watched(&document(to, None), Some(peek))
}

/// The same for a page in a frame. `partition` belongs to the page of the tab.
pub fn request_for(net: &Net, to: &Navigation, partition: Option<&str>) -> Result<Response, Error> {
    net.get(&document(to, partition))
}

/// Documents are always asked for again; only equal bytes are shared.
fn document<'a>(to: &'a Navigation, partition: Option<&'a str>) -> Request<'a> {
    Request {
        url: &to.url,
        kind: Kind::Document,
        referrer: to.referrer.as_ref(),
        partition,
        post: to.post.as_deref(),
        reload: to.reload,
        save: false,
    }
}

/// Keeps in the store what was loaded ahead of time, and the store itself.
pub struct Foreseen {
    _site: Arc<Site>,
    _sheets: Vec<Sheets>,
    _scripts: Preloaded,
}

/// Loads the files that the beginning of a page mentions, while the rest of the
/// page is still on its way.
pub fn foresee(engine: &Engine, url: &Url, content_type: &str, start: &[u8]) -> Option<Foreseen> {
    let mime = content_type.split(';').next().unwrap_or_default().trim();
    if !mime.is_empty() && !mime.eq_ignore_ascii_case("text/html") {
        return None;
    }
    let mut url = url.clone();
    url.set_fragment(None);
    let site = engine.store.site(&url);
    let doc = html::parse(&decode(start, content_type).0);
    let base = base_of(&doc, &url, &Rules::default());
    let _scripts = preload(engine, &site, &url, &base, &doc);
    let all = doc.descendants(Document::ROOT);
    let sources: Vec<SheetSource> =
        all.filter_map(|n| sheet_source(&doc, n, &base, &url, None)).filter(|s| !s.is_inline()).collect();
    let _sheets = parallel(&sources, |s| s.load(engine, &site, &url, &base, &Rules::default()));
    Some(Foreseen { _site: site, _sheets, _scripts })
}

/// What relative addresses in a page refer to.
pub fn base_of(doc: &Document, url: &Url, rules: &Rules) -> Url {
    doc.descendants(Document::ROOT)
        .find(|n| doc.tag(*n) == Some("base"))
        .and_then(|n| url.join(doc.attr(n, "href")?).ok())
        .filter(|u| rules.allows(What::Base, u))
        .unwrap_or_else(|| url.clone())
}

pub fn load(engine: &Engine, to: &Navigation) -> Result<Arc<Page>, Error> {
    open(engine, request(&engine.net, to)?)
}

/// Makes a page of what the server sent.
pub fn open(engine: &Engine, mut r: Response) -> Result<Arc<Page>, Error> {
    // A redirect may have led to another site, whose store then applies.
    let site = engine.store.site(&r.url);
    // The fragment only matters for scrolling, not for the content.
    r.url.set_fragment(None);
    let body = std::mem::take(&mut r.body);
    let (source, encoding) = to_html(&r, &body)?;
    let xml = xml_kind(&r);
    let mime = r.content_type.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    let mime = Some(mime).filter(|m| !matches!(&**m, "" | "text/html") && xml.is_none()).map(Into::into);
    let rules = Rules::new(&r.url, &r.rules.0, &r.rules.1);
    if r.posted {
        // Answers to forms are personal: never shared, not even between tabs.
        let mut page = build(engine, r.url, &source, encoding, site, xml, rules.into());
        (page.posted, page.mime) = (true, mime);
        return Ok(Arc::new(page));
    }
    let key = [r.url.as_str(), &r.rules.0, &r.rules.1].join("\0");
    site.clone().pages.get(
        &key,
        &engine.store.counters,
        || Ok(Fetched { body, fresh_for: Duration::ZERO, meta: r }),
        |_, r| Ok(Page { mime, ..build(engine, r.url, &source, encoding, site, xml, rules.into()) }),
    )
}

/// The same for something that a script made. `like` tells whose it is.
pub fn open_at(engine: &Engine, r: Response, like: &Url, rules: Arc<Rules>) -> Arc<Page> {
    let html = to_html(&r, &r.body).map(|h| h.0).unwrap_or_else(|e| error_html(&r.url, &e.to_string()));
    let mut page = build(engine, like.clone(), &html, encoding_rs::UTF_8, engine.store.site(like), xml_kind(&r), rules);
    page.url = r.url;
    Arc::new(page)
}

/// An answer that no server gave.
pub fn made(url: Url, content_type: &str, body: Vec<u8>) -> Response {
    let content_type = content_type.to_string();
    Response {
        url,
        posted: false,
        status: 200,
        content_type,
        body,
        fresh_for: Duration::ZERO,
        framing: String::new(),
        rules: Default::default(),
        apart: false,
    }
}

/// A page from markup that did not come from the network.
pub fn from_html(engine: &Engine, url: &Url, source: &str) -> Arc<Page> {
    with_rules(engine, url, source, Rules::new(url, "", "").into())
}

/// The same for a page that has to keep to the rules of another one.
pub fn with_rules(engine: &Engine, url: &Url, source: &str, rules: Arc<Rules>) -> Arc<Page> {
    Arc::new(build(engine, url.clone(), source, encoding_rs::UTF_8, engine.store.site(url), None, rules))
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

pub fn error_page(engine: &Engine, url: &Url, why: &str) -> Arc<Page> {
    from_html(engine, url, &error_html(url, why))
}

/// What is shown instead of a page that could not be loaded.
pub fn error_html(url: &Url, why: &str) -> String {
    format!(
        "<!doctype html><title>Nem sikerült megnyitni</title><style>body{{font:16px/1.5 system-ui;max-width:560px;\
         margin:80px auto;padding:0 20px;color:#222}}h1{{font-size:24px}}code{{color:#666;overflow-wrap:anywhere}}</style>\
         <h1>Az oldal nem érhető el</h1><p>{}</p><p><code>{}</code></p>",
        escape(why),
        escape(url.as_str())
    )
}

/// Whether an answer is a document of XML, and of which kind.
fn xml_kind(r: &Response) -> Option<&'static str> {
    let mime = r.content_type.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    const KINDS: [&str; 4] = ["application/xhtml+xml", "image/svg+xml", "application/xml", "text/xml"];
    KINDS.into_iter().find(|k| **k == *mime).or_else(|| mime.ends_with("+xml").then_some("application/xml"))
}

/// Reads XML. What is wrong with it becomes the document.
fn read_xml(source: &str) -> Document {
    let mut d = DomBuilder::new();
    match crate::xml::parse(&mut d, Document::ROOT, source) {
        Ok(()) => d.finish(),
        Err(m) => {
            let what = escape(m.what);
            html::parse(&format!(
                "<body><parsererror style='display:block;white-space:pre;border:2px solid #c77;padding:0 1em;margin:1em;\
                 background:#fdd;color:black'><h3>Hibás XML-dokumentum</h3><div>error on line {}: {what}</div></parsererror>",
                m.line
            ))
        }
    }
}

/// Wraps other content types into a document.
fn to_html(r: &Response, body: &[u8]) -> Result<(String, &'static Encoding), Error> {
    let mime = r.content_type.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    match mime.as_str() {
        "" | "text/html" => {
            if body.is_empty() && r.status >= 400 {
                return Err(format!("A kiszolgáló hibát jelzett: {}", r.status).into());
            }
            Ok(decode(body, &r.content_type))
        }
        _ if xml_kind(r).is_some() => Ok(decode(body, &r.content_type)),
        m if m.starts_with("image/") => Ok((
            format!(
                "<!doctype html><title>{0}</title><body style='margin:0;background:#1a1a1a;text-align:center'>\
                 <img src=\"{0}\" style='max-width:100%'>",
                escape(r.url.as_str())
            ),
            encoding_rs::UTF_8,
        )),
        _ if crate::net::is_film(&r.content_type) => Ok((
            format!(
                "<!doctype html><title>{0}</title><body style='margin:0;background:#000;height:100vh;display:flex'>\
                 <video src=\"{0}\" controls autoplay style='margin:auto;max-width:100%;max-height:100%'></video>",
                escape(r.url.as_str())
            ),
            encoding_rs::UTF_8,
        )),
        m if m.starts_with("text/") || m.ends_with("json") || m.ends_with("javascript") || m.ends_with("xml") => {
            let (text, encoding) = decode(body, &r.content_type);
            let html = format!(
                "<!doctype html><title>{}</title><pre style='white-space:pre-wrap;overflow-wrap:anywhere'>{}</pre>",
                escape(r.url.as_str()),
                escape(&text)
            );
            Ok((html, encoding))
        }
        m => Err(format!("Ezt a tartalomtípust nem tudom megjeleníteni: {m}").into()),
    }
}

/// Encoding by byte order mark, header, `<meta>`, and finally by content.
pub fn decode(body: &[u8], content_type: &str) -> (String, &'static Encoding) {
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
    let (text, used, _) = enc.decode(body);
    (text.into_owned(), used)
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
pub fn resolve(base: &Url, page: &Url, href: &str) -> Option<Url> {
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

/// The same for a page, which may be opened at a certain place.
pub fn resolve_place(base: &Url, page: &Url, href: &str) -> Option<Url> {
    let mut u = resolve(base, page, href)?;
    u.set_fragment(base.join(href.trim()).ok()?.fragment());
    Some(u)
}

/// The page's own address decides what it may open, not its `<base>`.
fn refresh(doc: &Document, page: &Url, base: &Url) -> Option<(f32, Url)> {
    let is_refresh = |n: &NodeId| {
        doc.tag(*n) == Some("meta") && doc.attr(*n, "http-equiv").is_some_and(|v| v.eq_ignore_ascii_case("refresh"))
    };
    let meta = doc.descendants(Document::ROOT).find(is_refresh)?;
    let content = doc.attr(meta, "content")?;
    let Some((delay, rest)) = content.split_once([';', ',']) else {
        // Without an address the page itself is loaded again.
        return Some((content.trim().parse::<f32>().ok()?.max(1.0), page.clone()));
    };
    let rest = rest.trim();
    let target = match rest.get(..3) {
        Some(p) if p.eq_ignore_ascii_case("url") => rest[3..].trim_start().strip_prefix('=')?.trim(),
        _ => rest,
    };
    let url = base.join(target.trim_matches(['"', '\''])).ok()?;
    let allowed = matches!(url.scheme(), "http" | "https") || url.scheme() == page.scheme();
    allowed.then_some((delay.trim().parse::<f32>().ok()?.max(0.0), url))
}

/// A `<style>` or `<link>` element with its condition.
pub enum SheetSource {
    Inline(String, MediaQuery),
    Link(Url, MediaQuery),
}

/// The stylesheet an element stands for. `rules` replace its own text.
pub fn sheet_source(doc: &Document, n: NodeId, base: &Url, page: &Url, rules: Option<String>) -> Option<SheetSource> {
    let query = || MediaQuery::parse(doc.attr(n, "media").unwrap_or_default());
    match doc.tag(n)? {
        "style" => Some(SheetSource::Inline(rules.unwrap_or_else(|| doc.text_content(n)), query())),
        "link" => {
            let rel = doc.attr(n, "rel").unwrap_or_default().to_ascii_lowercase();
            let has = |r: &str| rel.split_ascii_whitespace().any(|x| x == r);
            if !has("stylesheet") || has("alternate") || doc.attr(n, "disabled").is_some() {
                return None;
            }
            if let Some(rules) = rules {
                return Some(SheetSource::Inline(rules, query()));
            }
            Some(SheetSource::Link(resolve(base, page, doc.attr(n, "href")?)?, query()))
        }
        _ => None,
    }
}

impl SheetSource {
    pub fn is_inline(&self) -> bool {
        matches!(self, SheetSource::Inline(..))
    }

    /// Different for every other content.
    pub fn key(&self) -> u64 {
        let mut h = std::hash::DefaultHasher::new();
        match self {
            SheetSource::Inline(s, q) => (0, s.as_str(), format!("{q:?}")).hash(&mut h),
            SheetSource::Link(u, q) => (1, u.as_str(), format!("{q:?}")).hash(&mut h),
        }
        h.finish()
    }

    /// What an element brings along, if the page allows it.
    pub fn is_allowed(&self, rules: &Rules, doc: &Document, n: NodeId, written: bool) -> bool {
        let who = Asker { place: Some((doc, n)), written };
        match self {
            SheetSource::Inline(text, _) => rules.allows_text(What::Style, who, text),
            SheetSource::Link(url, _) => rules.allows_for(What::Style, who, url),
        }
    }

    pub fn load(&self, engine: &Engine, site: &Site, page: &Url, base: &Url, rules: &Rules) -> Sheets {
        load_sheet(engine, site, (page, rules), base, self, 0)
    }
}

/// Sorts sheets by the tree that their element is in.
pub fn by_tree<'a>(
    doc: &Document,
    parts: impl Iterator<Item = (NodeId, &'a Sheets)>,
) -> (Sheets, Vec<(NodeId, Sheets)>) {
    let (mut own, mut shadows): (Sheets, Vec<(NodeId, Sheets)>) = (Vec::new(), Vec::new());
    for (n, sheets) in parts {
        let to = match if doc.has_shadows() { doc.top(n) } else { Document::ROOT } {
            Document::ROOT => &mut own,
            top => match shadows.iter().position(|s| s.0 == top) {
                Some(i) => &mut shadows[i].1,
                None => {
                    shadows.push((top, Vec::new()));
                    &mut shadows.last_mut().unwrap_or_else(|| unreachable!("just added")).1
                }
            },
        };
        to.extend(sheets.iter().cloned());
    }
    (own, shadows)
}

fn build(
    engine: &Engine,
    url: Url,
    source: &str,
    encoding: &'static Encoding,
    site: Arc<Site>,
    xml: Option<&'static str>,
    rules: Arc<Rules>,
) -> Page {
    let doc = if xml.is_some() { read_xml(source) } else { html::parse(source) };
    doc.descendants(Document::ROOT).take(300).for_each(|n| rules.look_at(&doc, n));
    let base = base_of(&doc, &url, &rules);
    let preloaded = preload(engine, &site, &url, &base, &doc);
    let all = doc.deep(Document::ROOT).into_iter();
    let sources: Vec<(NodeId, SheetSource)> =
        all.filter_map(|n| Some((n, sheet_source(&doc, n, &base, &url, None)?))).collect();
    let loaded = parallel(&sources, |(n, s)| {
        if s.is_allowed(&rules, &doc, *n, true) { s.load(engine, &site, &url, &base, &rules) } else { Vec::new() }
    });
    let parts: Vec<(NodeId, u64, Sheets)> = sources.iter().zip(loaded).map(|((n, s), l)| (*n, s.key(), l)).collect();
    let (sheets, shadows) = by_tree(&doc, parts.iter().map(|(n, _, l)| (*n, l)));
    Page {
        posted: false,
        refresh: refresh(&doc, &url, &base).map(|(s, u)| (s.min(86_400.0), u)),
        encoding,
        xml,
        mime: None,
        title: doc.title().unwrap_or_default(),
        doc: Arc::new(doc),
        url,
        base,
        rules,
        sheets,
        shadows,
        parts,
        loaded: Arc::default(),
        layouts: Mutex::default(),
        preloaded,
        site,
    }
}

impl Page {
    /// The text of a sheet that the page has loaded.
    pub fn sheet_text(&self, engine: &Engine, url: &Url) -> Option<String> {
        let r = engine.get(&subresource(url, Kind::Style, &self.url, &self.site)).ok()?;
        (r.status < 400).then(|| decode(&r.body, &r.content_type).0)
    }
}

fn subresource<'a>(url: &'a Url, kind: Kind, page: &'a Url, site: &'a Site) -> Request<'a> {
    Request {
        url,
        kind,
        referrer: Some(page),
        partition: Some(&site.partition),
        post: None,
        reload: false,
        save: false,
    }
}

/// The sheet preceded by everything it imports.
fn load_sheet(
    engine: &Engine,
    site: &Site,
    (page, rules): (&Url, &Rules),
    base: &Url,
    source: &SheetSource,
    depth: u32,
) -> Sheets {
    let (SheetSource::Inline(_, query) | SheetSource::Link(_, query)) = source;
    // Print styles are never needed, so do not even download them.
    if *query == MediaQuery::parse("print") {
        return Vec::new();
    }
    let (sheet, base) = match source {
        SheetSource::Inline(css, _) => (Arc::new(Stylesheet::parse(css, Some(base))), base.clone()),
        SheetSource::Link(u, _) => {
            let (start, got) = (Instant::now(), Cell::default());
            let fetch = || {
                let r = engine.get(&subresource(u, Kind::Style, page, site))?;
                got.set((r.status, r.body.len()));
                if r.status >= 400 {
                    return Err(format!("{}: {}", u, r.status).into());
                }
                Ok(Fetched { body: r.body, fresh_for: r.fresh_for, meta: r.content_type })
            };
            let build = |body: Vec<u8>, ct: String| {
                if ct.starts_with("text/html") {
                    return Err("nem stíluslap".to_string().into());
                }
                Ok(Stylesheet::parse(&decode(&body, &ct).0, Some(u)))
            };
            let result = site.sheets.get(u.as_str(), &engine.store.counters, fetch, build);
            site.loaded(page, u, "link", start, got.get());
            match result {
                Ok(s) => (s, u.clone()),
                Err(_) => return Vec::new(),
            }
        }
    };
    let mut out = Vec::new();
    if depth < 4 {
        for (href, q) in &sheet.imports {
            if let Some(u) = resolve(&base, page, href)
                && rules.allows(What::Style, &u)
            {
                let q = MediaQuery::All(vec![query.clone(), q.clone()]);
                out.extend(load_sheet(engine, site, (page, rules), &base, &SheetSource::Link(u, q), depth + 1));
            }
        }
    }
    out.push((sheet, query.clone()));
    out
}

impl Page {
    /// Whether moving the mouse or the focus between these elements can change
    /// how the page looks.
    pub fn reacts_to(&self, a: Option<NodeId>, b: Option<NodeId>) -> bool {
        let chain = |n: Option<NodeId>| n.into_iter().flat_map(|n| crate::flat::outward(&self.doc, n));
        let changed: Vec<NodeId> = chain(a)
            .filter(|n| !chain(b).any(|m| m == *n))
            .chain(chain(b).filter(|n| !chain(a).any(|m| m == *n)))
            .filter(|n| self.doc.is_element(*n))
            .collect();
        let mut selectors = self.all_sheets().flat_map(|(s, _)| s.dynamic_selectors());
        !changed.is_empty() && selectors.any(|s| changed.iter().any(|n| s.reacts_to(&self.doc, *n)))
    }

    /// Where submitting the form around `id` leads.
    pub fn submit(&self, state: &State, id: NodeId) -> Option<Navigation> {
        let (url, post) = state.submit(&self.doc, &self.base, self.encoding, id)?;
        Some(Navigation {
            url,
            post: post.map(Arc::new),
            referrer: Some(self.url.clone()),
            reload: false,
            saved: Vec::new(),
        })
    }

    /// Address a link points to.
    pub fn link(&self, node: NodeId) -> Option<Url> {
        let a = crate::flat::outward(&self.doc, node).find(|n| self.doc.tag(*n) == Some("a"))?;
        self.base.join(self.doc.attr(a, "href")?.trim()).ok()
    }

    /// Element that `#name` refers to.
    pub fn anchor(&self, name: &str) -> Option<NodeId> {
        self.doc.descendants(Document::ROOT).find(|n| {
            self.doc.attr(*n, "id") == Some(name)
                || self.doc.tag(*n) == Some("a") && self.doc.attr(*n, "name") == Some(name)
        })
    }

    pub fn styles(&self, v: Viewport, state: &State) -> StyleTree {
        // Where scripts run, animations are about to begin; elsewhere they are
        // shown as they end.
        let mut animator = Animator::default();
        let animator = script::is_needed(self).then_some(&mut animator);
        style::compute_again(&self.doc, &self.scopes(v), v, state, None, animator).0
    }

    /// Whether anything moves without a script doing it.
    pub fn moves(&self) -> bool {
        self.all_sheets().any(|(s, _)| s.moves)
    }

    fn all_sheets(&self) -> impl Iterator<Item = &(Arc<Stylesheet>, MediaQuery)> {
        self.sheets.iter().chain(self.shadows.iter().flat_map(|(_, l)| l))
    }

    fn scopes(&self, v: Viewport) -> style::Scopes {
        let active = |l: &Sheets| l.iter().filter(|(_, q)| q.matches(v)).map(|(s, _)| s.clone()).collect();
        let shadows = self.shadows.iter().map(|(n, l)| (*n, active(l))).collect();
        style::Scopes { document: active(&self.sheets), shadows }
    }

    /// Styles after a change, with the elements that look different.
    /// See `style::update`.
    pub fn update_styles(
        &self,
        tree: &mut StyleTree,
        v: Viewport,
        state: &State,
        dirty: &style::Dirty,
        animator: &mut Animator,
    ) -> Option<Vec<NodeId>> {
        style::update(tree, &self.doc, &self.scopes(v), v, state, dirty, Some(animator))
    }

    /// Finds the words that a script marks, and how they look.
    pub fn light(
        &self,
        layout: &Layout,
        tree: &StyleTree,
        v: Viewport,
        state: &State,
        marked: &[crate::select::Marked],
    ) -> crate::select::Lit {
        let text = Text::new(layout, (0.0, 0.0), &Scrolls::default());
        text.lit(&self.doc, marked, |wanted| {
            style::highlights(tree, &self.doc, &self.scopes(v), v, state, wanted.iter().copied())
        })
    }

    /// See `style::hidden_styles`.
    pub fn hidden_styles(
        &self,
        tree: &StyleTree,
        v: Viewport,
        state: &State,
        known: &mut crate::fast::HashMap<NodeId, Arc<style::ComputedStyle>>,
        id: NodeId,
    ) {
        style::hidden_styles(tree, &self.doc, &self.scopes(v), v, state, known, id);
    }

    /// See `style::reached_by_sheets`.
    pub fn reached_by_sheets(&self, tree: &StyleTree, v: Viewport, state: &State) -> Option<Vec<NodeId>> {
        style::reached_by_sheets(tree, &self.doc, &self.scopes(v), v, state)
    }

    pub fn styles_again(
        &self,
        v: Viewport,
        state: &State,
        before: Option<(&StyleTree, &style::Dirty)>,
        animator: &mut Animator,
    ) -> (StyleTree, Vec<NodeId>) {
        style::compute_again(&self.doc, &self.scopes(v), v, state, before, Some(animator))
    }

    /// What the selectors of the page look at.
    pub fn traits(&self) -> Traits {
        let mut all = Traits::default();
        // Many trees often have the same sheets.
        let mut seen = crate::fast::HashSet::default();
        for (s, _) in self.all_sheets().filter(|(s, _)| seen.insert(Arc::as_ptr(s) as usize)) {
            all.add(&s.traits);
        }
        all.index();
        all
    }

    /// The same page after a script changed it. Everything that is loaded
    /// already is used again.
    pub fn changed(
        &self,
        doc: Arc<Document>,
        (sheets, shadows): (Sheets, Vec<(NodeId, Sheets)>),
        url: Url,
        base: Url,
    ) -> Page {
        Page {
            preloaded: self.preloaded.clone(),
            url,
            title: doc.title().unwrap_or_default(),
            doc,
            posted: self.posted,
            refresh: None,
            encoding: self.encoding,
            xml: self.xml,
            mime: self.mime.clone(),
            base,
            rules: self.rules.clone(),
            sheets,
            shadows,
            parts: Vec::new(),
            loaded: self.loaded.clone(),
            layouts: Mutex::default(),
            site: self.site.clone(),
        }
    }

    /// Changes with every image or font that arrives.
    pub fn version(&self) -> u64 {
        lock(&self.loaded).version
    }

    pub fn parts(&self) -> Vec<(NodeId, u64, Sheets)> {
        self.parts.clone()
    }

    /// Notes that an element has `crossorigin`, before its picture is loaded.
    /// Returns whether it has to be loaded again because it was asked for
    /// without that before.
    pub fn ask_openly(&self, doc: &Document, n: NodeId, source: &str) -> bool {
        if doc.attr(n, "crossorigin").is_some()
            && let Some(u) = resolve(&self.base, &self.url, source)
            && matches!(u.scheme(), "http" | "https")
            && u.origin() != self.url.origin()
        {
            let mut l = lock(&self.loaded);
            if l.asked.insert(source.into()) {
                l.failed.remove(source);
                return l.requested.remove(&Wanted::Image(source.into()));
            }
        }
        false
    }

    /// Whether another site has allowed the page to look at this picture.
    pub fn is_open(&self, source: &str) -> bool {
        lock(&self.loaded).open.contains(source)
    }

    pub fn image(&self, source: &str) -> Option<Arc<ImageData>> {
        lock(&self.loaded).images.get(source).cloned()
    }

    /// Adds a picture that did not come from the net; `None` if it is broken.
    pub fn put_image(&self, source: &Arc<str>, image: Option<ImageData>) {
        let mut l = lock(&self.loaded);
        l.requested.insert(Wanted::Image(source.clone()));
        match image {
            Some(i) => drop(Arc::make_mut(&mut l.images).insert(source.clone(), Arc::new(i))),
            None => drop(l.failed.insert(source.clone())),
        }
        l.version += 1;
    }

    /// The file for the rules with this address; `None` if it is broken.
    pub fn put_font(&self, source: &str, data: Option<Arc<FontData>>) {
        let mut l = lock(&self.loaded);
        l.requested.insert(Wanted::Font(source.into()));
        let Some(data) = data else {
            l.fonts_failed.insert(source.into());
            return;
        };
        let rules = self.all_sheets().flat_map(|(s, _)| &s.fonts).filter(|f| f.sources[0] == *source);
        l.fonts.extend(rules.map(|f| (f.clone(), data.clone())));
        let fonts = l.fonts.iter().map(|(f, d)| WebFont { family: f.family.clone(), cut: f.cut, data: d.clone() });
        let palettes = self.all_sheets().flat_map(|(s, _)| &s.palettes).cloned().collect();
        l.font_set = Some(FontSet::new(fonts.collect(), palettes));
        l.version += 1;
    }

    /// All rules for fonts, and how far each is: not wanted yet, on its way,
    /// here, or broken.
    pub fn font_faces(&self) -> Vec<(FontFace, &'static str)> {
        let l = lock(&self.loaded);
        let state = |f: &FontFace| {
            let source = &f.sources[0];
            if l.fonts_failed.contains(source) {
                "error"
            } else if l.fonts.iter().any(|(o, _)| o.sources[0] == *source) {
                "loaded"
            } else if l.requested.contains(&Wanted::Font(source.clone())) {
                "loading"
            } else {
                "unloaded"
            }
        };
        self.all_sheets().flat_map(|(s, _)| &s.fonts).map(|f| (f.clone(), state(f))).collect()
    }

    pub fn fonts(&self) -> Option<Arc<FontSet>> {
        lock(&self.loaded).font_set.clone()
    }

    pub fn image_failed(&self, source: &str) -> bool {
        lock(&self.loaded).failed.contains(source)
    }

    /// Resources and a number that changes with every one that arrives.
    fn resources(&self, state: &Arc<State>) -> (Resources<'_>, u64) {
        let l = lock(&self.loaded);
        let r = Resources {
            images: l.images.clone(),
            fonts: l.font_set.clone(),
            vectors: Some(&self.site.vectors),
            sprites: l.sprites.clone(),
            state: state.clone(),
        };
        (r, l.version)
    }

    /// The layout for a viewport; tabs of the same size get the same one.
    /// A page the user has touched is private to the tab.
    pub fn view(self: &Arc<Self>, engine: &Engine, v: Viewport, state: &Arc<State>) -> View {
        let private = !state.is_default();
        let version = lock(&self.loaded).version;
        let key = (v.width.to_bits() as u64) << 32 | v.height.to_bits() as u64;
        let key = key ^ version.rotate_left(48);
        let mut layouts = lock(&self.layouts);
        layouts.retain(|(_, l)| l.strong_count() > 0);
        if !private && let Some(l) = layouts.iter().find(|(k, _)| *k == key).and_then(|(_, l)| l.upgrade()) {
            return View {
                page: self.clone(),
                layout: l,
                state: state.clone(),
                cost: Duration::ZERO,
                missing: Arc::default(),
                version,
            };
        }
        // On its own thread: deep markup needs more stack than the UI thread
        // may have, and a bug in here must not take the browser down.
        let result = std::thread::scope(|s| {
            let work = || {
                let (mut state, mut left) = (state.clone(), 4);
                loop {
                    let styles = self.styles(v, &state);
                    let view = self.arrange(engine, v, &state, &styles);
                    match self.rooms(&styles, &view.layout).filter(|r| left > 0 && *r != state.rooms) {
                        Some(r) => Arc::make_mut(&mut state).rooms = r,
                        None => return view,
                    }
                    left -= 1;
                }
            };
            let thread = std::thread::Builder::new().name("layout".into()).stack_size(STACK_SIZE).spawn_scoped(s, work);
            thread.ok().and_then(|t| t.join().ok())
        });
        let view = result.unwrap_or_else(|| self.broken(engine, v, state));
        if !private && view.version == version {
            layouts.push((key, Arc::downgrade(&view.layout)));
        }
        view
    }

    /// How large the elements are that rules may ask for. `None` if none does.
    pub fn rooms(&self, styles: &StyleTree, layout: &Layout) -> Option<crate::fast::HashMap<NodeId, Room>> {
        if !self.all_sheets().any(|(s, _)| s.has_containers()) {
            return None;
        }
        let all: Vec<_> = styles.iter().filter(|(_, s)| s.container.is_some()).collect();
        let nodes: Vec<NodeId> = all.iter().map(|(n, _)| *n).collect();
        let mut above = HashSet::default();
        for n in &nodes {
            let mut way = std::iter::successors(Some(*n), |n| styles.flat.parent(&self.doc, *n));
            // The rest of the way is known then.
            while way.next().is_some_and(|n| above.insert(n)) {}
        }
        let above: Vec<NodeId> = above.into_iter().collect();
        let areas = layout.boxes_of(&nodes, &above, 0.0, &Default::default());
        let one = |(n, s): (NodeId, &Arc<style::ComputedStyle>)| {
            let a = areas.get(&n)?;
            let around = |i: usize, j: usize| a.borders[i] + a.borders[j] + a.padding[i] + a.padding[j];
            let size = Viewport { width: a.w - around(1, 3), height: a.h - around(0, 2) };
            let names = s.container_names.clone().unwrap_or_default();
            Some((n, Room { size, has_height: s.container == Some(true), names }))
        };
        Some(all.into_iter().filter_map(one).collect())
    }

    /// Lays the page out with styles that are known already.
    pub fn arrange(self: &Arc<Self>, engine: &Engine, v: Viewport, state: &Arc<State>, styles: &StyleTree) -> View {
        let view = self.arrange_again(engine, v, state, styles, None).0;
        View { missing: self.wanted(v, styles).into(), ..view }
    }

    /// The same, using what is left of the last layout.
    pub fn arrange_again(
        self: &Arc<Self>,
        engine: &Engine,
        v: Viewport,
        state: &Arc<State>,
        styles: &StyleTree,
        before: Option<(&Kept, &HashSet<NodeId>)>,
    ) -> (View, Kept) {
        let start = Instant::now();
        let (resources, version) = self.resources(state);
        let text = PageFonts { context: &engine.fonts, set: resources.fonts.as_ref() };
        let (l, kept) = layout_again(&self.doc, styles, &resources, v, &text, before);
        let (page, layout, state) = (self.clone(), Arc::new(l), state.clone());
        (View { page, layout, state, cost: start.elapsed(), missing: Arc::default(), version }, kept)
    }

    /// Shown when laying out the page fails.
    pub fn broken(self: &Arc<Self>, engine: &Engine, v: Viewport, state: &Arc<State>) -> View {
        let doc = html::parse("<p>Az oldal elrendezése közben hiba történt.");
        let styles = style::compute(&doc, &[], v, &State::default());
        let l = Arc::new(layout(&doc, &styles, &Resources::default(), v, &engine.fonts));
        let version = lock(&self.loaded).version;
        View {
            page: self.clone(),
            layout: l,
            state: state.clone(),
            cost: Duration::ZERO,
            missing: Arc::default(),
            version,
        }
    }

    /// Fonts the text of this page really uses, as `(address, rule)`.
    fn wanted_fonts(&self, v: Viewport, styles: &StyleTree) -> Vec<(Wanted, Url)> {
        let faces: Vec<&FontFace> =
            self.all_sheets().filter(|(_, q)| q.matches(v)).flat_map(|(s, _)| &s.fonts).collect();
        if faces.is_empty() {
            return Vec::new();
        }
        // Most often all of them are on their way already.
        if faces.iter().all(|f| lock(&self.loaded).requested.contains(&Wanted::Font(f.sources[0].clone()))) {
            return Vec::new();
        }
        let mut chars = Chars::default();
        for n in styles.flat.walk(&self.doc) {
            if let Some(t) = self.doc.text(n)
                && styles
                    .flat
                    .parent(&self.doc, n)
                    .and_then(|p| styles.get(p))
                    .is_some_and(|s| s.display != Display::None)
            {
                chars.add(t);
            }
        }
        styles.all_generated().for_each(|t| chars.add(t));
        // `text-transform` may need the other case.
        let mut other = String::new();
        chars.iter().for_each(|c| other.extend(c.to_uppercase().chain(c.to_lowercase())));
        chars.add(&other);
        // Whole pages share a few texts, so their addresses tell most apart.
        let mut same = crate::fast::HashSet::default();
        let is_new = |s: &style::ComputedStyle| {
            same.insert((s.font_family.as_ptr() as usize, s.font_weight, s.font_width.to_bits(), s.italic))
        };
        let mut is_new = is_new;
        let requests: HashSet<(Arc<str>, u16, u32, bool)> = styles
            .iter()
            .filter(|(_, s)| is_new(s))
            .map(|(_, s)| (s.font_family.clone(), s.font_weight, s.font_width.to_bits(), s.italic))
            .collect();
        let mut out = Vec::new();
        for (families, weight, width, italic) in requests {
            let width = f32::from_bits(width);
            for family in families.split(',') {
                let of = || faces.iter().filter(|f| &*f.family == family);
                let distance = |f: &FontFace| f.cut.distance((weight, width, italic));
                let Some(best) = of().map(|f| distance(f)).min() else { continue };
                for f in of().filter(|f| distance(f) == best) {
                    if (f.ranges.is_empty() || f.ranges.iter().any(|(a, b)| chars.has_one(*a, *b)))
                        && let Some(u) = resolve(&self.base, &self.url, &f.sources[0])
                    {
                        out.push((Wanted::Font(f.sources[0].clone()), u));
                    }
                }
            }
        }
        out
    }

    /// What the visible parts of the page need and nobody has asked for yet.
    pub(crate) fn wanted(&self, v: Viewport, styles: &StyleTree) -> Vec<(Wanted, Url)> {
        let mut wanted = self.wanted_fonts(v, styles);
        let mut seen: HashSet<&str> = HashSet::default();
        let mut image = |source: &str, seen: bool| {
            if seen {
                return;
            }
            // Reading an address takes longer than looking.
            let w = Wanted::Image(source.into());
            if !lock(&self.loaded).requested.contains(&w)
                && let Some(u) = resolve(&self.base, &self.url, source.strip_prefix(SHAPE).unwrap_or(source))
            {
                if source.starts_with(SHAPE)
                    && matches!(u.scheme(), "http" | "https")
                    && u.origin() != self.url.origin()
                {
                    lock(&self.loaded).asked.insert(source.into());
                }
                wanted.push((w, u));
            }
        };
        let mut sprites = Vec::new();
        for (n, s) in styles.iter().filter(|(_, s)| s.display != Display::None) {
            if matches!(self.doc.tag(n), Some("img" | "video"))
                && let Some(src) = image_source(&self.doc, n, v)
            {
                self.ask_openly(&self.doc, n, src);
                image(src, !seen.insert(src));
            }
            // Parts of inline drawings that live in other files.
            if let Some(tag @ ("use" | "image")) = self.doc.tag(n)
                && let Some(href) = self.doc.attr(n, "href").or_else(|| self.doc.attr(n, "xlink:href"))
            {
                if tag == "image" {
                    image(href, !seen.insert(href));
                } else if let Some((file, _)) = crate::svg::split_reference(href)
                    && !file.is_empty()
                    && let Some(u) = resolve(&self.base, &self.url, file)
                {
                    sprites.push((Wanted::Sprite(file.into()), u));
                }
            }
            for u in images_of(s) {
                image(u, !seen.insert(u));
            }
        }
        wanted.extend(sprites);
        let loaded = lock(&self.loaded);
        wanted.retain(|(w, _)| !loaded.requested.contains(w));
        wanted
    }

    /// Asks another site for a picture that scripts may look at.
    fn fetch_openly(&self, engine: &Engine, url: &Url) -> Result<Fetched<()>, Error> {
        let r = engine.net.fetch_whole(&Fetch {
            url: url.clone(),
            method: "GET".into(),
            headers: Vec::new(),
            body: None,
            credentials: Credentials::SameOrigin,
            cors: true,
            page: &self.url,
            partition: &self.site.partition,
            manner: Default::default(),
            brake: Default::default(),
        })?;
        if r.status >= 400 {
            return Err(format!("{url}: {}", r.status).into());
        }
        Ok(Fetched { body: r.body, fresh_for: Duration::from_secs(60), meta: () })
    }

    /// Downloads the images and fonts that are visible at this viewport size.
    /// Returns whether anything new arrived. `progress` runs after each one.
    pub fn load_resources(&self, engine: &Engine, v: Viewport, state: &State, progress: impl Fn() + Sync) -> bool {
        let styles = self.styles(v, state);
        self.load(engine, self.wanted(v, &styles), progress)
    }

    pub fn load(&self, engine: &Engine, mut wanted: Vec<(Wanted, Url)>, progress: impl Fn() + Sync) -> bool {
        {
            let mut loaded = lock(&self.loaded);
            wanted.retain(|(w, _)| loaded.requested.insert(w.clone()));
            wanted.retain(|(w, url)| {
                let what = if let Wanted::Font(_) = w { What::Font } else { What::Image };
                let allowed = self.rules.allows(what, url);
                match w {
                    Wanted::Image(source) if !allowed => {
                        loaded.failed.insert(source.clone());
                        loaded.version += 1;
                    }
                    Wanted::Font(source) if !allowed => drop(loaded.fonts_failed.insert(source.clone())),
                    _ => {}
                }
                allowed
            });
        }
        let new = AtomicUsize::new(0);
        parallel(&wanted, |(what, url)| {
            let (start, got) = (Instant::now(), &Cell::default());
            let fetch = |kind: Kind| {
                move || {
                    let r = engine.get(&subresource(url, kind, &self.url, &self.site))?;
                    got.set((r.status, r.body.len()));
                    Ok(Fetched { body: r.body, fresh_for: r.fresh_for, meta: () })
                }
            };
            let counters = &engine.store.counters;
            if let Wanted::Sprite(file) = what {
                let build = |body: Vec<u8>, ()| Ok(html::parse(&String::from_utf8_lossy(&body)));
                let Ok(d) = self.site.sprites.get(url.as_str(), counters, fetch(Kind::Image), build) else { return };
                let mut l = lock(&self.loaded);
                Arc::make_mut(&mut l.sprites).insert(file.clone(), d);
                l.version += 1;
            } else if let Wanted::Font(source) = what {
                let build = |body, ()| FontData::new(body).ok_or_else(|| "ismeretlen betűformátum".to_string().into());
                let result = self.site.fonts.get(url.as_str(), counters, fetch(Kind::Font), build);
                self.site.loaded(&self.url, url, "css", start, got.get());
                self.put_font(source, result.ok());
            } else if let Wanted::Image(source) = what {
                let build = |body, ()| {
                    crate::svg::picture(body, &engine.fonts).ok_or_else(|| "ismeretlen képformátum".to_string().into())
                };
                let openly = lock(&self.loaded).asked.contains(source);
                let image = if openly {
                    // The same address may be there without the permission.
                    let key = format!("cors {url}");
                    self.site.images.get(&key, counters, || self.fetch_openly(engine, url), build)
                } else {
                    self.site.images.get(url.as_str(), counters, fetch(Kind::Image), build)
                };
                self.site.loaded(&self.url, url, "img", start, got.get());
                let mut l = lock(&self.loaded);
                match image {
                    Ok(i) => {
                        Arc::make_mut(&mut l.images).insert(source.clone(), i);
                        if openly {
                            l.open.insert(source.clone());
                        }
                    }
                    // It may still be there without the permission.
                    Err(_) if openly && l.images.contains_key(source) => {}
                    Err(_) => drop(l.failed.insert(source.clone())),
                }
                l.version += 1;
            }
            new.fetch_add(1, Ordering::Relaxed);
            progress();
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
    fn refreshing() {
        let base = Url::parse("https://a.com/x").expect("url");
        let get = |c: &str| {
            refresh(&html::parse(&format!("<meta http-equiv=Refresh content=\"{c}\">")), &base, &base)
                .map(|(s, u)| (s, u.to_string()))
        };
        assert_eq!(get("0; url='/y'"), Some((0.0, "https://a.com/y".into())));
        assert_eq!(get("5;URL=https://b.com/"), Some((5.0, "https://b.com/".into())));
        assert_eq!(get("30"), Some((30.0, "https://a.com/x".into())));
        assert_eq!(get("NaN"), Some((1.0, "https://a.com/x".into())));
        assert_eq!(get("0;url=javascript:x"), None);
        assert_eq!(get("0;url=file:///etc/passwd"), None);
        // A `<base>` must not open the way to the browser's own pages.
        let e = Engine::new(0);
        let trick = "<base href='fastshark://data'><meta http-equiv=refresh content='0;url=?all=cookies'>";
        assert!(from_html(&e, &base, trick).refresh.is_none());
    }

    #[test]
    fn encodings() {
        let decode = |b: &[u8], ct: &str| super::decode(b, ct).0;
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
        let (a, b) = (load(&e, &url.clone().into()).expect("a"), load(&e, &url.clone().into()).expect("b"));
        assert!(Arc::ptr_eq(&a, &b));
        let (va, vb) = (a.view(&e, v, &Arc::default()), b.view(&e, v, &Arc::default()));
        assert!(Arc::ptr_eq(&va.layout, &vb.layout));
        std::fs::write(&file, "<p>changed").expect("write");
        assert!(!Arc::ptr_eq(&a, &load(&e, &url.into()).expect("c")));
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }
}

#[cfg(test)]
mod char_tests {
    use super::Chars;

    #[test]
    fn sets_of_characters() {
        let mut c = Chars::default();
        c.add("aű😀a");
        assert_eq!(c.iter().collect::<String>(), "aű😀");
        for (from, to, has) in
            [(97, 97, true), (98, 0x170, false), (0, 96, false), (0x171, 0x171, true), (0, u32::MAX, true)]
        {
            assert_eq!(c.has_one(from, to), has, "{from} {to}");
        }
        assert!(c.has_one(0x1F5FF, 0x1F600) && !c.has_one(0x1F601, u32::MAX) && !c.has_one(200, 100));
        assert!(!Chars::default().has_one(0, 9));
    }
}
