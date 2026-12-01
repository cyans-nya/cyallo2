//! `use` trees (S17): `a::b`, `a::{b, c}`, with the roots `crate`, `super`
//! and `self`.
//!
//! `as` renames, `*` globs and nested groups follow Rust (Q24, parser 10).

use cyallo_lexer::TokenKind;

use super::Parser;
use super::atom::starts_path;
use crate::ast::{List, SegmentName, UseTree, UseTreeKind};
use crate::error::{Delimiter, Expected, ParseError};

impl Parser<'_> {
    /// One use tree. `prefix` is the last segment of the path before the
    /// group it is in, if there is one.
    pub(crate) fn use_tree(&mut self, prefix: Option<SegmentName>) -> UseTree {
        let start = self.start();
        let kind = if self.enter() {
            let kind = self.use_tree_kind(prefix);
            if self.names_nothing(kind, prefix) {
                let span = self.span_from(start);
                self.diagnostics.push(ParseError::UseNamesNothing { span });
            }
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

    /// True for a tree that parses but imports nothing: `*` or `{}` with no
    /// path before it, and a path that ends in `self`, `super` or `crate`
    /// without `as`. `a::{self}` imports `a`.
    fn names_nothing(&self, kind: UseTreeKind, prefix: Option<SegmentName>) -> bool {
        match kind {
            UseTreeKind::Glob { prefix: path } => path.is_none() && prefix.is_none(),
            UseTreeKind::Group {
                prefix: path,
                trees,
            } => path.is_none() && prefix.is_none() && self.ast.list(trees).is_empty(),
            UseTreeKind::Simple { path, rename: None } => {
                let mut segments = self.ast.list(path.segments);
                // `a::self` is `a`.
                if let [rest @ .., last] = segments
                    && !rest.is_empty()
                    && last.name == SegmentName::SelfValue
                {
                    segments = rest;
                }
                match segments.last().map(|segment| segment.name) {
                    Some(SegmentName::Ident(_)) | None => false,
                    Some(SegmentName::SelfValue) => !matches!(prefix, Some(SegmentName::Ident(_))),
                    Some(_) => true,
                }
            }
            UseTreeKind::Simple { .. } | UseTreeKind::Error => false,
        }
    }

    /// See [`Self::use_tree`].
    fn use_tree_kind(&mut self, prefix: Option<SegmentName>) -> UseTreeKind {
        match self.kind() {
            TokenKind::Star => {
                self.bump();
                UseTreeKind::Glob { prefix: None }
            }
            TokenKind::LBrace => UseTreeKind::Group {
                prefix: None,
                trees: self.use_group(prefix),
            },
            kind if starts_path(kind) => {
                let path = self.use_path();
                // `use_path` stops before `::` only when `*` or `{` follows.
                if self.eat(TokenKind::PathSep) {
                    if self.eat(TokenKind::Star) {
                        UseTreeKind::Glob { prefix: Some(path) }
                    } else {
                        let last = self.ast.list(path.segments).last().map(|s| s.name);
                        UseTreeKind::Group {
                            prefix: Some(path),
                            trees: self.use_group(last),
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
    fn use_group(&mut self, prefix: Option<SegmentName>) -> List<UseTree> {
        let open = self.bump().span;
        let trees = self.comma_list(TokenKind::RBrace, |p| Some(p.use_tree(prefix)));
        self.close(Delimiter::Brace, open);
        self.ast.alloc_list(trees)
    }
}
