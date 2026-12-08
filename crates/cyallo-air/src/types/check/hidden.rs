//! Hidden fields and types that may grow (Q30).
//!
//! A field is hidden from code outside its module, and the modules inside
//! it, when it is `priv`, and from other components when its record isn't
//! `pub` (S18, Q23.2). A hidden field can't be read, written, or named in a
//! literal or a pattern; a record with one is built only by its own
//! routines, `FromList` or `FromFields`, never by a literal; a view sees it
//! as absent. In another component, a record marked `_` can't be built by
//! a literal and its patterns need `..`, and a `match` on an enum marked
//! `_` needs a catch-all (Q30.8).

use cyallo_hir::hir::{ExprKind, ItemKind, PatKind, TypeKind, Visibility};
use cyallo_hir::{ExprId, PatId};
use cyallo_lexer::{Span, Symbol};
use rustc_hash::FxHashMap as HashMap;

use super::Checker;
use crate::error::AirError;
use crate::program::{FileId, ModuleId};
use crate::res::DefId;
use crate::types::{Builder, TyId, TyKind};

/// Where a named record or enum is declared, and its fields' visibility.
pub(super) struct Origin {
    /// The item: a `const` or a type-building `fn`.
    item: DefId,
    /// Its visibility.
    visibility: Visibility,
    /// Each field and its marker; empty for an enum.
    fields: Vec<(Symbol, Visibility)>,
    /// True if it ends with `_`.
    grows: bool,
}

impl Checker<'_, '_, '_> {
    /// Where the named record or enum `ty` is declared, if it is one.
    pub(super) fn origin(&mut self, ty: TyId) -> Option<Origin> {
        let ty = self.shallow(ty);
        let def = match self.kind(ty) {
            TyKind::Named(def) | TyKind::Apply { def, .. } => def,
            _ => return None,
        };
        let hir = &self.b.program.file(def.file).hir;
        let item = hir.item(def.item);
        let value = match item.kind {
            ItemKind::Const { value: Some(v), .. } => v,
            ItemKind::Routine(r) => {
                let body = r.body?;
                match hir.expr(body).kind {
                    ExprKind::Block { tail, .. } => tail?,
                    _ => return None,
                }
            }
            _ => return None,
        };
        let ExprKind::Type(t) = hir.expr(value).kind else {
            return None;
        };
        let (fields, grows) = match hir.ty(t).kind {
            TypeKind::Shape {
                fields,
                non_exhaustive,
                ..
            } => (
                hir.list(fields)
                    .iter()
                    .map(|f| (f.name.name, f.visibility))
                    .collect(),
                non_exhaustive,
            ),
            TypeKind::Enum { non_exhaustive, .. } => (Vec::new(), non_exhaustive),
            _ => return None,
        };
        Some(Origin {
            item: def,
            visibility: item.visibility,
            fields,
            grows,
        })
    }

    /// True if the code being checked is in another component than
    /// `origin`.
    fn foreign(&self, origin: &Origin) -> bool {
        self.b.component_of(origin.item.file) != self.b.component_of(self.file)
    }

    /// True if the field `name` of `origin` is hidden here.
    pub(super) fn hidden(&mut self, origin: &Origin, name: Symbol) -> bool {
        let Some(&(_, vis)) = origin.fields.iter().find(|(n, _)| *n == name) else {
            return false;
        };
        if self.foreign(origin) {
            return origin.visibility != Visibility::Pub || vis == Visibility::Priv;
        }
        vis == Visibility::Priv && !self.b.inside(self.def, origin.item)
    }

    /// The fields of `origin` hidden here.
    fn hidden_fields(&mut self, origin: &Origin) -> Vec<Symbol> {
        let names: Vec<Symbol> = origin.fields.iter().map(|(n, _)| *n).collect();
        names
            .into_iter()
            .filter(|&n| self.hidden(origin, n))
            .collect()
    }

    /// Reports reading or writing the field `name` of `ty` where it is
    /// hidden.
    pub(super) fn check_field_access(&mut self, span: Span, ty: TyId, name: Symbol) {
        if let Some(origin) = self.origin(ty)
            && self.hidden(&origin, name)
        {
            self.report_hidden(span, ty, name);
        }
    }

    fn report_hidden(&mut self, span: Span, ty: TyId, name: Symbol) {
        let shown = self.resolve(ty);
        self.b.errors.push(AirError::HiddenField {
            file: self.file,
            span,
            ty: self.b.table.display(self.b.program, shown),
            name: self.b.program.name(name),
        });
    }

    /// Reports a literal of `ty` that can't build it here: one with a
    /// hidden field, or one that may grow, from another component. True
    /// if reported, so missing fields aren't reported too.
    pub(super) fn check_literal(&mut self, expr: ExprId, ty: TyId) -> bool {
        let Some(origin) = self.origin(ty) else {
            return false;
        };
        let hidden = self.hidden_fields(&origin);
        let why = if !hidden.is_empty() {
            let names: Vec<String> = hidden
                .iter()
                .map(|&n| format!("`{}`", self.b.program.name(n)))
                .collect();
            let (noun, verb) = if names.len() == 1 {
                ("field", "is")
            } else {
                ("fields", "are")
            };
            format!(
                "its {noun} {} {verb} hidden here, so only its own routines, `FromList` or `FromFields` build it",
                names.join(", ")
            )
        } else if origin.grows && self.foreign(&origin) {
            "it may gain fields (`_`), so other components don't build it with a literal".to_owned()
        } else {
            return false;
        };
        let shown = self.resolve(ty);
        self.b.errors.push(AirError::CantBuild {
            file: self.file,
            span: self.span(expr),
            ty: self.b.table.display(self.b.program, shown),
            why,
        });
        true
    }

    /// Reports a field pattern naming a hidden field, and a pattern
    /// without `..` on a record with hidden fields or that may grow.
    pub(super) fn check_struct_pattern(
        &mut self,
        pat: PatId,
        ty: TyId,
        named: &[(Symbol, Span)],
        rest: bool,
    ) {
        let Some(origin) = self.origin(ty) else {
            return;
        };
        for &(name, span) in named {
            if self.hidden(&origin, name) {
                self.report_hidden(span, ty, name);
            }
        }
        if rest {
            return;
        }
        let needs =
            !self.hidden_fields(&origin).is_empty() || (origin.grows && self.foreign(&origin));
        if needs {
            let shown = self.resolve(ty);
            self.b.errors.push(AirError::PatternNeedsRest {
                file: self.file,
                span: self.b.program.file(self.file).hir.pat(pat).span,
                ty: self.b.table.display(self.b.program, shown),
            });
        }
    }

    /// Reports a `match` on an enum of another component that may gain
    /// variants (`_`) and has no catch-all arm.
    pub(super) fn check_match_grows(&mut self, expr: ExprId, ty: TyId, arms: &[(PatId, bool)]) {
        let ty = self.deref_pattern(ty);
        let Some(origin) = self.origin(ty) else {
            return;
        };
        if !origin.grows || !origin.fields.is_empty() || !self.foreign(&origin) {
            return;
        }
        let catch_all = arms
            .iter()
            .any(|&(pat, guarded)| !guarded && self.catches_all(pat));
        if !catch_all {
            let shown = self.resolve(ty);
            self.b.errors.push(AirError::MatchNeedsCatchAll {
                file: self.file,
                span: self.span(expr),
                ty: self.b.table.display(self.b.program, shown),
            });
        }
    }

    fn catches_all(&self, pat: PatId) -> bool {
        let hir = &self.b.program.file(self.file).hir;
        match hir.pat(pat).kind {
            PatKind::Wild => true,
            PatKind::Paren(inner) => self.catches_all(inner),
            PatKind::Binding { sub, .. } => {
                !self.b.resolution.pats.contains_key(&(self.file, pat))
                    && sub.is_none_or(|s| self.catches_all(s))
            }
            PatKind::Or(alternatives) => {
                hir.list(alternatives).iter().any(|&p| self.catches_all(p))
            }
            _ => false,
        }
    }

    /// The fields of `ty` a view may see here: all but the hidden ones.
    pub(super) fn visible_fields(
        &mut self,
        ty: TyId,
        fields: std::sync::Arc<[crate::types::FieldTy]>,
    ) -> std::sync::Arc<[crate::types::FieldTy]> {
        let Some(origin) = self.origin(ty) else {
            return fields;
        };
        if !fields.iter().any(|f| self.hidden(&origin, f.name)) {
            return fields;
        }
        fields
            .iter()
            .filter(|f| !self.hidden(&origin, f.name))
            .cloned()
            .collect()
    }
}

