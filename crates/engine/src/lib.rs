//! Fastshark engine: HTML and CSS parsing, layout and painting.
//!
//! The crate has no window and no global state besides caches, so it runs the
//! same way in the browser shell, in tests and headless.

pub mod css;
pub mod dom;
mod effects;
pub mod html;
pub mod image;
pub mod layout;
pub mod net;
pub mod page;
pub mod paint;
pub mod state;
pub mod store;
pub mod style;
pub mod svg;
pub mod text;

pub use css::sheet::Viewport;
pub use page::{Engine, Page, View};
pub use state::State;
pub use url::Url;

/// Stack for threads that parse or lay out pages. Markup may nest 512 levels
/// deep and each level takes a few recursive calls.
pub const STACK_SIZE: usize = 32 << 20;
