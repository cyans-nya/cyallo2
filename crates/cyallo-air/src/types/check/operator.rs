//! Operators and casts, built in and through traits.

use super::{
    AirError, Arc, BinaryOp, Checker, ExprId, ExprKind, LitKind, PointerKind, Prim, PrimClass,
    Region, Span, TyArg, TyId, TyKind, UnaryOp, VarKind, assign_op, assign_op_text,
    compound_trait_name, is_arithmetic, op_text, operator_trait_name,
};

impl<'c, 'b, 'a> Checker<'c, 'b, 'a> {
    pub(super) fn unary(
        &mut self,
        expr: ExprId,
        op: UnaryOp,
        operand: ExprId,
        expected: Option<TyId>,
    ) -> TyId {
        match op {
            UnaryOp::Neg => {
                // `-1` is one literal, so `-128i8` fits.
                let node = *self.b.program.file(self.file).hir.expr(operand);
                let ty = match node.kind {
                    ExprKind::Lit(kind @ (LitKind::Int | LitKind::Float)) => {
                        let ty = self.literal(operand, kind, true, expected);
                        self.exprs.push((operand, ty));
                        ty
                    }
                    _ => self.expr(operand, expected),
                };
                let t = self.shallow(ty);
                match self.kind(t) {
                    TyKind::Prim(p) if p.is_signed() || p.is_float() => ty,
                    TyKind::Var(_) => ty,
                    TyKind::Prim(p) => self.bad_operand(expr, "-", p),
                    _ => {
                        self.want_operator(expr, "Neg", t, None);
                        self.unary_trait(expr, "Neg", "-", t)
                    }
                }
            }
            UnaryOp::Not => {
                let ty = self.expr(operand, expected);
                let t = self.shallow(ty);
                match self.kind(t) {
                    TyKind::Prim(p) if p == Prim::Bool || p.is_int() => ty,
                    TyKind::Var(_) => ty,
                    TyKind::Prim(p) => self.bad_operand(expr, "!", p),
                    _ => {
                        self.want_operator(expr, "Not", t, None);
                        self.unary_trait(expr, "Not", "!", t)
                    }
                }
            }
            UnaryOp::Deref => {
                let ty = self.expr(operand, None);
                self.note_through(expr, ty, None);
                let t = self.shallow(ty);
                match self.kind(t) {
                    TyKind::Ref { inner, .. }
                    | TyKind::Pointer {
                        kind: PointerKind::Gc | PointerKind::FrozenGc | PointerKind::Rc,
                        inner,
                    } => inner,
                    _ => self.unknown(),
                }
            }
            UnaryOp::Ref | UnaryOp::RefMut => {
                let hint = match expected.map(|e| self.shallow(e)).map(|e| self.kind(e)) {
                    Some(TyKind::Ref { inner, .. }) => Some(inner),
                    _ => None,
                };
                let inner = self.expr(operand, hint);
                if op == UnaryOp::RefMut {
                    self.note_mut_ref(expr, operand, inner);
                    self.check_frozen_write(operand);
                }
                // `&T` of a type is a type (S38).
                let shown = self.shallow(inner);
                if self.b.table.kind(shown) == &TyKind::Prim(Prim::Type) {
                    return inner;
                }
                self.intern(TyKind::Ref {
                    region: Region::Elided,
                    mutable: op == UnaryOp::RefMut,
                    inner,
                })
            }
        }
    }

    pub(super) fn bad_operand(&mut self, expr: ExprId, op: &str, ty: Prim) -> TyId {
        self.b.errors.push(AirError::BadOperand {
            file: self.file,
            span: self.span(expr),
            op: op.to_owned(),
            ty: ty.to_string(),
        });
        self.intern(TyKind::Error)
    }

