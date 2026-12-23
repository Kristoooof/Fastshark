//! Fastshark's own JavaScript engine.
//!
//! Source text becomes a syntax tree (`parser`), which is compiled into code
//! that never changes afterwards, so all tabs of a site can share it.

pub mod ast;
pub mod bigint;
pub mod code;
pub mod compiler;
pub mod lexer;
pub mod parser;
pub mod value;

/// Why a script cannot run at all.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyntaxError {
    pub message: String,
    /// Byte offset in the source.
    pub pos: u32,
}
