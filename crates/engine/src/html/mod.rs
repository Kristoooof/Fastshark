//! HTML parsing: tokenizer and tree construction.

mod entities;
mod tokenizer;
mod tree;

pub use tree::{parse, parse_fragment};

#[cfg(test)]
mod tests;
