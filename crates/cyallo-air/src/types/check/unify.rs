//! Unification and coercion: when two types are the same, and when one stands
//! where another goes.

use super::{
    AirError, ArgValue, Checker, DefId, PointerKind, Prim, Span, TyArg, TyId, TyKind, Value,
    VarKind, routine_rank, view,
};

impl<'c, 'b, 'a> Checker<'c, 'b, 'a> {
    /// Makes `a` and `b` the same type, binding variables. False if they
    /// can't be.
    pub(super) fn unify(&mut self, a: TyId, b: TyId) -> bool {
        let a = self.shallow(a);
        let b = self.shallow(b);
        if a == b {
            return true;
        }
        // The common cases, by reference: no copy of either type.
        {
            let (ka, kb) = (self.b.table.kind(a), self.b.table.kind(b));
            match (ka, kb) {
                // A variable meeting an error takes it, so nothing later
                // reports it again.
                (&TyKind::Var(x), TyKind::Error) => return self.bind_error(x, b),
                (TyKind::Error, &TyKind::Var(y)) => return self.bind_error(y, a),
                (TyKind::Error | TyKind::Unknown, _) | (_, TyKind::Error | TyKind::Unknown) => {
                    return true;
                }
                (TyKind::Prim(Prim::Never), _) | (_, TyKind::Prim(Prim::Never)) => return true,
                // Two distinct primitives, or a primitive and a named type.
                (
                    TyKind::Prim(_) | TyKind::Ranged(_) | TyKind::Named(_),
                    TyKind::Prim(_) | TyKind::Ranged(_) | TyKind::Named(_),
                ) => {
                    return false;
                }
                (&TyKind::Var(x), &TyKind::Var(y)) => return self.join_vars(x, a, y, b),
                (&TyKind::Var(x), _) => return self.bind(x, b),
                (_, &TyKind::Var(y)) => return self.bind(y, a),
                _ => {}
            }
        }
        let (ka, kb) = (self.kind(a), self.kind(b));
        match (&ka, &kb) {
            // Already reported, or for stage 3b: never a new error.
            (TyKind::Error | TyKind::Unknown, _) | (_, TyKind::Error | TyKind::Unknown) => true,
            // `never` fits anywhere.
            (TyKind::Prim(Prim::Never), _) | (_, TyKind::Prim(Prim::Never)) => true,
            (TyKind::Var(x), TyKind::Var(y)) => self.join_vars(*x, a, *y, b),
            (TyKind::Var(x), _) => self.bind(*x, b),
            (_, TyKind::Var(y)) => self.bind(*y, a),
            (TyKind::Tuple(x), TyKind::Tuple(y)) => {
                x.len() == y.len() && x.iter().zip(y.iter()).all(|(p, q)| self.unify(*p, *q))
            }
            (TyKind::Array { elem: x, len: n }, TyKind::Array { elem: y, len: m }) => {
                self.same_length(*n, *m) && self.unify(*x, *y)
            }
            (TyKind::Slice(x), TyKind::Slice(y)) => self.unify(*x, *y),
            (
                TyKind::Ref {
                    mutable: m1,
                    inner: x,
                    ..
                },
                TyKind::Ref {
                    mutable: m2,
                    inner: y,
                    ..
                },
            ) => m1 == m2 && self.unify(*x, *y),
            (TyKind::Pointer { kind: k1, inner: x }, TyKind::Pointer { kind: k2, inner: y }) => {
                k1 == k2 && self.unify(*x, *y)
            }
            (TyKind::Apply { def: d1, args: x }, TyKind::Apply { def: d2, args: y }) => {
                let def = *d1;
                d1 == d2
                    && x.len() == y.len()
                    && x.iter()
                        .zip(y.iter())
                        .enumerate()
                        .all(|(i, (p, q))| self.same_type_arg(def, i, p, q))
            }
            // A trait object's traits, and a bound's, are the same trait by
            // trait, so their arguments are inferred through them.
            (TyKind::Dyn(x, _), TyKind::Dyn(y, _)) | (TyKind::Bounds(x), TyKind::Bounds(y)) => {
                x.len() == y.len() && x.iter().zip(y.iter()).all(|(p, q)| self.unify(*p, *q))
            }
            (TyKind::Maybe(x), TyKind::Maybe(y)) => self.unify(*x, *y),
            (
                TyKind::Constrained {
                    base: x,
                    constraints: m,
                },
                TyKind::Constrained {
                    base: y,
                    constraints: n,
                },
            ) => {
                self.unify(*x, *y)
                    && m.len() == n.len()
                    && m.iter()
                        .zip(n.iter())
                        .all(|(p, q)| p.0 == q.0 && self.unify(p.1, q.1))
            }
            // A record is the expression that wrote it, its fields filled
            // in; an anonymous record, an object and a view are their
            // fields.
            (
                TyKind::Shape {
                    kind: k1,
                    site: s1,
                    fields: x,
                    ..
                },
                TyKind::Shape {
                    kind: k2,
                    site: s2,
                    fields: y,
                    ..
                },
            ) => {
                k1 == k2
                    && s1 == s2
                    && x.len() == y.len()
                    && x.iter()
                        .zip(y.iter())
                        .all(|(p, q)| p.name == q.name && self.unify(p.ty, q.ty))
            }
            // A `fn` and a `proc` are different types; `coerces` lets a `fn`
            // stand where a `proc` goes, never the other way (Q17.4).
            (
                TyKind::Routine {
                    kind: k1,
                    params: p1,
                    ret: r1,
                },
                TyKind::Routine {
                    kind: k2,
                    params: p2,
                    ret: r2,
                },
            ) => {
                k1 == k2
                    && p1.len() == p2.len()
                    && p1.iter().zip(p2.iter()).all(|(p, q)| self.unify(*p, *q))
                    && self.unify(*r1, *r2)
            }
            (TyKind::Projection { base: x, name: n }, TyKind::Projection { base: y, name: m }) => {
                n == m && self.unify(*x, *y)
            }
            // Anything else differs. So does a path or a `const`'s type
            // still unresolved here: nothing shows what it is, so taking
            // it for the other type could only accept too much.
            _ => false,
        }
    }

