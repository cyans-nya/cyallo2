//! The Cyallo lexer: padded source in, struct-of-arrays tokens out.
//!
//! See `docs/design_note.md` ("Lex and tokenize") and
//! `docs/lexer_reference.md`.

#![feature(portable_simd)]

pub mod class;
pub mod error;
pub mod interner;
pub mod lexer;
pub mod number;
pub mod simd;
pub mod source;
pub mod string;
pub mod syntax;
pub mod token;
pub mod trivia;
pub mod unicode;
pub mod value;

pub use error::{LexError, SourceError, Span};
pub use interner::{Interner, Symbol};
pub use lexer::{lex, lex_with};
pub use source::{LANES, PADDING, SourceBuffer};
pub use syntax::TokenKind;
pub use token::{Lexed, Tokens};
