//! Fastshark engine: HTML and CSS parsing, layout and painting.
//!
//! The crate has no window and no global state besides caches, so it runs the
//! same way in the browser shell, in tests and headless.

pub mod avif;
pub mod bidi;
pub mod cache;
pub mod canvas;
pub mod capture;
pub mod certificate;
mod colored;
pub mod cookies;
pub mod crew;
pub mod crypto;
pub mod css;
pub mod database;
pub mod depot;
pub mod dom;
pub mod downloads;
mod effects;
pub mod fast;
pub mod flat;
mod flipbook;
pub mod formula;
pub mod frame;
pub mod gl;
pub mod html;
pub mod image;
pub mod layout;
pub mod media;
pub mod motion;
pub mod net;
pub mod pads;
pub mod page;
pub mod paint;
pub mod passkey;
pub mod quick;
pub mod rtc;
pub mod rules;
pub mod script;
pub mod select;
pub mod services;
pub mod session;
mod shared;
pub mod socket;
pub mod speech;
mod srcset;
pub mod state;
pub mod store;
pub mod style;
pub mod svg;
pub mod text;
pub mod time;
pub mod transport;
pub mod waiting;
pub mod xml;

pub use css::sheet::Viewport;
pub use fastshark_js::gauge;
pub use fastshark_js::jit::works as makes_machine_code;
pub use net::Error;
pub use page::{Engine, Navigation, Page, View};
pub use state::State;
pub use url::Url;

/// Stack for threads that parse or lay out pages. Markup may nest 512 levels
/// deep and each level takes a few recursive calls.
pub const STACK_SIZE: usize = 32 << 20;

/// Set by the program: hands memory that is free inside of this process back to
/// the system. Allocators like to keep it.
pub static RELEASE: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();

/// To be called after something large was thrown away.
pub fn release_memory() {
    media::blocks::tidy();
    if let Some(f) = RELEASE.get() {
        f();
    }
}

/// Fills `out` with unpredictable bytes. Returns whether that worked.
pub fn random(out: &mut [u8]) -> bool {
    // Straight from the system: the library for encryption would first spend
    // some 50 ms to collect noise of its own.
    getrandom::fill(out).is_ok()
}
