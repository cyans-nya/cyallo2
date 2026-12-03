//! Lowering patterns: `match`, `let` with a pattern, `if let`, and
//! parameters that destructure.
//!
//! A pattern becomes candidates, one per alternative of its or-patterns,
//! each a list of tests on places and a list of bindings. A `match` tries
//! its arms in order, and each arm its candidates in order: the tests run
//! one after another, and the first to fail goes on to the next
//! candidate. Bindings are made only once every test passed, so a failed
//! arm moves nothing. In a guard, a binding reads the matched place
//! through a reference, as in Rust, and the arm binds for real once the
//! guard holds.

use cyallo_air::prim::Prim;
use cyallo_air::res::Res;
use cyallo_air::types::TyId;
use cyallo_hir::hir::{BindingMode, List, LitKind, MatchArm, PatKind, PathRef, RangeKind};
use cyallo_hir::{ExprId, PatId};
use cyallo_lexer::Span;

use super::Builder;
use crate::error::MirError;
use crate::exhaustive::{self, variant_index};
use crate::mir::{
    BlockId, Constant, LocalKind, Operand, Place, Projection, Rvalue, TerminatorKind,
};
use cyallo_hir::hir::BinaryOp;

/// One alternative of a pattern: what to test, then what to bind.
#[derive(Clone, Debug, Default)]
struct Candidate {
    tests: Vec<Test>,
    binds: Vec<Bind>,
}

#[derive(Clone, Debug)]
struct Test {
    place: Place,
    kind: TestKind,
    span: Span,
}

#[derive(Clone, Debug)]
enum TestKind {
    /// Its discriminant is this variant's.
    Variant(u32),
    /// It is this `bool`.
    Bool(bool),
    /// It equals this constant.
    Eq(Constant),
    /// It is in this range.
    Range {
        lo: Option<Constant>,
        hi: Option<Constant>,
        inclusive: bool,
    },
}

#[derive(Clone, Debug)]
struct Bind {
    pat: PatId,
    place: Place,
    ty: TyId,
    mode: BindingMode,
    span: Span,
}

/// How many alternatives one pattern's or-patterns may expand into.
const MAX_CANDIDATES: usize = 256;