    /// `a + b - c`, left to right.
    pub(super) fn binary(
        &mut self,
        first: ExprId,
        rest: cyallo_hir::hir::List<cyallo_hir::hir::BinaryTerm>,
        expected: Option<TyId>,
    ) -> TyId {
        let terms = self.b.program.file(self.file).hir.list(rest);
        let operand_hint = match terms.first().map(|t| t.op) {
            Some(op) if is_arithmetic(op) => expected,
            _ => None,
        };
        let mut left = self.expr(first, operand_hint);
        let first_span = self.span(first);
        for term in terms {
            let span = Span {
                start: first_span.start,
                end: term.span.end,
            };
            left = match term.op {
                BinaryOp::And | BinaryOp::Or => {
                    let bool_ = self.prim(Prim::Bool);
                    self.coerce(left, bool_, first_span);
                    self.expect(term.operand, bool_);
                    bool_
                }
                BinaryOp::Eq
                | BinaryOp::Ne
                | BinaryOp::Lt
                | BinaryOp::Le
                | BinaryOp::Gt
                | BinaryOp::Ge => {
                    let right = self.expr(term.operand, Some(left));
                    if !self.unify(left, right) {
                        self.mismatch(term.operand, left, right);
                    }
                    let trait_name = if matches!(term.op, BinaryOp::Eq | BinaryOp::Ne) {
                        "PartialEq"
                    } else {
                        "PartialOrd"
                    };
                    self.comparable(span, term.op, left, trait_name);
                    let peeled = self.peel_refs(left);
                    self.want_operator(term.operand, trait_name, peeled, Some(peeled));
                    self.prim(Prim::Bool)
                }
                BinaryOp::Shl | BinaryOp::Shr => {
                    let right = self.expr(term.operand, None);
                    self.integer_operand(span, op_text(term.op), left);
                    self.integer_operand(self.span(term.operand), op_text(term.op), right);
                    left
                }
                op => {
                    let right = self.expr(term.operand, Some(left));
                    self.want_operator(term.operand, operator_trait_name(op), left, Some(right));
                    self.arithmetic(span, op, left, right)
                }
            };
        }
        left
    }

    pub(super) fn mismatch(&mut self, at: ExprId, expected: TyId, found: TyId) {
        let expected = self.resolve(expected);
        let found = self.resolve(found);
        if self.has_error(expected) || self.has_error(found) {
            return;
        }
        self.b.errors.push(AirError::TypeMismatch {
            file: self.file,
            span: self.span(at),
            expected: self.b.table.display(self.b.program, expected),
            found: self.b.table.display(self.b.program, found),
        });
    }

    /// `left op right` for an arithmetic or bitwise operator: both sides
    /// one primitive type. Other types go through traits (stage 3b).
    pub(super) fn arithmetic(&mut self, span: Span, op: BinaryOp, left: TyId, right: TyId) -> TyId {
        let l = self.shallow(left);
        let r = self.shallow(right);
        let primitive =
            |c: &mut Self, t: TyId| matches!(c.kind(t), TyKind::Prim(_) | TyKind::Var(_));
        if !primitive(self, l) || !primitive(self, r) {
            return self.user_operator(span, op, l, r);
        }
        if !self.unify(l, r) {
            let (lr, rr) = (self.resolve(l), self.resolve(r));
            self.b.errors.push(AirError::TypeMismatch {
                file: self.file,
                span,
                expected: self.b.table.display(self.b.program, lr),
                found: self.b.table.display(self.b.program, rr),
            });
            return self.intern(TyKind::Error);
        }
        let t = self.shallow(l);
        let ok = match self.kind(t) {
            TyKind::Prim(p) => match op {
                BinaryOp::BitAnd | BinaryOp::BitOr | BinaryOp::BitXor => {
                    p == Prim::Bool || p.is_int()
                }
                _ => p.is_int() || p.is_float(),
            },
            _ => true,
        };
        if !ok {
            let TyKind::Prim(p) = self.kind(t) else {
                unreachable!()
            };
            self.b.errors.push(AirError::BadOperand {
                file: self.file,
                span,
                op: op_text(op).to_owned(),
                ty: p.to_string(),
            });
            return self.intern(TyKind::Error);
        }
        l
    }

