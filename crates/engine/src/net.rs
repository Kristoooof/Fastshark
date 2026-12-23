//! Fetching: HTTP(S), local files and `data:` URLs.

use std::io::Read;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use ureq::ResponseExt;
use ureq::tls::{RootCerts, TlsConfig};
use url::Url;

/// Larger responses are refused instead of filling the memory.
const MAX_BODY: u64 = 64 << 20;

/// How long a response without caching headers may be shared between tabs.
const DEFAULT_FRESH: Duration = Duration::from_secs(300);

pub struct Response {
    /// After redirects.
    pub url: Url,
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
    /// How long other tabs may use this copy without asking again.
    pub fresh_for: Duration,
}

pub struct Net {
    agent: ureq::Agent,
    pub requests: AtomicU64,
    pub bytes: AtomicU64,
}

impl Default for Net {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Document,
    Style,
    Image,
    Font,
}

impl Net {
    pub fn new() -> Self {
        let os = if cfg!(target_os = "windows") {
            "Windows NT 10.0; Win64; x64"
        } else if cfg!(target_os = "macos") {
            "Macintosh; Intel Mac OS X 10_15_7"
        } else {
            "X11; Linux x86_64"
        };
        let agent = ureq::Agent::config_builder()
            .tls_config(TlsConfig::builder().root_certs(RootCerts::PlatformVerifier).build())
            .user_agent(format!("Mozilla/5.0 ({os}) Fastshark/{}", env!("CARGO_PKG_VERSION")))
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_recv_response(Some(Duration::from_secs(30)))
            .timeout_global(Some(Duration::from_secs(120)))
            .max_idle_connections_per_host(6)
            // The defaults reserve 256 KiB per connection.
            .input_buffer_size(32 << 10)
            .output_buffer_size(8 << 10)
            .build()
            .new_agent();
        Net { agent, requests: AtomicU64::new(0), bytes: AtomicU64::new(0) }
    }

    pub fn get(&self, url: &Url, kind: Kind) -> Result<Response, String> {
        let r = match url.scheme() {
            "http" | "https" => self.http(url, kind),
            "file" => file(url),
            "data" => data(url).ok_or_else(|| "hibás data: cím".to_string()),
            s => Err(format!("nem támogatott protokoll: {s}")),
        }?;
        self.requests.fetch_add(1, Ordering::Relaxed);
        self.bytes.fetch_add(r.body.len() as u64, Ordering::Relaxed);
        Ok(r)
    }

    fn http(&self, url: &Url, kind: Kind) -> Result<Response, String> {
        let accept = match kind {
            Kind::Document => "text/html,application/xhtml+xml;q=0.9,image/webp,*/*;q=0.8",
            Kind::Style => "text/css,*/*;q=0.1",
            Kind::Font => "font/woff2,font/woff;q=0.9,*/*;q=0.5",
            Kind::Image => "image/webp,image/svg+xml,image/png,image/jpeg,image/gif;q=0.9,*/*;q=0.5",
        };
        let mut res = self.agent.get(url.as_str()).header("Accept", accept).call().map_err(|e| e.to_string())?;
        let header = |n: &str| res.headers().get(n).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
        let content_type = header("content-type");
        let fresh_for = freshness(&header("cache-control"));
        let status = res.status().as_u16();
        let mut final_url = Url::parse(&res.get_uri().to_string()).unwrap_or_else(|_| url.clone());
        final_url.set_fragment(url.fragment());
        let body = res.body_mut().with_config().limit(MAX_BODY).read_to_vec().map_err(|e| e.to_string())?;
        Ok(Response { url: final_url, status, content_type, body, fresh_for })
    }
}

fn freshness(cache_control: &str) -> Duration {
    let mut fresh = DEFAULT_FRESH;
    for d in cache_control.split(',').map(|d| d.trim().to_ascii_lowercase()) {
        if d == "no-store" || d == "no-cache" {
            return Duration::ZERO;
        }
        if let Some(s) = d.strip_prefix("max-age=").and_then(|s| s.trim_matches('"').parse().ok()) {
            fresh = Duration::from_secs(s).min(Duration::from_secs(86_400));
        }
    }
    fresh
}

fn file(url: &Url) -> Result<Response, String> {
    let path = url.to_file_path().map_err(|_| "hibás fájlútvonal".to_string())?;
    let f = std::fs::File::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !f.metadata().is_ok_and(|m| m.is_file()) {
        return Err(format!("{}: nem fájl", path.display()));
    }
    let mut body = Vec::new();
    f.take(MAX_BODY).read_to_end(&mut body).map_err(|e| e.to_string())?;
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    let content_type = match ext.as_str() {
        "html" | "htm" | "xhtml" => "text/html",
        "css" => "text/css",
        "png" | "jpg" | "jpeg" | "gif" | "webp" => "image/*",
        "txt" | "md" | "rs" | "toml" | "json" | "js" | "xml" | "log" | "csv" => "text/plain",
        _ => "application/octet-stream",
    };
    Ok(Response { url: url.clone(), status: 200, content_type: content_type.into(), body, fresh_for: Duration::ZERO })
}

fn percent_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: Option<&u8>| c.and_then(|c| (*c as char).to_digit(16));
        if b[i] == b'%'
            && let (Some(h), Some(l)) = (hex(b.get(i + 1)), hex(b.get(i + 2)))
        {
            out.push((h * 16 + l) as u8);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    out
}

fn base64(s: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0);
    for b in s.iter().filter(|b| !b.is_ascii_whitespace()) {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            _ => return None,
        };
        acc = acc << 6 | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

fn data(url: &Url) -> Option<Response> {
    let (meta, payload) = url.as_str().strip_prefix("data:")?.split_once(',')?;
    let raw = percent_decode(payload);
    let (content_type, body) = match meta.strip_suffix(";base64") {
        Some(t) => (t, base64(&raw)?),
        None => (meta, raw),
    };
    let content_type = if content_type.is_empty() { "text/plain" } else { content_type }.to_string();
    Some(Response { url: url.clone(), status: 200, content_type, body, fresh_for: DEFAULT_FRESH })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_urls() {
        let get = |s: &str| data(&Url::parse(s).expect("url")).map(|r| (r.content_type, r.body));
        assert_eq!(get("data:,a%20b"), Some(("text/plain".into(), b"a b".to_vec())));
        assert_eq!(get("data:text/css;base64,YXtifQ=="), Some(("text/css".into(), b"a{b}".to_vec())));
        assert_eq!(get("data:x;base64,!"), None);
    }

    #[test]
    fn cache_control() {
        assert_eq!(freshness(""), DEFAULT_FRESH);
        assert_eq!(freshness("public, max-age=60"), Duration::from_secs(60));
        assert_eq!(freshness("max-age=60, no-store"), Duration::ZERO);
    }
}
