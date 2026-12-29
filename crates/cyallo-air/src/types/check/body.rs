//! Checking a routine's or `const`'s body as a whole, and finishing it.

use super::{
    AirError, Checker, ExprId, ExprKind, IntLiteral, ItemKind, ParamKind, ParamSig, Prim, Res,
    RoutineKind, Span, TyId, TyKind, int_fits, literal_text,
};
use crate::int_range::Ints;
use crate::types::ranged::holds;

impl<'c, 'b, 'a> Checker<'c, 'b, 'a> {
    pub(super) fn routine(&mut self, body: ExprId) {
        let hir = &self.b.program.file(self.file).hir;
        let ItemKind::Routine(routine) = hir.item(self.def.item).kind else {
            return;
        };
        let sig = self.b.table.routines[&self.def].clone();
        let params = self.b.program.file(self.file).hir.list(routine.params);
        for (i, param) in params.iter().enumerate() {
            match param.kind {
                ParamKind::Value { pat, .. } => {
                    self.param_pats.insert(pat, crate::program::to_index(i));
                }
                ParamKind::SelfShort(_) | ParamKind::SelfTyped(_) => self.has_self = true,
                _ => {}
            }
        }
        if sig.kind == RoutineKind::Fn {
            self.pure = Some("fn");
        }
        for written in sig.params.iter().filter_map(|p| match p {
            ParamSig::Value(t) | ParamSig::SelfTyped(t) => Some(*t),
            _ => None,
        }) {
            self.record_projections(written);
        }
        self.record_projections(sig.ret);
        for (param, ps) in params.iter().zip(&sig.params) {
            if let (ParamKind::Value { pat, .. }, ParamSig::Value(ty)) = (param.kind, ps) {
                let ty = self.self_in(*ty);
                self.pattern(pat, ty);
            }
        }
        self.ret = self.self_in(sig.ret);
        if self.has_self {
            let self_ty = self.self_value();
            self.b.table.self_types.insert(self.def, self_ty);
        }
        let ret = self.ret;
        let found = self.expr(body, Some(ret));
        let span = self.b.program.file(self.file).hir.expr(body).span;
        // A body that ends without a tail gives `()`; a block that diverges
        // gives `never`, which fits.
        self.coercing = Some(body);
        self.coerce(found, ret, self.tail_span(body).unwrap_or(span));
        self.finish();
    }

    pub(super) fn const_value(&mut self, value: ExprId, ty: Option<cyallo_hir::TypeId>) {
        self.pure = Some("const");
        let expected = ty.map(|t| self.annotation(t));
        let found = self.expr(value, expected);
        if let Some(expected) = expected {
            let span = self.b.program.file(self.file).hir.expr(value).span;
            self.coercing = Some(value);
            self.coerce(found, expected, span);
        }
        let resolved = self.resolve(found);
        self.b.table.const_types.insert(self.def, resolved);
        self.finish();
    }

    /// An expression written in a type, checked as a value of type
    /// `expected` (Q44.8).
    pub(super) fn anon(&mut self, expr: ExprId, expected: TyId) {
        self.pure = Some("const");
        let found = self.expr(expr, Some(expected));
        let span = self.b.program.file(self.file).hir.expr(expr).span;
        self.coercing = Some(expr);
        self.coerce(found, expected, span);
        self.finish();
    }

    /// A path written where a type could be that names a value, `N` in
    /// `Buf(N)`, checked as a value of type `expected` (Q44.8), as the
    /// same path written as an expression would be.
    pub(super) fn anon_path(&mut self, ty: cyallo_hir::TypeId, expected: TyId) {
        self.pure = Some("const");
        let span = self.b.program.file(self.file).hir.ty(ty).span;
        if let Some(&res) = self.b.resolution.types.get(&(self.file, ty)) {
            let found = self.res(None, res, Some(expected));
            // An untyped `const` takes its type here, and its value must
            // fit it, as at any other use.
            if let Res::Def(def) = res
                && matches!(self.kind(found), TyKind::Var(_))
            {
                self.check_const_use(span, found, def);
            }
            self.coerce(found, expected, span);
        }
        self.finish();
    }

    /// `Self` in a method's signature: the `impl`'s self type.
    pub(super) fn self_in(&mut self, ty: TyId) -> TyId {
        let Some(self_ty) = self.self_ty else {
            return ty;
        };
        self.replace_self(ty, self_ty, 0)
    }

    pub(super) fn replace_self(&mut self, ty: TyId, self_ty: TyId, depth: u32) -> TyId {
        if depth > crate::types::MAX_NESTING {
            return ty;
        }
        if matches!(self.kind(ty), TyKind::SelfTy(_)) {
            return self_ty;
        }
        self.map(ty, &mut |c, t| Some(c.replace_self(t, self_ty, depth + 1)))
    }