    pub(super) fn integer_operand(&mut self, span: Span, op: &str, ty: TyId) {
        let t = self.shallow(ty);
        if let TyKind::Prim(p) = self.kind(t)
            && !p.is_int()
        {
            self.b.errors.push(AirError::BadOperand {
                file: self.file,
                span,
                op: op.to_owned(),
                ty: p.to_string(),
            });
        }
    }

    /// `value as T`: between numeric types, `bool` and `char` to integers,
    /// and `u8` to `char`.
    pub(super) fn cast(&mut self, expr: ExprId, from: TyId, to: TyId) {
        let f = self.shallow(from);
        let t = self.shallow(to);
        // A literal takes the target type when it can.
        if let TyKind::Var(id) = self.kind(f) {
            if self.unify(f, t) {
                return;
            }
            // A number literal casts to another numeric type; a string
            // literal is text, which `as` doesn't convert.
            let kind = self.var(id).map(|i| self.vars[i].kind);
            let target_numeric =
                matches!(self.kind(t), TyKind::Prim(p) if p.is_int() || p.is_float());
            let ok = match kind {
                Some(VarKind::Int | VarKind::Float) => target_numeric,
                Some(VarKind::Str) => false,
                _ => {
                    self.incomplete = true;
                    true
                }
            };
            if !ok {
                let (fr, tr) = (self.resolve(f), self.resolve(t));
                self.b.errors.push(AirError::BadCast {
                    file: self.file,
                    span: self.span(expr),
                    from: self.b.table.display(self.b.program, fr),
                    to: self.b.table.display(self.b.program, tr),
                });
            }
            return;
        }
        let ok = match (self.kind(f), self.kind(t)) {
            (TyKind::Prim(a), TyKind::Prim(b)) => {
                (a.is_number() && b.is_number())
                    || (matches!(a.class(), PrimClass::Bool | PrimClass::Char) && b.is_int())
                    || (a == Prim::U8 && b == Prim::Char)
                    || a == b
            }
            _ => {
                // Other casts need types stage 3b knows.
                self.incomplete = true;
                true
            }
        };
        if !ok {
            let (fr, tr) = (self.resolve(f), self.resolve(t));
            self.b.errors.push(AirError::BadCast {
                file: self.file,
                span: self.span(expr),
                from: self.b.table.display(self.b.program, fr),
                to: self.b.table.display(self.b.program, tr),
            });
        }
    }

    /// `Option(T)`, through the lang item.
    pub(super) fn option_of(&mut self, inner: TyId) -> TyId {
        match self.cx.lang.decls.get("Option") {
            Some(&def) => self.intern(TyKind::Apply {
                def,
                args: Arc::from([TyArg::Ty(inner)]),
            }),
            None => self.unknown(),
        }
    }

    /// `left op right` on types that aren't primitive: through the
    /// operator's trait.
    /// `target op= found`: built in on primitives, otherwise through the
    /// operator's own assignment trait, `AddAssign` for `+=`, as MIR
    /// calls it. Kept out of [`Self::expr`], which recurses.
    #[inline(never)]
    pub(super) fn compound_assign(
        &mut self,
        expr: ExprId,
        op: cyallo_hir::hir::AssignOp,
        target: TyId,
        found: TyId,
    ) {
        let span = self.span(expr);
        self.want_operator(expr, compound_trait_name(op), target, Some(found));
        let (l, r) = (self.shallow(target), self.shallow(found));
        let primitive = |c: &Self, t: TyId| matches!(c.kind(t), TyKind::Prim(_) | TyKind::Var(_));
        if primitive(self, l) && primitive(self, r) {
            self.arithmetic(span, assign_op(op), target, found);
        } else {
            let text = assign_op_text(op);
            self.trait_operator(span, (compound_trait_name(op), text), l, r);
        }
    }

