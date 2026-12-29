//! Operators and casts, built in and through traits.

use super::known::Known;
use super::obligation::Wait;
use super::{
    AirError, Arc, BinaryOp, Checker, ExprId, ExprKind, ItemKind, LitKind, PathRef, PointerKind,
    Prim, Region, Res, Span, TyArg, TyId, TyKind, UnaryOp, VarKind, assign_op, assign_op_text,
    binary_trait, compound_trait, is_arithmetic, op_text,
};
use cyallo_hir::LangDecl;

use crate::int_range::Ints;
use crate::types::ranged::{Converts, base};

/// A built-in operator, as the types it is built for.
#[derive(Clone, Copy)]
pub(super) enum Operator {
    Neg,
    Not,
    /// An arithmetic, bit or shift operator. A shift asks of its amount.
    Binary(BinaryOp),
}

impl Operator {
    /// True if the operator is built in on `p`.
    pub(super) fn takes(self, p: Prim) -> bool {
        match self {
            Self::Neg => p.is_signed() || p.is_float(),
            Self::Not => p == Prim::Bool || p.is_int(),
            Self::Binary(op) => match op {
                BinaryOp::Shl | BinaryOp::Shr => p.is_int(),
                BinaryOp::BitAnd | BinaryOp::BitOr | BinaryOp::BitXor => {
                    p == Prim::Bool || p.is_int()
                }
                BinaryOp::Mul | BinaryOp::Div | BinaryOp::Rem | BinaryOp::Add | BinaryOp::Sub => {
                    p.is_int() || p.is_float()
                }
                // A comparison or a lazy operator has no rule here.
                BinaryOp::Eq
                | BinaryOp::Ne
                | BinaryOp::Lt
                | BinaryOp::Le
                | BinaryOp::Gt
                | BinaryOp::Ge
                | BinaryOp::And
                | BinaryOp::Or => false,
            },
        }
    }

    /// True if the operator is built in on `ints`: a ranged integer has
    /// its base's arithmetic, and no bitwise operators (Q61.5).
    pub(super) fn takes_ints(self, ints: Ints) -> bool {
        let arithmetic = match self {
            Self::Neg => true,
            Self::Not => false,
            Self::Binary(op) => matches!(
                op,
                BinaryOp::Mul | BinaryOp::Div | BinaryOp::Rem | BinaryOp::Add | BinaryOp::Sub
            ),
        };
        self.takes(base(ints)) && (arithmetic || matches!(ints, Ints::Whole(_)))
    }

