//! Fastshark's own JavaScript engine.
//!
//! Source text becomes a syntax tree (`parser`), which is compiled into code
//! that never changes afterwards, so all tabs of a site can share it. `vm` runs it.

pub mod ast;
pub mod bigint;
pub mod builtins;
pub mod clone;
pub mod code;
pub mod compiler;
pub mod convert;
mod early;
mod eval;
mod free;
pub mod gauge;
pub mod heap;
mod iterate;
pub mod jit;
pub mod lexer;
pub mod module;
pub mod object;
mod objects;
pub mod parser;
pub mod pieces;
mod promise;
mod props;
mod proxy;
mod quick;
pub mod realm;
pub mod regex;
mod region;
pub mod slots;
pub mod source;
pub mod typed;
pub mod unicode;
pub mod value;
pub mod vm;
pub mod wasm;

/// Why a script cannot run at all.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyntaxError {
    pub message: String,
    /// Byte offset in the source.
    pub pos: u32,
}
