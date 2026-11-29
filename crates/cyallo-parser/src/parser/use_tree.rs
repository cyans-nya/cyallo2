//! `use` trees (S17): `a::b`, `a::{b, c}`, with the roots `crate`, `super`
//! and `self`.
//!
//! PROVISIONAL: `as` renames, `*` globs and nested groups follow Rust;
//! S17 shows only `use a::b;` and `use a::{b, c};`.

use cyallo_lexer::TokenKind;

use super::Parser;
use super::atom::starts_path;
use crate::ast::{List, UseTree, UseTreeKind};
use crate::error::{Delimiter, Expected};

impl Parser<'_> {
    /// One use tree.
    pub(crate) fn use_tree(&mut self) -> UseTree {
        let start = self.start();
        let kind = if self.enter() {
            let kind = self.use_tree_kind();
            self.leave();
            kind
        } else {
            UseTreeKind::Error
        };
        UseTree {
            kind,
            span: self.span_from(start),
        }
    }

    /// See [`Self::use_tree`].
    fn use_tree_kind(&mut self) -> UseTreeKind {
        match self.kind() {
            TokenKind::Star => {
                self.bump();
                UseTreeKind::Glob { prefix: None }
            }
            TokenKind::LBrace => UseTreeKind::Group {
                prefix: None,
                trees: self.use_group(),
            },
            kind if starts_path(kind) => {
                let path = self.use_path();
                // `use_path` stops before `::` only when `*` or `{` follows.
                if self.eat(TokenKind::PathSep) {
                    if self.eat(TokenKind::Star) {
                        UseTreeKind::Glob { prefix: Some(path) }
                    } else {
                        UseTreeKind::Group {
                            prefix: Some(path),
                            trees: self.use_group(),
                        }
                    }
                } else {
                    let rename = if self.eat(TokenKind::KwAs) {
                        self.expect_ident()
                    } else {
                        None
                    };
                    UseTreeKind::Simple { path, rename }
                }
            }
            _ => {
                self.expected(Expected::UseTree);
                self.skip_unexpected();
                UseTreeKind::Error
            }
        }
    }

    /// `{ tree, .. }`, at the `{`.
    fn use_group(&mut self) -> List<UseTree> {
        let open = self.bump().span;
        let trees = self.comma_list(TokenKind::RBrace, |p| Some(p.use_tree()));
        self.close(Delimiter::Brace, open);
        self.ast.alloc_list(trees)
    }
}
