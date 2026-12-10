//! The words an error shows for the ids it carries. An error holds a
//! [`TyId`] or a [`Symbol`], not text, so it stays small, compares by what
//! it is about, and says nothing until someone asks, with the program and
//! the type table that give the ids their meaning.

use cyallo_lexer::Symbol;

use crate::error::FieldKey;
use crate::program::Program;
use crate::res::DefId;
use crate::types::{TyId, TypeTable};

/// What gives an error's ids their words.
#[derive(Clone, Copy)]
pub struct Words<'a> {
    /// Its names.
    pub program: &'a Program,
    /// Its types.
    pub types: &'a TypeTable,
}

impl Words<'_> {
    /// The type `ty` as Cyallo would write it.
    pub fn ty(self, ty: TyId) -> String {
        self.types.display(self.program, ty)
    }

    /// The text of `name`.
    pub fn name(self, name: Symbol) -> String {
        self.program.name(name)
    }

    /// The field as it was written.
    pub fn field(self, key: FieldKey) -> String {
        match key {
            FieldKey::Name(name) => self.name(name),
            FieldKey::Index(index) => index.to_string(),
        }
    }

    /// The names, each in backticks and all joined by `, `: `` `a`, `b` ``.
    pub fn names(self, names: &[Symbol]) -> String {
        let mut out = String::new();
        for (i, &name) in names.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            out.push('`');
            out.push_str(&self.name(name));
            out.push('`');
        }
        out
    }

    /// The name of the item `def`, or `?` if it has none.
    pub fn item_name(self, def: DefId) -> String {
        let hir = &self.program.file(def.file).hir;
        crate::resolve::item_name(hir, def.item)
            .map_or_else(|| "?".to_owned(), |(name, _)| self.name(name))
    }

    /// The items' names, each in backticks, joined by ` and `.
    pub fn items(self, items: &[DefId]) -> String {
        let mut out = String::new();
        for (i, &def) in items.iter().enumerate() {
            if i > 0 {
                out.push_str(" and ");
            }
            out.push('`');
            out.push_str(&self.item_name(def));
            out.push('`');
        }
        out
    }
}

/// A reason, or an error, with the words that show it: what `{}` writes.
pub struct Shown<'a, T: ?Sized> {
    /// What is shown.
    pub what: &'a T,
    /// What gives its ids their words.
    pub words: Words<'a>,
}
