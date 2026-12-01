//! The Cyallo language server. It serves semantic tokens for syntax
//! highlighting, publishes every stage's problems as diagnostics, and
//! answers go to definition and hover from name resolution.
//!
//! [`tokens`], [`analysis`] and [`lines`] know nothing about the protocol.
//! [`server`] speaks it.

pub mod analysis;
pub mod lines;
pub mod server;
pub mod tokens;

pub use cyallo_air::{Options, ThreadError};
pub use server::{ServerError, run, run_stdio};
