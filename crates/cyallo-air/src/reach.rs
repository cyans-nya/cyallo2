//! Which declarations are referenced: those reachable from the ones a host
//! asks to run. A run needs no others past this stage
//! (`docs/design_note.md`, "When errors are reported"). The work list is
//! [`Analyzer`](crate::Analyzer)'s; these are its rules.
//!
//! An item is reached when a reached item names it. A method call or an
//! associated item (`x.m()`, `S::m`) also refers to every trait in scope
//! there that declares the name, as in Rust, where a trait out of scope
//! can't be called through.
//!
//! An `impl` is reached when the item its self type names is, or its self
//! type is no declared item (`i32`, `&T`, a generic `T`), and for
//! `impl Trait for Type` its trait is reached too. Which method a call
//! means can't be known without types, so every method of such an `impl`
//! is kept. An `impl` with no trait whose self type is no declared item,
//! as `impl[T] []T`, is reached once a reached item calls a method or
//! names an associated item that it declares.

use std::collections::HashSet;

use cyallo_hir::hir::ItemKind;
use cyallo_lexer::Symbol;

use crate::lang::LangItems;
use crate::program::Program;
use crate::res::DefId;
use crate::resolve::{ImplInfo, Reference, Resolution};

/// What `def` refers to, once it has been resolved.
pub(crate) fn referred<'a>(
    def: DefId,
    resolution: &'a Resolution,
    lang: &'a LangItems,
) -> impl Iterator<Item = DefId> + 'a {
    let references = resolution.references.get(&def).into_iter().flatten();
    references.filter_map(|reference| match *reference {
        Reference::Def(def) => Some(def),
        Reference::Lang(item) => lang.get(item).map(|target| target.def()),
        Reference::Member(_) => None,
    })
}

/// The method and associated item names `def` uses.
pub(crate) fn members_used(
    def: DefId,
    resolution: &Resolution,
) -> impl Iterator<Item = Symbol> + '_ {
    let references = resolution.references.get(&def).into_iter().flatten();
    references.filter_map(|reference| match *reference {
        Reference::Member(name) => Some(name),
        _ => None,
    })
}

/// True if `reached` is enough for the `impl` to be reached.
pub(crate) fn enabled(
    program: &Program,
    info: &ImplInfo,
    reached: &HashSet<DefId>,
    used: &HashSet<Symbol>,
) -> bool {
    if info.self_def.is_none() && info.trait_def.is_none() {
        return declares_any(program, info.def, used);
    }
    info.self_def.is_none_or(|d| reached.contains(&d))
        && info.trait_def.is_none_or(|d| reached.contains(&d))
}

/// True if the `impl` `def` declares a member named in `used`.
fn declares_any(program: &Program, def: DefId, used: &HashSet<Symbol>) -> bool {
    let hir = &program.file(def.file).hir;
    let ItemKind::Impl { items, .. } = hir.item(def.item).kind else {
        return false;
    };
    hir.list(items).iter().any(|&item| {
        let name = match hir.item(item).kind {
            ItemKind::Routine(r) => r.name.name,
            ItemKind::Const { name, .. } => name.name,
            _ => return false,
        };
        used.contains(&name)
    })
}
