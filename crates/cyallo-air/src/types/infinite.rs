//! Types of infinite size: a type that holds itself by value.
//!
//! `record { next: Node }` in `Node` would need room for a `Node` inside
//! each `Node`, without end. Every later stage walks a type's parts and
//! takes for granted that this ends, so such a type is reported here,
//! before any code is run, and nothing runs once one is found.
//!
//! What a pointer, a reference, a `Box` or a `Vec` leads to is elsewhere,
//! so a type may hold itself behind one.

use rustc_hash::FxHashMap as HashMap;

use cyallo_hir::hir::{ExprKind, ItemKind};

use super::{Builder, Expansion, TyId, TyKind};
use crate::describe::def_span;
use crate::error::AirError;
use crate::res::DefId;

/// How far looking into a type has come.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Look {
    /// Its parts are being looked into: meeting it again is a cycle.
    Open,
    /// All of its parts were.
    Done,
}

/// One search for types that hold themselves.
#[derive(Default)]
struct Search {
    looks: HashMap<TyId, Look>,
    /// The open types, outermost first.
    path: Vec<TyId>,
}

impl Builder<'_> {
    /// Reports each type made so far that holds itself by value, at one
    /// type of its cycle.
    pub(super) fn check_finite(&mut self) {
        let mut search = Search::default();
        for ty in self.table.ids() {
            self.look_into(ty, &mut search);
        }
    }

    fn look_into(&mut self, ty: TyId, search: &mut Search) {
        match search.looks.get(&ty) {
            Some(Look::Done) => return,
            Some(Look::Open) => {
                self.report_infinite(ty, &search.path);
                return;
            }
            None => {}
        }
        search.looks.insert(ty, Look::Open);
        search.path.push(ty);
        match self.table.kind(ty).clone() {
            TyKind::Tuple(items) => {
                for &item in items.iter() {
                    self.look_into(item, search);
                }
            }
            TyKind::Array { elem, .. } | TyKind::Slice(elem) => self.look_into(elem, search),
            TyKind::Shape { fields, .. } => {
                for field in fields.iter() {
                    self.look_into(field.ty, search);
                }
            }
            TyKind::Enum(variants, ..) => {
                for payload in variants.iter().filter_map(|(_, payload)| *payload) {
                    self.look_into(payload, search);
                }
            }
            TyKind::Named(def) => {
                if let Some(body) = self.structure(def) {
                    self.look_into(body, search);
                }
            }
            TyKind::Apply { .. } | TyKind::InRange { .. } => {
                match self.table.expansion(ty) {
                    Some(&(Expansion::Nominal { body: inside, .. } | Expansion::Alias(inside))) => {
                        self.look_into(inside, search);
                    }
                    // The runtime's own types keep what they hold in
                    // memory of their own; the others aren't known here.
                    Some(Expansion::Native | Expansion::Stuck) | None => {}
                }
            }
            TyKind::Deferred(..) | TyKind::Projection { .. } => {
                if let Some(&to) = self.table.written_projections.get(&ty) {
                    self.look_into(to, search);
                }
            }
            // What these lead to is elsewhere.
            TyKind::Ref { .. }
            | TyKind::Pointer { .. }
            | TyKind::Routine { .. }
            | TyKind::Dyn(..)
            // These have no parts.
            | TyKind::Prim(_)
            | TyKind::Ranged(_)
            | TyKind::Literal(_)
            // Not known here: what stands for them is looked into itself.
            | TyKind::Const(_)
            | TyKind::Param { .. }
            | TyKind::ConstParam { .. }
            | TyKind::SelfTy(_)
            | TyKind::Var(_)
            | TyKind::Unknown
            | TyKind::Error
            // Traits and bounds, which no value has as its type.
            | TyKind::Inline(..)
            | TyKind::Bounds(_)
            | TyKind::Maybe(_)
            | TyKind::Constrained { .. } => {}
        }
        search.path.pop();
        search.looks.insert(ty, Look::Done);
    }

    /// The structure the `const` item `def` names, if it is written out.
    fn structure(&mut self, def: DefId) -> Option<TyId> {
        let hir = self.hir(def.file);
        let ItemKind::Const {
            value: Some(value), ..
        } = hir.item(def.item).kind
        else {
            return None;
        };
        let ExprKind::Type(written) = hir.expr(value).kind else {
            return None;
        };
        Some(self.ty(def.file, written))
    }

    /// Reports the cycle that `path` closes at `ty`, at whichever of its
    /// named types comes first in the program: one written with a name
    /// before one that a call builds, as `A` before `Option(A)`.
    fn report_infinite(&mut self, ty: TyId, path: &[TyId]) {
        self.infinite = true;
        let from = path.iter().position(|&t| t == ty).unwrap_or(0);
        let named = path[from..]
            .iter()
            .filter_map(|&t| match self.table.kind(t) {
                TyKind::Named(def) => Some((false, *def, t)),
                TyKind::Apply { def, .. } => Some((true, *def, t)),
                _ => None,
            })
            .min_by_key(|(applied, def, _)| (*applied, def.file, def.item.index()));
        // A structure can only reach itself through a name.
        let Some((_, def, ty)) = named else {
            return;
        };
        let span = def_span(self.program, def);
        self.report_once(AirError::InfiniteType {
            file: def.file,
            span,
            ty,
        });
    }
}