    /// Binds the unbound variable `id` to `to`, if its kind allows.
    pub(super) fn bind(&mut self, id: u32, to: TyId) -> bool {
        let Some(i) = self.var(id) else { return false };
        let fits = match self.vars[i].kind {
            VarKind::Any => !self.occurs(id, to),
            VarKind::Int => self.is_numeric(to),
            VarKind::Float => self.is_float(to),
            // A text literal is `&utf8` unless something says `&utf16`, so
            // as `&T` it makes `T` `utf8`.
            VarKind::Str => self.is_text_ref(to) || self.text_behind_var(to),
        };
        if fits {
            self.set_bound(i, to);
        }
        fits
    }

    /// False only when two array lengths are both known and differ.
    pub(super) fn same_length(
        &mut self,
        n: crate::types::Written,
        m: crate::types::Written,
    ) -> bool {
        let usize_ty = self.prim(Prim::Usize);
        self.b.same_arg(n, m, usize_ty, self.renamed)
    }

    /// Unifies the `index`-th arguments of two calls of the type-building
    /// `fn` `def`. A value is compared by what it is, never by where it
    /// is written; a type is a value too, so a value argument that is a
    /// type meets a type argument. Each pair is matched by name, so a new
    /// kind of argument must say how it compares.
    pub(super) fn same_type_arg(&mut self, def: DefId, index: usize, p: &TyArg, q: &TyArg) -> bool {
        // An argument the body never uses isn't part of the type (Q46.1):
        // the two still agree where they can, so a variable there is
        // filled, but a mismatch is no mismatch.
        if !self.b.table.body_uses(def, index) {
            self.probe(|c| c.same_arg_at(def, index, p, q));
            return true;
        }
        self.same_arg_at(def, index, p, q)
    }

    /// [`Self::same_type_arg`] for an argument the body uses.
    fn same_arg_at(&mut self, def: DefId, index: usize, p: &TyArg, q: &TyArg) -> bool {
        match (p, q) {
            (TyArg::Ty(p), TyArg::Ty(q)) => self.unify(*p, *q),
            (TyArg::Value(p), TyArg::Value(q)) => {
                let ty = self.b.arg_ty(def, index);
                self.b.same_arg(*p, *q, ty, self.renamed)
            }
            (TyArg::Ty(t), TyArg::Value(w)) | (TyArg::Value(w), TyArg::Ty(t)) => {
                let ty = self.b.arg_ty(def, index);
                match self.b.arg_value(*w, ty) {
                    ArgValue::Known(value) => match *value.value() {
                        Value::Type(u) => self.unify(*t, u),
                        _ => false,
                    },
                    ArgValue::Param(..) => false,
                    ArgValue::Unknown => true,
                }
            }
            (TyArg::Region(_), TyArg::Region(_)) => true,
            // An inferred call's placeholder, as in `Pair(_, _)` from a
            // literal, which fills each parameter with a variable, a
            // lifetime's too.
            (TyArg::Ty(t), TyArg::Region(_)) | (TyArg::Region(_), TyArg::Ty(t)) => {
                let t = self.shallow(*t);
                matches!(
                    self.kind(t),
                    TyKind::Var(_) | TyKind::Unknown | TyKind::Error
                )
            }
            (TyArg::Value(_), TyArg::Region(_)) | (TyArg::Region(_), TyArg::Value(_)) => false,
        }
    }

