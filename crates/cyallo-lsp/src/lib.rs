//! The Cyallo language server. It serves semantic tokens, which editors use
//! for syntax highlighting, from the lexer and highlighter.
//!
//! [`tokens`] turns highlighter spans into LSP's token format and knows
//! nothing about the protocol. [`server`] speaks the protocol.

pub mod server;
pub mod tokens;

pub use server::{ServerError, run, run_stdio};