impl<'a> Builder<'a, '_> {
    fn match_arms(&self, arms: List<MatchArm>) -> &'a [MatchArm] {
        self.cx.hir.list(arms)
    }

    pub(crate) fn match_into(
        &mut self,
        dest: Place,
        scrutinee: ExprId,
        arms: List<MatchArm>,
        span: Span,
    ) {
        let arms = self.match_arms(arms);
        let ty = self.cx.ty(scrutinee);
        // Arms with a guard may not match, so they cover nothing.
        let unguarded: Vec<PatId> = arms
            .iter()
            .filter(|a| a.guard.is_none())
            .map(|a| a.pat)
            .collect();
        let missing = exhaustive::Checker::new(self.cx).missing(&unguarded, ty);
        if !missing.is_empty() {
            let span = self.cx.hir.expr(scrutinee).span;
            self.error(MirError::NonExhaustive {
                file: self.cx.file,
                span,
                missing,
            });
        }
        self.push_scope(false);
        let place = self.as_place_value(scrutinee);
        let join = self.new_block();
        for arm in arms {
            self.push_scope(true);
            let depth = self.scopes.len() - 1;
            self.declare_bindings(arm.pat);
            let matched = self.new_block();
            let failed = self.new_block();
            match arm.guard {
                None => self.match_pattern(arm.pat, place.clone(), ty, matched, failed),
                Some(guard) => {
                    self.match_guarded(arm.pat, place.clone(), ty, guard, matched, failed)
                }
            }
            self.enter(matched);
            self.into(dest.clone(), arm.body);
            self.exit_scope(depth, arm.span);
            self.goto(join, arm.span);
            self.enter(failed);
            self.exit_scope(depth, arm.span);
            if let Some(scope) = self.scopes.pop() {
                self.names.truncate(scope.names);
            }
        }
        // Exhaustive, or reported: no value gets past the last arm.
        self.terminate(TerminatorKind::Unreachable, span);
        self.enter(join);
        self.pop_scope(span);
    }

    /// Declares every local `pat` binds.
    pub(crate) fn declare_bindings(&mut self, pat: PatId) {
        let node = *self.cx.hir.pat(pat);
        match node.kind {
            PatKind::Binding { sub, .. } => {
                if !self.is_path_binding(pat) {
                    self.declare(pat);
                }
                if let Some(sub) = sub {
                    self.declare_bindings(sub);
                }
            }
            PatKind::Paren(inner) => self.declare_bindings(inner),
            PatKind::Range { .. } => {}
            PatKind::Tuple(items)
            | PatKind::Or(items)
            | PatKind::TupleStruct { elems: items, .. } => {
                for p in self.cx.hir.list(items).iter().copied() {
                    self.declare_bindings(p);
                }
            }
            PatKind::Struct { fields, .. } | PatKind::AnonStruct { fields, .. } => {
                for f in self.cx.hir.list(fields).iter().copied() {
                    self.declare_bindings(f.pat);
                }
            }
            PatKind::Error
            | PatKind::Wild
            | PatKind::Rest
            | PatKind::Lit { .. }
            | PatKind::Path(_) => {}
        }
    }

    /// True if a bare name in a pattern names a `const` or variant.
    fn is_path_binding(&self, pat: PatId) -> bool {
        self.cx
            .analysis
            .resolution
            .pats
            .contains_key(&(self.cx.file, pat))
    }

    /// Binds `pat` to the value at `place`, which it must match. With an
    /// `else` block (`let .. else`), a value it doesn't match runs that
    /// block, which diverges; without one, a pattern that can fail is
    /// reported.
    pub(crate) fn irrefutable(
        &mut self,
        pat: PatId,
        place: Place,
        ty: TyId,
        otherwise: Option<ExprId>,
    ) {
        self.declare_bindings(pat);
        let ok = self.new_block();
        let fail = self.new_block();
        self.match_pattern(pat, place, ty, ok, fail);
        self.enter(fail);
        let span = self.cx.hir.pat(pat).span;
        match otherwise {
            Some(block) => {
                let unit = self.temp(self.cx.ty(block), span);
                self.into(Place::local(unit), block);
            }
            None => {
                let missing = exhaustive::Checker::new(self.cx).missing(&[pat], ty);
                if !missing.is_empty() {
                    self.error(MirError::RefutableLet {
                        file: self.cx.file,
                        span,
                        missing,
                    });
                }
            }
        }
        self.terminate(TerminatorKind::Unreachable, span);
        self.enter(ok);
    }

    /// Tests the value at `place` against `pat`: binds and goes to `ok` if
    /// it matches, goes to `fail` if not.
    pub(crate) fn match_pattern(
        &mut self,
        pat: PatId,
        place: Place,
        ty: TyId,
        ok: BlockId,
        fail: BlockId,
    ) {
        let candidates = self.candidates(pat, place, ty);
        let count = candidates.len();
        for (i, candidate) in candidates.into_iter().enumerate() {
            let next = if i + 1 == count {
                fail
            } else {
                self.new_block()
            };
            self.tests(&candidate.tests, next);
            self.bind(&candidate.binds);
            let span = self.cx.hir.pat(pat).span;
            self.goto(ok, span);
            self.enter(next);
        }
        if count == 0 {
            self.goto(fail, self.cx.hir.pat(pat).span);
        }
    }

    /// As [`Self::match_pattern`], with a guard that must hold too.
    fn match_guarded(
        &mut self,
        pat: PatId,
        place: Place,
        ty: TyId,
        guard: ExprId,
        ok: BlockId,
        fail: BlockId,
    ) {
        let candidates = self.candidates(pat, place, ty);
        let count = candidates.len();
        let span = self.cx.hir.expr(guard).span;
        for (i, candidate) in candidates.into_iter().enumerate() {
            let next = if i + 1 == count {
                fail
            } else {
                self.new_block()
            };
            self.tests(&candidate.tests, next);
            // In the guard, each binding reads the matched place, through a
            // reference unless it is `Copy`.
            let mut overrides = Vec::new();
            for bind in &candidate.binds {
                let pat = self.cx.representative(bind.pat);
                let place = if self.cx.types.is_copy(bind.ty)
                    && !matches!(bind.mode, BindingMode::Ref | BindingMode::RefMut)
                {
                    bind.place.clone()
                } else {
                    let temp = self.temp(TyId::NONE, bind.span);
                    self.assign(
                        Place::local(temp),
                        Rvalue::Ref {
                            mutable: false,
                            place: bind.place.clone(),
                        },
                        bind.span,
                    );
                    Place::local(temp).project(Projection::Deref)
                };
                overrides.push((pat, place));
            }
            let saved = std::mem::take(&mut self.guard_places);
            self.guard_places.extend(overrides);
            let holds = self.new_block();
            self.cond(guard, holds, next);
            self.guard_places = saved;
            self.enter(holds);
            self.bind(&candidate.binds);
            self.goto(ok, span);
            self.enter(next);
        }
    }

    /// Runs `tests` in order, each going to `fail` if it fails.
    fn tests(&mut self, tests: &[Test], fail: BlockId) {
        for test in tests {
            let pass = self.new_block();
            let span = test.span;
            match &test.kind {
                TestKind::Bool(value) => {
                    let discr = Operand::Copy(test.place.clone());
                    self.terminate(
                        TerminatorKind::Switch {
                            discr,
                            targets: vec![(u128::from(*value), pass)],
                            otherwise: fail,
                        },
                        span,
                    );
                }
                TestKind::Variant(index) => {
                    let temp = self.new_local(LocalKind::Temp, TyId::NONE, None, span);
                    self.body.locals[temp.index()].copy = true;
                    self.assign(
                        Place::local(temp),
                        Rvalue::Discriminant(test.place.clone()),
                        span,
                    );
                    self.terminate(
                        TerminatorKind::Switch {
                            discr: Operand::Copy(Place::local(temp)),
                            targets: vec![(u128::from(*index), pass)],
                            otherwise: fail,
                        },
                        span,
                    );
                }
                TestKind::Eq(constant) => {
                    self.compare(BinaryOp::Eq, test, constant.clone(), pass, fail);
                }
                TestKind::Range { lo, hi, inclusive } => {
                    let mut next = pass;
                    if hi.is_some() {
                        next = self.new_block();
                    }
                    if let Some(lo) = lo {
                        self.compare(BinaryOp::Ge, test, lo.clone(), next, fail);
                        self.enter(next);
                    }
                    if let Some(hi) = hi {
                        let op = if *inclusive {
                            BinaryOp::Le
                        } else {
                            BinaryOp::Lt
                        };
                        self.compare(op, test, hi.clone(), pass, fail);
                    }
                    if lo.is_none() && hi.is_none() {
                        self.goto(pass, span);
                    }
                }
            }
            self.enter(pass);
        }
    }

    /// `place op constant`, then to `yes` or `no`.
    fn compare(
        &mut self,
        op: BinaryOp,
        test: &Test,
        constant: Constant,
        yes: BlockId,
        no: BlockId,
    ) {
        // A comparison gives a `bool`, which checking has always interned.
        let bool_ty = self
            .cx
            .types
            .table
            .find(&cyallo_air::types::TyKind::Prim(Prim::Bool))
            .unwrap_or(TyId::NONE);
        let temp = self.new_local(LocalKind::Temp, bool_ty, None, test.span);
        self.body.locals[temp.index()].copy = true;
        self.assign(
            Place::local(temp),
            Rvalue::Binary(
                op,
                Operand::Copy(test.place.clone()),
                Operand::Constant(constant),
            ),
            test.span,
        );
        self.terminate(
            TerminatorKind::Switch {
                discr: Operand::Copy(Place::local(temp)),
                targets: vec![(0, no)],
                otherwise: yes,
            },
            test.span,
        );
    }

    fn bind(&mut self, binds: &[Bind]) {
        for bind in binds {
            let local = self.declare(bind.pat);
            let value = match bind.mode {
                BindingMode::Ref => Rvalue::Ref {
                    mutable: false,
                    place: bind.place.clone(),
                },
                BindingMode::RefMut => Rvalue::Ref {
                    mutable: true,
                    place: bind.place.clone(),
                },
                BindingMode::Value | BindingMode::ValueMut => {
                    Rvalue::Use(self.read(bind.place.clone(), bind.ty))
                }
            };
            self.assign(Place::local(local), value, bind.span);
        }
    }

    // ---- Candidates ----

    fn candidates(&self, pat: PatId, place: Place, ty: TyId) -> Vec<Candidate> {
        let mut out = vec![Candidate::default()];
        self.expand(pat, place, ty, &mut out);
        out
    }

    /// The place of a value under any references, which patterns look
    /// through, and its type there.
    fn under_refs(&self, mut place: Place, mut ty: TyId) -> (Place, TyId) {
        while let cyallo_air::types::TyKind::Ref { inner, .. } = self.cx.types.kind(ty) {
            place = place.project(Projection::Deref);
            ty = *inner;
        }
        (place, ty)
    }

    fn expand(&self, pat: PatId, place: Place, ty: TyId, out: &mut Vec<Candidate>) {
        let node = *self.cx.hir.pat(pat);
        let span = node.span;
        match node.kind {
            PatKind::Error | PatKind::Wild | PatKind::Rest => {}
            PatKind::Paren(inner) => self.expand(inner, place, ty, out),
            PatKind::Binding { mode, sub, .. } => {
                if self.is_path_binding(pat) {
                    self.path_test(pat, None, place, ty, span, out);
                    return;
                }
                let bind_ty = match mode {
                    BindingMode::Ref | BindingMode::RefMut => ty,
                    _ => self.cx.local_ty(self.cx.representative(pat)),
                };
                let bind_ty = if bind_ty == TyId::NONE { ty } else { bind_ty };
                // A sub-pattern's tests come first; the binding is made
                // after all of them, as every binding is.
                if let Some(sub) = sub {
                    self.expand(sub, place.clone(), ty, out);
                }
                for c in out.iter_mut() {
                    c.binds.push(Bind {
                        pat,
                        place: place.clone(),
                        ty: bind_ty,
                        mode,
                        span,
                    });
                }
            }
            PatKind::Lit { negative, kind } => {
                let (place, _) = self.under_refs(place, ty);
                let kind = match kind {
                    LitKind::Bool(b) => TestKind::Bool(b),
                    _ => TestKind::Eq(self.literal(span, negative, kind)),
                };
                self.add_test(out, Test { place, kind, span });
            }
            PatKind::Range { kind, start, end } => {
                let (place, _) = self.under_refs(place, ty);
                let lo = start.map(|p| self.endpoint(p));
                let hi = end.map(|p| self.endpoint(p));
                let inclusive = kind != RangeKind::HalfOpen;
                self.add_test(
                    out,
                    Test {
                        place,
                        kind: TestKind::Range { lo, hi, inclusive },
                        span,
                    },
                );
            }
            PatKind::Path(path) => self.path_test(pat, Some(path), place, ty, span, out),
            PatKind::Tuple(items) => {
                let (place, ty) = self.under_refs(place, ty);
                let items = self.cx.hir.list(items);
                self.positional(items, place, ty, out);
            }
            PatKind::TupleStruct { path, elems } => {
                let (place, ty) = self.under_refs(place, ty);
                let Some(index) = variant_index(&self.cx, pat, path, ty) else {
                    return;
                };
                let payload = self.downcast(&place, ty, index, span, out);
                let elems = self.cx.hir.list(elems);
                let payload_ty = self.cx.types.payload(ty, index).unwrap_or(TyId::NONE);
                match elems {
                    [one] if !matches!(self.cx.hir.pat(*one).kind, PatKind::Rest) => {
                        self.expand(*one, payload, payload_ty, out);
                    }
                    many => {
                        let (payload, payload_ty) = self.under_refs(payload, payload_ty);
                        self.positional(many, payload, payload_ty, out);
                    }
                }
            }
            PatKind::Struct { path, fields, .. } => {
                let (place, ty) = self.under_refs(place, ty);
                let fields = self.cx.hir.list(fields);
                let (place, ty) = match variant_index(&self.cx, pat, path, ty) {
                    Some(index) => {
                        let payload = self.downcast(&place, ty, index, span, out);
                        let payload_ty = self.cx.types.payload(ty, index).unwrap_or(TyId::NONE);
                        self.under_refs(payload, payload_ty)
                    }
                    None => (place, ty),
                };
                for f in fields {
                    let fty = self.cx.types.field(ty, f.name.name).unwrap_or(TyId::NONE);
                    self.expand(
                        f.pat,
                        place.project(Projection::Field(f.name.name)),
                        fty,
                        out,
                    );
                }
            }
            PatKind::AnonStruct { fields, .. } => {
                let (place, ty) = self.under_refs(place, ty);
                for f in self.cx.hir.list(fields).iter().copied() {
                    let fty = self.cx.types.field(ty, f.name.name).unwrap_or(TyId::NONE);
                    self.expand(
                        f.pat,
                        place.project(Projection::Field(f.name.name)),
                        fty,
                        out,
                    );
                }
            }
            PatKind::Or(alts) => {
                let before = std::mem::take(out);
                for alt in self.cx.hir.list(alts).iter().copied() {
                    let mut branch = before.clone();
                    self.expand(alt, place.clone(), ty, &mut branch);
                    out.extend(branch);
                    if out.len() >= MAX_CANDIDATES {
                        out.truncate(MAX_CANDIDATES);
                        break;
                    }
                }
            }
        }
    }

    fn add_test(&self, out: &mut [Candidate], test: Test) {
        for c in out.iter_mut() {
            c.tests.push(test.clone());
        }
    }

    /// Tests for the variant `index` and gives the place of its payload.
    fn downcast(
        &self,
        place: &Place,
        ty: TyId,
        index: u32,
        span: Span,
        out: &mut [Candidate],
    ) -> Place {
        let name = self
            .cx
            .types
            .variants(ty)
            .and_then(|v| v.get(index as usize))
            .map(|v| v.0);
        let single = self.cx.types.variants(ty).is_some_and(|v| v.len() == 1);
        if !single {
            self.add_test(
                out,
                Test {
                    place: place.clone(),
                    kind: TestKind::Variant(index),
                    span,
                },
            );
        }
        place.project(Projection::Downcast { index, name })
    }

    /// Elements written with an optional `..`, against a tuple.
    fn positional(&self, items: &[PatId], place: Place, ty: TyId, out: &mut Vec<Candidate>) {
        let len = match self.cx.types.kind(ty) {
            cyallo_air::types::TyKind::Tuple(tys) => tys.len(),
            _ => items.len(),
        };
        let rest = items
            .iter()
            .position(|&p| matches!(self.cx.hir.pat(p).kind, PatKind::Rest));
        for (i, &p) in items.iter().enumerate() {
            let at = match rest {
                Some(r) if i > r => len - (items.len() - i),
                Some(r) if i == r => continue,
                _ => i,
            } as u32;
            let ety = self.cx.types.element(ty, at).unwrap_or(TyId::NONE);
            self.expand(p, place.project(Projection::TupleField(at)), ety, out);
        }
    }

    /// A pattern naming a variant or a `const`.
    fn path_test(
        &self,
        pat: PatId,
        path: Option<PathRef>,
        place: Place,
        ty: TyId,
        span: Span,
        out: &mut [Candidate],
    ) {
        let (place, ty) = self.under_refs(place, ty);
        let res = self
            .cx
            .analysis
            .resolution
            .pats
            .get(&(self.cx.file, pat))
            .copied();
        let index = match path {
            Some(path) => variant_index(&self.cx, pat, path, ty),
            None => match res {
                Some(Res::Variant { index, .. }) => Some(index),
                _ => None,
            },
        };
        if let Some(index) = index {
            self.downcast(&place, ty, index, span, out);
            return;
        }
        let constant = match res {
            Some(Res::Def(def)) => Constant::Const(def),
            _ => Constant::Error,
        };
        self.add_test(
            out,
            Test {
                place,
                kind: TestKind::Eq(constant),
                span,
            },
        );
    }

    fn literal(&self, span: Span, negative: bool, kind: LitKind) -> Constant {
        let text = self.cx.text(span);
        let text = if negative && !text.starts_with('-') {
            format!("-{text}")
        } else {
            text.to_owned()
        };
        Constant::Lit {
            kind,
            text: text.into(),
        }
    }

    /// One end of a range pattern.
    fn endpoint(&self, pat: PatId) -> Constant {
        let node = *self.cx.hir.pat(pat);
        match node.kind {
            PatKind::Lit { negative, kind } => self.literal(node.span, negative, kind),
            _ => match self.cx.analysis.resolution.pats.get(&(self.cx.file, pat)) {
                Some(Res::Def(def)) => Constant::Const(*def),
                _ => Constant::Error,
            },
        }
    }
}