    /// Binds the unbound variable `id` to the error type `error`, whatever
    /// its kind.
    pub(super) fn bind_error(&mut self, id: u32, error: TyId) -> bool {
        if let Some(i) = self.var(id) {
            self.set_bound(i, error);
        }
        true
    }

    /// Binds the variable in `slot`, noting it while a probe runs.
    pub(super) fn set_bound(&mut self, slot: usize, to: TyId) {
        self.vars[slot].bound = Some(to);
        self.rebound += 1;
        if self.probing > 0 {
            self.trail.push(slot);
        }
    }

    /// Joins two unbound variables, keeping the narrower kind.
    pub(super) fn join_vars(&mut self, x: u32, a: TyId, y: u32, b: TyId) -> bool {
        let (Some(i), Some(j)) = (self.var(x), self.var(y)) else {
            return false;
        };
        let (kx, ky) = (self.vars[i].kind, self.vars[j].kind);
        let narrower = match (kx, ky) {
            (VarKind::Any, _) => Some((i, b)),
            (_, VarKind::Any) => Some((j, a)),
            (k1, k2) if k1 == k2 => Some((i, b)),
            // An integer literal fits a float.
            (VarKind::Int, VarKind::Float) => Some((i, b)),
            (VarKind::Float, VarKind::Int) => Some((j, a)),
            _ => None,
        };
        match narrower {
            Some((slot, to)) => {
                self.set_bound(slot, to);
                true
            }
            None => false,
        }
    }

    /// True if `ty` holds a type already reported, or one stage 3a doesn't
    /// know: a mismatch with it would only repeat an earlier problem.
    pub(super) fn has_error(&mut self, ty: TyId) -> bool {
        match self.b.table.kind(ty) {
            TyKind::Prim(_) | TyKind::Named(_) => return false,
            _ => {}
        }
        match self.kind(ty) {
            TyKind::Error | TyKind::Unknown => true,
            kind => crate::types::eval_children(&kind)
                .into_iter()
                .any(|t| self.has_error(t)),
        }
    }

    /// True if `ty`, through the variables bound so far, holds an error or
    /// a type not known while checking. Unlike [`Self::has_error`] on a
    /// resolved type, an unbound variable isn't one.
    pub(super) fn holds_problem(&mut self, ty: TyId) -> bool {
        let ty = self.shallow(ty);
        match self.kind(ty) {
            TyKind::Error | TyKind::Unknown => true,
            TyKind::Var(_) | TyKind::Prim(_) | TyKind::Named(_) => false,
            kind => crate::types::eval_children(&kind)
                .into_iter()
                .any(|t| self.holds_problem(t)),
        }
    }

    /// Binds each unbound variable in `ty` to the error type.
    pub(super) fn poison_vars(&mut self, ty: TyId) {
        let ty = self.shallow(ty);
        match self.kind(ty) {
            TyKind::Var(x) => {
                let error = self.intern(TyKind::Error);
                self.bind_error(x, error);
            }
            TyKind::Prim(_) | TyKind::Named(_) | TyKind::Error | TyKind::Unknown => {}
            kind => {
                for t in crate::types::eval_children(&kind) {
                    self.poison_vars(t);
                }
            }
        }
    }

    pub(super) fn occurs(&mut self, id: u32, ty: TyId) -> bool {
        let ty = self.shallow(ty);
        match self.kind(ty) {
            TyKind::Var(other) => other == id,
            kind => crate::types::eval_children(&kind)
                .into_iter()
                .any(|t| self.occurs(id, t)),
        }
    }

    pub(super) fn is_numeric(&mut self, ty: TyId) -> bool {
        match *self.b.table.kind(ty) {
            TyKind::Prim(p) => p.is_int() || p.is_float(),
            TyKind::Ranged(_) => true,
            _ => false,
        }
    }

    pub(super) fn is_float(&mut self, ty: TyId) -> bool {
        matches!(*self.b.table.kind(ty), TyKind::Prim(p) if p.is_float())
    }

    /// For `&T` with `T` an unbound variable: binds `T` to `utf8`.
    fn text_behind_var(&mut self, ty: TyId) -> bool {
        let TyKind::Ref {
            mutable: false,
            inner,
            ..
        } = self.kind(ty)
        else {
            return false;
        };
        let inner = self.shallow(inner);
        match self.kind(inner) {
            TyKind::Var(v)
                if self
                    .var(v)
                    .is_some_and(|i| self.vars[i].kind == VarKind::Any) =>
            {
                let utf8 = self.prim(Prim::Utf8);
                self.bind(v, utf8)
            }
            _ => false,
        }
    }