    /// The span of a block's tail, for a mismatch in what it gives.
    pub(super) fn tail_span(&self, block: ExprId) -> Option<Span> {
        let hir = &self.b.program.file(self.file).hir;
        match hir.expr(block).kind {
            ExprKind::Block {
                tail: Some(tail), ..
            } => Some(hir.expr(tail).span),
            _ => None,
        }
    }

    /// Resolves and records every type, and reports what only the end can
    /// tell: a literal that doesn't fit, and a `let` whose type nothing
    /// fixed.
    pub(super) fn finish(&mut self) {
        let needed = self.settle_waiting();
        self.index_changed();
        self.check_bounds(needed);
        self.check_gc_refs();
        self.finish_purity();
        for (expr, ty) in std::mem::take(&mut self.exprs) {
            let ty = self.resolve(ty);
            let count = self.b.program.file(self.file).hir.exprs().len();
            self.b.table.set_expr_type(self.file, count, expr, ty);
            self.record_copy(ty);
            self.note_plain_gc_in_heap(expr, ty);
            self.check_frozen_alloc(expr, ty);
            // What a type value names, for code run while checking.
            if matches!(self.kind(ty), TyKind::Prim(Prim::Type | Prim::Constraint))
                && let Some(denoted) = self.b.expr_type(self.file, expr)
            {
                self.b.table.denoted.insert((self.file, expr), denoted);
            }
        }
        for (expr, ty) in std::mem::take(&mut self.inits) {
            let ty = self.resolve(ty);
            self.b.table.init_args.insert((self.file, expr), ty);
        }
        for (expr, ty) in std::mem::take(&mut self.records) {
            let ty = self.resolve(ty);
            self.b
                .table
                .record_conversions
                .insert((self.file, expr), ty);
        }
        for (expr, args) in std::mem::take(&mut self.generic_args) {
            let args = args
                .iter()
                .map(|&t| if t == TyId::NONE { t } else { self.resolve(t) })
                .collect();
            self.b.table.generic_args.insert((self.file, expr), args);
        }
        for (pat, ty) in self.locals.clone() {
            let ty = self.resolve(ty);
            self.b.table.local_types.insert((self.file, pat), ty);
            self.record_copy(ty);
        }
        if let Some(&ty) = self.b.table.self_types.get(&self.def) {
            let ty = self.resolve(ty);
            self.b.table.self_types.insert(self.def, ty);
            self.record_copy(ty);
        }
        for (span, ty, negative) in std::mem::take(&mut self.literals) {
            let ty = self.resolve(ty);
            if let TyKind::Ranged(range) = self.kind(ty) {
                let text = literal_text(self.b.program, self.file, span);
                let value = crate::literal::int_value(&IntLiteral::new(text));
                let value = value.map(|value| if negative { -value } else { value });
                if value.is_none_or(|value| !range.contains(&value)) {
                    self.b.errors.push(AirError::LiteralOutOfRange {
                        file: self.file,
                        span,
                        ty,
                    });
                }
            } else if let TyKind::Prim(name) = self.kind(ty) {
                let program = self.b.program;
                if !int_fits(literal_text(program, self.file, span), negative, name) {
                    self.b.errors.push(AirError::LiteralTooLarge {
                        file: self.file,
                        span,
                        ty: name,
                    });
                }
            }
        }
        for (span, ty, operator) in std::mem::take(&mut self.literal_operands) {
            let ty = self.resolve(ty);
            let takes = match self.kind(ty) {
                TyKind::Prim(name) => operator.takes(name),
                TyKind::Ranged(range) => operator.takes_ints(Ints::Part(range)),
                _ => true,
            };
            if !takes {
                self.b.errors.push(AirError::BadOperand {
                    file: self.file,
                    span,
                    op: operator.text(),
                    ty,
                });
            }
        }
        for (span, ty, value) in std::mem::take(&mut self.const_uses) {
            let ty = self.resolve(ty);
            // A number `const` used as a float converts, so it always fits.
            if let Some(ints) = self.b.table.ints(ty)
                && !holds(ints, &value)
            {
                self.b.errors.push(AirError::ConstTooLarge {
                    file: self.file,
                    span,
                    value,
                    ty,
                });
            }
        }
        if !self.incomplete {
            for (pat, span) in std::mem::take(&mut self.lets) {
                let Some(&ty) = self.locals.get(&pat) else {
                    continue;
                };
                let ty = self.resolve(ty);
                if matches!(self.kind(ty), TyKind::Literal(_)) {
                    self.b.errors.push(AirError::UnfixedLiteral {
                        file: self.file,
                        span,
                    });
                }
            }
        }
    }
}