    /// The operator as written.
    pub(super) fn text(self) -> &'static str {
        match self {
            Self::Neg => "-",
            Self::Not => "!",
            Self::Binary(op) => op_text(op),
        }
    }
}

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
                self.unary_on(expr, op, ty)
            }
            UnaryOp::Not => {
                let ty = self.expr(operand, expected);
                self.unary_on(expr, op, ty)
            }
            UnaryOp::Deref => {
                let ty = self.expr(operand, None);
                self.note_through(expr, ty, None);
                self.deref_of(expr, ty)
            }
            UnaryOp::Ref | UnaryOp::RefMut => {
                let hint = match expected.map(|e| self.shallow(e)).map(|e| self.kind(e)) {
                    Some(TyKind::Ref { inner, .. }) => Some(inner),
                    _ => None,
                };
                let inner = self.expr(operand, hint);
                if op == UnaryOp::RefMut {
                    self.note_mut_ref(expr, operand, inner);
                    self.changes(operand);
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

    /// `-ty` or `!ty`: built in on primitives, otherwise through `Neg`
    /// or `Not`.
    pub(super) fn unary_on(&mut self, expr: ExprId, op: UnaryOp, ty: TyId) -> TyId {
        let (lang_trait, operator) = match op {
            UnaryOp::Not => (LangDecl::Not, Operator::Not),
            _ => (LangDecl::Neg, Operator::Neg),
        };
        let text = operator.text();
        let t = match self.known(ty) {
            Known::Is(t) => t,
            Known::Unbound(var) => {
                let span = self.span(expr);
                return self.wait(
                    span,
                    var,
                    Wait::Unary {
                        expr,
                        op,
                        operand: ty,
                    },
                );
            }
            Known::Pending => return self.pending(),
            Known::Reported => return self.reported(),
        };
        if !self.is_builtin(t) {
            self.want_operator(expr, lang_trait, t, None);
            return self.unary_trait(expr, lang_trait, text, t);
        }
        if self.takes(operator, t) {
            // A negated literal is checked as the value it is.
            if !(op == UnaryOp::Neg && self.negates_literal(expr)) {
                self.judge_again(self.span(expr), t, operator);
            }
            return ty;
        }
        let resolved = self.resolve(t);
        self.bad_operand(expr, text, resolved)
    }

    /// `ty.*`: what a reference or pointer points to, or a `Deref` `impl`'s
    /// `Target`.
    pub(super) fn deref_of(&mut self, expr: ExprId, ty: TyId) -> TyId {
        let t = match self.known(ty) {
            Known::Is(t) => t,
            Known::Unbound(var) => {
                let span = self.span(expr);
                return self.wait(span, var, Wait::Deref { expr, operand: ty });
            }
            Known::Pending => return self.pending(),
            Known::Reported => return self.reported(),
        };
        match self.kind(t) {
            TyKind::Ref { inner, .. }
            | TyKind::Pointer {
                kind:
                    PointerKind::Gc
                    | PointerKind::FrozenGc
                    | PointerKind::Rc
                    | PointerKind::GcRef
                    | PointerKind::FrozenGcRef,
                inner,
            } => inner,
            TyKind::Prim(_) | TyKind::Ranged(_) => self.bad_operand(expr, ".*", t),
            _ => {
                let target = match (
                    self.operator_trait(LangDecl::Deref),
                    self.b.program.intern("Target"),
                ) {
                    (Some(deref), Some(target)) => self.project(t, target, Some(deref)),
                    _ => None,
                };
                match target {
                    Some(target) => {
                        self.want_operator(expr, LangDecl::Deref, t, None);
                        target
                    }
                    None => {
                        let resolved = self.resolve(t);
                        self.bad_operand(expr, ".*", resolved)
                    }
                }
            }
        }
    }

    pub(super) fn bad_operand(&mut self, expr: ExprId, op: &'static str, ty: TyId) -> TyId {
        self.b.errors.push(AirError::BadOperand {
            file: self.file,
            span: self.span(expr),
            op,
            ty,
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
                    let lang_trait = binary_trait(term.op);
                    self.comparable(span, term.op, left, lang_trait);
                    let peeled = self.peel_refs(left);
                    self.want_operator(term.operand, lang_trait, peeled, Some(peeled));
                    self.prim(Prim::Bool)
                }
                op @ (BinaryOp::Shl | BinaryOp::Shr) => {
                    let right = self.expr(term.operand, None);
                    self.want_operator(term.operand, binary_trait(op), left, Some(right));
                    let right_span = self.span(term.operand);
                    self.shift(span, op, left, (right_span, right))
                }
                op => {
                    let right = self.expr(term.operand, Some(left));
                    self.want_operator(term.operand, binary_trait(op), left, Some(right));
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
            expected,
            found,
        });
    }

    /// `left op right` for an arithmetic or bitwise operator: both sides
    /// one primitive type. Other types go through traits (stage 3b).
    pub(super) fn arithmetic(&mut self, span: Span, op: BinaryOp, left: TyId, right: TyId) -> TyId {
        let l = self.shallow(left);
        let r = self.shallow(right);
        if !self.is_builtin(l) || !self.is_builtin(r) {
            return self.user_operator(span, op, l, r);
        }
        if !self.unify(l, r) {
            let (lr, rr) = (self.resolve(l), self.resolve(r));
            self.b.errors.push(AirError::TypeMismatch {
                file: self.file,
                span,
                expected: lr,
                found: rr,
            });
            return self.intern(TyKind::Error);
        }
        self.operand_of(span, op, l, Some(l));
        self.shallow(l)
    }

    /// `left << right` or `>>`: on primitives each side is an integer of
    /// its own type, and the result is the left's.
    pub(super) fn shift(
        &mut self,
        span: Span,
        op: BinaryOp,
        left: TyId,
        (right_span, right): (Span, TyId),
    ) -> TyId {
        let l = self.shallow(left);
        if !self.is_builtin(l) {
            return self.user_operator(span, op, l, right);
        }
        self.operand_of(span, op, l, Some(right));
        self.operand_of(right_span, op, right, None);
        left
    }

    /// True if `expr` is `-` before a literal.
    fn negates_literal(&self, expr: ExprId) -> bool {
        let hir = &self.b.program.file(self.file).hir;
        matches!(hir.expr(expr).kind, ExprKind::Unary { operand, .. }
            if matches!(hir.expr(operand).kind, ExprKind::Lit(_)))
    }

    /// True if an operator on `ty` is built in, or may be: a primitive, or
    /// a variable not yet known to be anything else.
    fn is_builtin(&mut self, ty: TyId) -> bool {
        let t = self.shallow(ty);
        matches!(
            self.kind(t),
            TyKind::Prim(_) | TyKind::Ranged(_) | TyKind::Var(_)
        )
    }

    /// Keeps `ty`, a number literal's variable `operator` was judged on as
    /// its default, to judge again on the type it ends as: an integer
    /// literal may yet be unsigned or a float.
    fn judge_again(&mut self, span: Span, ty: TyId, operator: Operator) {
        if matches!(self.kind(ty), TyKind::Var(_)) {
            self.literal_operands.push((span, ty, operator));
        }
    }

    /// True if `operator` is built in on `ty`, a literal's variable taken
    /// for its default.
    fn takes(&mut self, operator: Operator, ty: TyId) -> bool {
        match self.kind(ty) {
            TyKind::Ranged(range) => operator.takes_ints(Ints::Part(range)),
            _ => self.builtin_prim(ty).is_some_and(|p| operator.takes(p)),
        }
    }

    /// The primitive `ty` is, a number literal's variable taken for its
    /// default, which every operator treats as it does the rest of its kind.
    fn builtin_prim(&mut self, ty: TyId) -> Option<Prim> {
        match self.kind(ty) {
            TyKind::Prim(p) => Some(p),
            TyKind::Var(id) => match self.var(id).map(|i| self.vars[i].kind) {
                Some(VarKind::Int) => Some(Prim::I64),
                Some(VarKind::Float) => Some(Prim::F64),
                _ => None,
            },
            _ => None,
        }
    }

    /// Judges `op` on its operand `ty`, once that is known. A primitive
    /// must be one `op` is built in for. Another type has the operator by
    /// its trait, with `rhs` on the right; with no `rhs`, `ty` is a shift's
    /// amount, which only an integer is.
    pub(super) fn operand_of(&mut self, span: Span, op: BinaryOp, ty: TyId, rhs: Option<TyId>) {
        let t = match self.known(ty) {
            Known::Is(t) => t,
            Known::Unbound(var) => {
                self.wait_as(span, var, ty, Wait::Operand { op, ty, rhs });
                return;
            }
            Known::Pending | Known::Reported => return,
        };
        let builtin = self.is_builtin(t);
        if !builtin && let Some(rhs) = rhs {
            let out = self.user_operator(span, op, t, rhs);
            self.coerce(out, t, span);
            return;
        }
        let operator = Operator::Binary(op);
        if builtin && self.takes(operator, t) {
            self.judge_again(span, t, operator);
        } else {
            let ty = self.resolve(t);
            self.b.errors.push(AirError::BadOperand {
                file: self.file,
                span,
                op: op_text(op),
                ty,
            });
        }
    }

    /// `value as T`: from a number, `bool` or `char` to a type that holds
    /// each of its values (`Prim::widens_to`, Q47); otherwise only what
    /// converts without `as` (Q26.3). Anything else is reported, a
    /// narrowing with what to write instead.
    pub(super) fn cast(&mut self, expr: ExprId, from: TyId, to: TyId) {
        let span = self.span(expr);
        let f = match self.known(from) {
            Known::Is(f) => f,
            Known::Unbound(var) => {
                self.wait(span, var, Wait::Cast { expr, from, to });
                return;
            }
            Known::Pending | Known::Reported => return,
        };
        let t = match self.known(to) {
            Known::Is(t) => t,
            Known::Unbound(_) | Known::Pending | Known::Reported => return,
        };
        let ok = match (self.kind(f), self.kind(t)) {
            (TyKind::Prim(a), TyKind::Prim(b)) if a.is_number() && b.is_number() => {
                if !a.widens_to(b) {
                    self.b.errors.push(AirError::NarrowingCast {
                        file: self.file,
                        span,
                        from: a,
                        to: b,
                    });
                    return;
                }
                true
            }
            (TyKind::Prim(a), TyKind::Prim(b)) => a.widens_to(b),
            (TyKind::Ranged(_), TyKind::Prim(_) | TyKind::Ranged(_))
            | (TyKind::Prim(_), TyKind::Ranged(_)) => match self.b.table.converts(f, t) {
                Converts::Fits => true,
                Converts::Narrows => {
                    self.b.errors.push(AirError::NarrowingRange {
                        file: self.file,
                        span,
                        from: f,
                        to: t,
                    });
                    return;
                }
                Converts::Never => false,
            },
            // A literal takes the target type when it can: an integer
            // literal casts to any number, where its value must fit, and a
            // float literal to a float; a string literal is text, which
            // `as` doesn't convert.
            (TyKind::Var(id), target) => {
                let kind = self.var(id).map(|i| self.vars[i].kind);
                let fits = match target {
                    TyKind::Ranged(_) => kind == Some(VarKind::Int),
                    TyKind::Prim(p) if p.is_number() => {
                        kind == Some(VarKind::Int) || (kind == Some(VarKind::Float) && p.is_float())
                    }
                    _ => false,
                };
                self.unify(f, t) || fits
            }
            _ => {
                let value = match self.b.program.file(self.file).hir.expr(expr).kind {
                    ExprKind::Cast { value, .. } => Some(value),
                    _ => None,
                };
                if self.coerces(f, t) {
                    if let Some((source, object)) = self.pending_dyn.take() {
                        self.want_dyn(value, source, (t, object), span);
                    }
                    self.report_view_notes(span);
                    return;
                }
                if self.report_view_notes(span) {
                    return;
                }
                false
            }
        };
        if !ok {
            let (fr, tr) = (self.resolve(f), self.resolve(t));
            if self.has_error(fr) || self.has_error(tr) {
                return;
            }
            self.b.errors.push(AirError::BadCast {
                file: self.file,
                span,
                from: fr,
                to: tr,
            });
        }
    }

    /// `value as? T`: a reference to a trait object to what it holds. A
    /// number converts with `TryFrom` and `TryInto` instead (Q47), which
    /// the report says.
    pub(super) fn checked_cast(&mut self, expr: ExprId, from: TyId, to: TyId) {
        let (f, t) = (self.resolve(from), self.resolve(to));
        let number = |kind: &TyKind| match kind {
            TyKind::Prim(p) => p.is_number() || p.is_int_like(),
            TyKind::Var(_) => true,
            _ => false,
        };
        match (self.kind(f), self.kind(t)) {
            (TyKind::Prim(a), TyKind::Prim(b)) if !(number(&TyKind::Prim(a)) && b.is_number()) => {
                let span = self.span(expr);
                self.b.errors.push(AirError::BadCheckedCast {
                    file: self.file,
                    span,
                    from: a,
                    to: b,
                });
            }
            (from_kind, TyKind::Prim(b)) if number(&from_kind) && b.is_number() => {
                // A literal takes `T`, so it isn't left untyped.
                if matches!(from_kind, TyKind::Var(_)) {
                    self.unify(f, t);
                }
                let span = self.span(expr);
                self.b.errors.push(AirError::CheckedNumberCast {
                    file: self.file,
                    span,
                    to: b,
                });
            }
            _ => self.downcast(expr, from, to),
        }
    }

    /// `Option(T)`, through the lang item.
    /// `base.[args]`: a generic routine named by its path, specialized
    /// as `base::[args]` would be and checked here (Q21.2). Anything else
    /// is reported: no `Specialize` trait exists yet.
    pub(super) fn specialization(
        &mut self,
        expr: ExprId,
        base: ExprId,
        args: cyallo_hir::hir::List<cyallo_hir::hir::ConstArg>,
    ) -> TyId {
        let program = self.b.program;
        let hir = &program.file(self.file).hir;
        let names_routine = match hir.expr(base).kind {
            ExprKind::Path(PathRef::Written(path)) => {
                match self.b.resolution.exprs.get(&(self.file, base)) {
                    Some(&Res::Def(def)) => matches!(
                        program.file(def.file).hir.item(def.item).kind,
                        ItemKind::Routine(_)
                    ),
                    // `Point::new`: a routine found through its type.
                    Some(Res::Primitive(_) | Res::SelfType | Res::Deferred { .. }) => {
                        hir.list(path.segments).len() > 1
                    }
                    _ => false,
                }
            }
            _ => false,
        };
        if names_routine {
            if !self.specialize_args(args) {
                // No instance to give the routine: it is left unchecked.
                let reported = self.reported();
                self.exprs.push((base, reported));
                return reported;
            }
            return self.instantiation(expr, base, args);
        }
        let ty = self.expr(base, None);
        if !matches!(self.known(ty), Known::Reported) {
            let shown = self.resolve(ty);
            self.b.errors.push(AirError::NotSpecializable {
                file: self.file,
                span: self.span(expr),
                ty: shown,
            });
        }
        self.reported()
    }

    /// The types in `e.[..]`, which takes types only (Q21.1): false if one
    /// isn't, which is reported.
    fn specialize_args(&mut self, args: cyallo_hir::hir::List<cyallo_hir::hir::ConstArg>) -> bool {
        let mut all_types = true;
        use cyallo_hir::hir::ConstArg;
        let hir = &self.b.program.file(self.file).hir;
        for &arg in hir.list(args) {
            let span = match arg {
                ConstArg::Type(_) => continue,
                ConstArg::Expr(e) if self.b.expr_type(self.file, e).is_some() => continue,
                ConstArg::Expr(e) => hir.expr(e).span,
                ConstArg::Lifetime(l) => l.span,
            };
            self.b.errors.push(AirError::TypeArgumentKind {
                file: self.file,
                span,
                expected: crate::error::ArgKind::Type,
            });
            all_types = false;
        }
        all_types
    }

    pub(super) fn option_of(&mut self, inner: TyId) -> TyId {
        match self.cx.lang.decl(LangDecl::Option) {
            Some(def) => self.intern(TyKind::Apply {
                def,
                args: Arc::from([TyArg::Ty(inner)]),
            }),
            // A missing lang item is reported where lang items are read.
            None => self.reported(),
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
        self.want_operator(expr, compound_trait(op), target, Some(found));
        let (l, r) = (self.shallow(target), self.shallow(found));
        if self.is_builtin(l) && self.is_builtin(r) {
            match assign_op(op) {
                op @ (BinaryOp::Shl | BinaryOp::Shr) => {
                    self.shift(span, op, target, (span, found));
                }
                op => {
                    self.arithmetic(span, op, target, found);
                }
            }
        } else {
            let text = assign_op_text(op);
            self.trait_operator(span, (compound_trait(op), text), l, r);
        }
    }

    pub(super) fn user_operator(
        &mut self,
        span: Span,
        op: BinaryOp,
        left: TyId,
        right: TyId,
    ) -> TyId {
        self.trait_operator(span, (binary_trait(op), op_text(op)), left, right)
    }

    /// `left op right` through the operator trait `lang_trait`, whose
    /// operator is written `text`.
    pub(super) fn trait_operator(
        &mut self,
        span: Span,
        (lang_trait, text): (LangDecl, &'static str),
        left: TyId,
        right: TyId,
    ) -> TyId {
        let output = match self.operator_output(lang_trait, left, Some(right)) {
            Ok(output) => output,
            // What isn't known yet may choose.
            Err(indices) => match self.known(right) {
                Known::Unbound(var) => {
                    return self.wait(
                        span,
                        var,
                        Wait::Operator {
                            lang_trait,
                            text,
                            left,
                            right,
                        },
                    );
                }
                _ => {
                    self.report_ambiguous_impls(span, &indices);
                    return self.reported();
                }
            },
        };
        match output {
            Some(out) => {
                self.note_operator(span, text, left);
                out
            }
            None => {
                // Something reported on the right says nothing new here.
                match self.known(right) {
                    Known::Reported => return self.reported(),
                    Known::Pending => return self.pending(),
                    Known::Is(_) | Known::Unbound(_) => {}
                }
                let l = match self.known(left) {
                    Known::Is(l) => l,
                    Known::Unbound(var) => {
                        return self.wait(
                            span,
                            var,
                            Wait::Operator {
                                lang_trait,
                                text,
                                left,
                                right,
                            },
                        );
                    }
                    Known::Pending => return self.pending(),
                    Known::Reported => return self.reported(),
                };
                let resolved = self.resolve(l);
                self.b.errors.push(AirError::BadOperand {
                    file: self.file,
                    span,
                    op: text,
                    ty: resolved,
                });
                self.intern(TyKind::Error)
            }
        }
    }

    /// `-x` or `!x` on a type that isn't primitive.
    pub(super) fn unary_trait(
        &mut self,
        expr: ExprId,
        lang_trait: LangDecl,
        op: &'static str,
        ty: TyId,
    ) -> TyId {
        match self.operator_output(lang_trait, ty, None) {
            Ok(Some(out)) => {
                let span = self.span(expr);
                self.note_operator(span, op, ty);
                out
            }
            Ok(None) => {
                let resolved = self.resolve(ty);
                self.bad_operand(expr, op, resolved)
            }
            Err(indices) => {
                let span = self.span(expr);
                self.report_ambiguous_impls(span, &indices);
                self.reported()
            }
        }
    }

    /// A comparison on a type that isn't primitive needs `PartialEq` or
    /// `PartialOrd`.
    /// References compare by what they point to, as Rust's
    /// `impl PartialEq for &A` does.
    pub(super) fn comparable(&mut self, span: Span, op: BinaryOp, ty: TyId, lang_trait: LangDecl) {
        let mut t = self.shallow(ty);
        for _ in 0..crate::types::MAX_NESTING {
            match self.kind(t) {
                TyKind::Ref { inner, .. } => t = self.shallow(inner),
                _ => break,
            }
        }
        let t = match self.known(t) {
            Known::Is(t) => t,
            Known::Unbound(var) => {
                self.wait(span, var, Wait::Compare { op, ty, lang_trait });
                return;
            }
            Known::Pending | Known::Reported => return,
        };
        if self.is_builtin(t) {
            return;
        }
        let Some(trait_def) = self.operator_trait(lang_trait) else {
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
            self.b.errors.push(AirError::BadOperand {
                file: self.file,
                span,
                op: op_text(op),
                ty: resolved,
            });
        }
    }
}
