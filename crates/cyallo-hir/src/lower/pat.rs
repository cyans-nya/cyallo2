//! Patterns, lowered one to one. Range patterns are not range literals and
//! stay as they are.

use cyallo_parser::ast::{self, PatKind as A};

use super::Lowerer;
use crate::hir::{BindingName, FieldPat, List, PatId, PatKind, PathRef};

impl Lowerer<'_> {
    /// Lowers the pattern `id`.
    pub(crate) fn pat(&mut self, id: ast::PatId) -> PatId {
        let pat = *self.ast.pat(id);
        let kind = match pat.kind {
            A::Error => PatKind::Error,
            A::Wild => PatKind::Wild,
            A::Rest => PatKind::Rest,
            A::Binding { mode, name, sub } => PatKind::Binding {
                mode,
                name: BindingName::Ident(name),
                sub: self.opt_pat(sub),
            },
            A::Lit {
                negative,
                kind,
                lit,
            } => PatKind::Lit {
                negative,
                kind,
                lit,
            },
            A::Range { kind, start, end } => PatKind::Range {
                kind,
                start: self.opt_pat(start),
                end: self.opt_pat(end),
            },
            A::Path(path) => PatKind::Path(PathRef::Written(self.path(path))),
            A::Tuple(elems) => PatKind::Tuple(self.pats(elems)),
            // Parentheses group and mean nothing more, so no later stage
            // sees them.
            A::Paren(inner) => return self.pat(inner),
            A::TupleStruct { path, elems } => PatKind::TupleStruct {
                path: PathRef::Written(self.path(path)),
                elems: self.pats(elems),
            },
            A::Struct { path, fields, rest } => PatKind::Struct {
                path: PathRef::Written(self.path(path)),
                fields: self.field_pats(fields),
                rest,
            },
            A::AnonStruct { fields, rest } => PatKind::AnonStruct {
                fields: self.field_pats(fields),
                rest,
            },
            A::Or(alts) => PatKind::Or(self.pats(alts)),
        };
        self.user_pat(kind, pat.span)
    }

    /// Lowers an optional pattern.
    fn opt_pat(&mut self, id: Option<ast::PatId>) -> Option<PatId> {
        id.map(|id| self.pat(id))
    }

    /// Lowers a list of patterns, in order.
    fn pats(&mut self, list: ast::List<ast::PatId>) -> List<PatId> {
        self.lower_list(list, |l, id| l.pat(id))
    }

    /// Lowers the fields of a struct pattern.
    fn field_pats(&mut self, list: ast::List<ast::FieldPat>) -> List<FieldPat> {
        self.lower_list(list, |l, field| FieldPat {
            name: field.name,
            pat: l.pat(field.pat),
            shorthand: field.shorthand,
            span: field.span,
        })
    }
}