    pub(super) fn is_text_ref(&mut self, ty: TyId) -> bool {
        match self.kind(ty) {
            TyKind::Ref {
                mutable: false,
                inner,
                ..
            } => matches!(self.kind(inner), TyKind::Prim(Prim::Utf8 | Prim::Utf16)),
            _ => false,
        }
    }

    /// Checks that `found` is `expected`, allowing the coercions Rust
    /// allows here: `&mut T` to `&T`, `&[N]T` to `&[]T`, `gc T` to
    /// `weak gc T`, and a `fn` where a `proc` is expected; and a pointer to
    /// a value as the same pointer to a view of it. Reports a mismatch at
    /// `span`.
    pub(super) fn coerce(&mut self, found: TyId, expected: TyId, span: Span) {
        let coercing = self.coercing.take();
        if self.coerces(found, expected) {
            if let Some((source, object)) = self.pending_dyn.take() {
                self.want_dyn(coercing, source, (expected, object), span);
            }
            if let (Some(expr), Some(record)) = (coercing, self.pending_record.take()) {
                self.records.push((expr, record));
            }
            // A view's warnings.
            self.report_view_notes(span);
            return;
        }
        if self.report_view_notes(span) {
            return;
        }
        // A variable still unbound is no error: only what was reported or
        // isn't known while checking keeps the mismatch quiet.
        if self.holds_problem(expected) || self.holds_problem(found) {
            return;
        }
        let (written_expected, written_found) = (expected, found);
        let expected = self.resolve(expected);
        let found = self.resolve(found);
        // The variables in a mismatch take the error, so nothing that
        // waited on them is reported again.
        self.poison_vars(written_expected);
        self.poison_vars(written_found);
        self.b.errors.push(AirError::TypeMismatch {
            file: self.file,
            span,
            expected,
            found,
        });
    }

    pub(super) fn coerces(&mut self, found: TyId, expected: TyId) -> bool {
        self.view_notes.clear();
        self.pending_dyn = None;
        self.pending_record = None;
        let f = self.shallow(found);
        let e = self.shallow(expected);
        let (kf, ke) = (self.kind(f), self.kind(e));
        // A pointer to a value as the same pointer to a view of it.
        if let Some((x, y)) = view::same_pointer(&kf, &ke)
            && let Some(ok) = self.view_conversion(x, y)
        {
            return ok;
        }
        // An anonymous record as a record type with the same fields.
        if let Some(ok) = self.record_conversion(f, e) {
            return ok;
        }
        match (kf, ke) {
            (
                TyKind::Ref {
                    mutable: true,
                    inner: x,
                    ..
                },
                TyKind::Ref {
                    mutable: false,
                    inner: y,
                    ..
                },
            ) => self.coerces_inner(x, y),
            (
                TyKind::Ref {
                    mutable: m1,
                    inner: x,
                    ..
                },
                TyKind::Ref {
                    mutable: m2,
                    inner: y,
                    ..
                },
            ) if m1 == m2 => self.coerces_inner(x, y),
            (
                TyKind::Pointer {
                    kind: PointerKind::Gc,
                    inner: x,
                },
                TyKind::Pointer {
                    kind: PointerKind::WeakGc,
                    inner: y,
                },
            ) => self.unify(x, y),
            // A `fn` where a `proc` goes, and either where an `unsafe proc`
            // goes; never the other way (Q17.4).
            (
                TyKind::Routine {
                    kind: k1,
                    params: p1,
                    ret: r1,
                },
                TyKind::Routine {
                    kind: k2,
                    params: p2,
                    ret: r2,
                },
            ) if routine_rank(k1) < routine_rank(k2) => {
                p1.len() == p2.len()
                    && p1.iter().zip(p2.iter()).all(|(p, q)| self.unify(*p, *q))
                    && self.unify(r1, r2)
            }
            _ => self.unify(f, e),
        }
    }

    /// Behind a reference: `[N]T` coerces to `[]T`.
    pub(super) fn coerces_inner(&mut self, found: TyId, expected: TyId) -> bool {
        let f = self.shallow(found);
        let e = self.shallow(expected);
        match (self.kind(f), self.kind(e)) {
            (TyKind::Array { elem: x, .. }, TyKind::Slice(y)) => self.unify(x, y),
            // A value seen as a trait object: its `impl`s are checked once
            // inference is done (`want_dyn`), when a value whose type is
            // still a variable has one.
            (found_kind, TyKind::Dyn(..)) if !matches!(found_kind, TyKind::Dyn(..)) => {
                self.pending_dyn = Some((f, e));
                true
            }
            _ => self.unify(f, e),
        }
    }
}