    pub(super) fn user_operator(
        &mut self,
        span: Span,
        op: BinaryOp,
        left: TyId,
        right: TyId,
    ) -> TyId {
        self.trait_operator(span, (operator_trait_name(op), op_text(op)), left, right)
    }

    /// `left op right` through the operator trait `trait_name`, whose
    /// operator is written `text`.
    pub(super) fn trait_operator(
        &mut self,
        span: Span,
        (trait_name, text): (&str, &str),
        left: TyId,
        right: TyId,
    ) -> TyId {
        match self.operator_output(trait_name, left, Some(right)) {
            Some(out) => {
                self.note_operator(span, text, left);
                out
            }
            None => {
                let l = self.shallow(left);
                if matches!(
                    self.kind(l),
                    TyKind::Var(_) | TyKind::Unknown | TyKind::Error | TyKind::Deferred(..)
                ) {
                    return self.unknown();
                }
                let resolved = self.resolve(l);
                let ty = self.b.table.display(self.b.program, resolved);
                self.b.errors.push(AirError::BadOperand {
                    file: self.file,
                    span,
                    op: text.to_owned(),
                    ty,
                });
                self.intern(TyKind::Error)
            }
        }
    }

    /// `-x` or `!x` on a type that isn't primitive.
    pub(super) fn unary_trait(
        &mut self,
        expr: ExprId,
        trait_name: &str,
        op: &str,
        ty: TyId,
    ) -> TyId {
        if matches!(
            self.kind(ty),
            TyKind::Unknown | TyKind::Error | TyKind::Deferred(..)
        ) {
            return self.unknown();
        }
        match self.operator_output(trait_name, ty, None) {
            Some(out) => {
                let span = self.span(expr);
                self.note_operator(span, op, ty);
                out
            }
            None => {
                let resolved = self.resolve(ty);
                let text = self.b.table.display(self.b.program, resolved);
                self.bad_operand_text(expr, op, &text)
            }
        }
    }

    /// A comparison on a type that isn't primitive needs `PartialEq` or
    /// `PartialOrd`.
    /// References compare by what they point to, as Rust's
    /// `impl PartialEq for &A` does.
    pub(super) fn comparable(&mut self, span: Span, op: BinaryOp, ty: TyId, trait_name: &str) {
        let mut t = self.shallow(ty);
        for _ in 0..crate::types::MAX_NESTING {
            match self.kind(t) {
                TyKind::Ref { inner, .. } => t = self.shallow(inner),
                _ => break,
            }
        }
        if matches!(
            self.kind(t),
            TyKind::Prim(_)
                | TyKind::Var(_)
                | TyKind::Unknown
                | TyKind::Error
                | TyKind::Deferred(..)
                | TyKind::Const(_)
        ) {
            return;
        }
        let Some(trait_def) = self.operator_trait(trait_name) else {
            return;
        };
        let trait_ty = self.intern(TyKind::Named(trait_def));
        if self.implements(t, trait_ty, 0) {
            if self.pure.is_some() {
                self.proc_operator = self.operator_is_proc(t, trait_def);
                self.note_operator(span, op_text(op), t);
            }
        } else {
            let resolved = self.resolve(t);
            let text = self.b.table.display(self.b.program, resolved);
            self.b.errors.push(AirError::BadOperand {
                file: self.file,
                span,
                op: op_text(op).to_owned(),
                ty: text,
            });
        }
    }

    pub(super) fn bad_operand_text(&mut self, expr: ExprId, op: &str, ty: &str) -> TyId {
        self.b.errors.push(AirError::BadOperand {
            file: self.file,
            span: self.span(expr),
            op: op.to_owned(),
            ty: ty.to_string(),
        });
        self.intern(TyKind::Error)
    }
}