impl Builder<'_> {
    /// True if the item `here` is in the module of `owner`, or a module
    /// inside it.
    fn inside(&mut self, here: DefId, owner: DefId) -> bool {
        let (Some(mut at), Some(target)) = (self.module_of(here), self.module_of(owner)) else {
            return true;
        };
        for _ in 0..self.program.modules.len() {
            if at == target {
                return true;
            }
            match self.program.module(at).parent {
                Some(parent) => at = parent,
                None => return false,
            }
        }
        false
    }

    /// The module the item `def` is in: from resolution, through the
    /// `impl` a method is in, or else the module of its file.
    fn module_of(&mut self, def: DefId) -> Option<ModuleId> {
        if self.module_map.is_empty() {
            let mut map: HashMap<DefId, ModuleId> = HashMap::default();
            for &(d, m) in &self.resolution.defs {
                map.insert(d, m);
                if let ItemKind::Impl { items, .. } = self.hir(d.file).item(d.item).kind {
                    for &member in self.hir(d.file).list(items) {
                        map.insert(
                            DefId {
                                file: d.file,
                                item: member,
                            },
                            m,
                        );
                    }
                }
            }
            self.module_map = map;
        }
        if let Some(&m) = self.module_map.get(&def) {
            return Some(m);
        }
        self.file_module(def.file)
    }

    /// The outermost module written in `file`.
    fn file_module(&self, file: FileId) -> Option<ModuleId> {
        self.program
            .modules
            .iter()
            .position(|m| {
                m.file == file && m.parent.is_none_or(|p| self.program.module(p).file != file)
            })
            .map(|i| ModuleId(crate::program::to_index(i)))
    }
}
