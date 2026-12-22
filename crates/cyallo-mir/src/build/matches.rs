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
//!
//! Two things keep a `match` from testing what it knows. A value that
//! reaches the last candidate of an exhaustive `match` with no guard on
//! its last arm matches it, so that candidate tests nothing. And a tag
//! tested by more than one candidate is read once, before the arms, when
//! it can be read on every path (no variant's payload is on the way to
//! it) and no guard runs between the tests (a guard could change it).

use crate::mir::MirAlloc;
use crate::mir::collect_in;
use cyallo_air::prim::Prim;
use cyallo_air::res::Res;
use cyallo_air::types::TyId;
use cyallo_hir::hir::{
    BindingMode, ExprKind, List, LitKind, MatchArm, PatKind, PathRef, RangeKind,
};
use cyallo_hir::{ExprId, PatId};
use cyallo_lexer::Span;
use derive_where::derive_where;

use super::Builder;
use super::expr::Access;
use crate::error::MirError;
use crate::exhaustive::{self, variant_index};
use crate::map::map_in;
use crate::mir::{
    BlockId, Constant, LocalId, LocalKind, Operand, Place, Projection, Rvalue, TerminatorKind,
};
use cyallo_hir::hir::BinaryOp;

/// One alternative of a pattern: what to test, then what to bind.
#[derive_where(Clone)]
#[derive_where(Debug, Default)]
struct Candidate<A: MirAlloc> {
    tests: Vec<Test<A>>,
    binds: Vec<Bind<A>>,
}

#[derive_where(Clone)]
#[derive_where(Debug)]
struct Test<A: MirAlloc> {
    place: Place<A>,
    kind: TestKind<A>,
    span: Span,
}

#[derive_where(Clone)]
#[derive_where(Debug)]
enum TestKind<A: MirAlloc> {
    /// Its discriminant is this variant's.
    Variant(u32),
    /// It is this `bool`.
    Bool(bool),
    /// It equals this constant.
    Eq(Constant<A>),
    /// It is in this range.
    Range {
        lo: Option<Constant<A>>,
        hi: Option<Constant<A>>,
        inclusive: bool,
    },
}

#[derive_where(Clone)]
#[derive_where(Debug)]
struct Bind<A: MirAlloc> {
    pat: PatId,
    place: Place<A>,
    ty: TyId,
    mode: BindingMode,
    span: Span,
}

/// How many alternatives one pattern's or-patterns may expand into.
const MAX_CANDIDATES: usize = 256;

impl<'a, A: MirAlloc> Builder<'a, '_, A> {
    fn match_arms(&self, arms: List<MatchArm>) -> &'a [MatchArm] {
        self.cx.hir.list(arms)
    }

    pub(crate) fn match_into(
        &mut self,
        dest: Place<A>,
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
        let exhaustive = missing.is_empty();
        if !exhaustive {
            let span = self.cx.hir.expr(scrutinee).span;
            self.error(MirError::NonExhaustive {
                file: self.cx.file,
                span,
                missing: missing.into_iter().map(Into::into).collect(),
            });
        }
        self.push_scope(false);
        let place = self.as_place_value(scrutinee);
        let mut candidates: Vec<Vec<Candidate<A>>> = arms
            .iter()
            .map(|arm| self.candidates(arm.pat, place.clone(), ty))
            .collect();
        if exhaustive
            && arms.last().is_some_and(|arm| arm.guard.is_none())
            && let Some(last) = candidates.last_mut().and_then(|c| c.last_mut())
        {
            last.tests.clear();
        }
        let tags = if arms.iter().all(|arm| arm.guard.is_none()) {
            self.read_tags(&candidates, span)
        } else {
            Vec::new()
        };
        let outer = std::mem::replace(&mut self.tags, tags);
        let join = self.new_block();
        for (arm, candidates) in arms.iter().zip(candidates) {
            self.push_scope(true);
            let depth = self.scopes.len() - 1;
            self.declare_bindings(arm.pat);
            let matched = self.new_block();
            let failed = self.new_block();
            if arm.guard.is_none() && self.dyn_at(arm.body).is_none() {
                self.give = self
                    .given_back(arm.body)
                    .map(|local| (local, dest.clone(), false));
            }
            match arm.guard {
                None => self.match_candidates(arm.pat, candidates, matched, failed),
                Some(guard) => self.match_guarded(candidates, guard, matched, failed),
            }
            // The arm's body may change what was read, and a `match` in it
            // reads for itself.
            let tags = std::mem::take(&mut self.tags);
            self.enter(matched);
            if !matches!(self.give.take(), Some((_, _, true))) {
                self.into(dest.clone(), arm.body);
            }
            self.exit_scope(depth, arm.span);
            self.goto(join, arm.span);
            self.enter(failed);
            self.exit_scope(depth, arm.span);
            if let Some(scope) = self.scopes.pop() {
                self.names.truncate(scope.names);
            }
            self.tags = tags;
        }
        self.tags = outer;
        // Exhaustive, or reported: no value gets past the last arm.
        self.terminate(TerminatorKind::Unreachable, span);
        self.enter(join);
        self.pop_scope(span);
    }

    /// The local `body` names, if naming one is all it does.
    fn given_back(&mut self, body: ExprId) -> Option<LocalId> {
        match self.cx.hir.expr(body).kind {
            ExprKind::Path(_) | ExprKind::Generated(_) => match self.as_place(body) {
                Access::Place(place) if place.projection.is_empty() => Some(place.local),
                _ => None,
            },
            _ => None,
        }
    }

    /// Reads, into a local each, the tags more than one of `arms`'
    /// candidates test, of places that can be read on every path.
    fn read_tags(&mut self, arms: &[Vec<Candidate<A>>], span: Span) -> Vec<(Place<A>, LocalId)> {
        let mut counts: Vec<(&Place<A>, usize)> = Vec::new();
        let variant_tests = arms
            .iter()
            .flatten()
            .flat_map(|c| &c.tests)
            .filter(|t| matches!(t.kind, TestKind::Variant(_)));
        for test in variant_tests {
            if test
                .place
                .projection
                .iter()
                .any(|p| matches!(p, Projection::Downcast { .. }))
            {
                continue;
            }
            match counts.iter_mut().find(|(p, _)| **p == test.place) {
                Some((_, n)) => *n += 1,
                None => counts.push((&test.place, 1)),
            }
        }
        let shared: Vec<Place<A>> = counts
            .into_iter()
            .filter(|&(_, n)| n > 1)
            .map(|(p, _)| p.clone())
            .collect();
        shared
            .into_iter()
            .map(|place| {
                let tag = self.tag_local(span);
                self.assign(self.place(tag), Rvalue::Discriminant(place.clone()), span);
                (place, tag)
            })
            .collect()
    }

    /// A local to hold a tag.
    fn tag_local(&mut self, span: Span) -> LocalId {
        let tag = self.new_local(LocalKind::Tag, TyId::NONE, None, span);
        self.body.locals[tag.index()].copy = true;
        tag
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
        place: Place<A>,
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
                let unit = self.discard(self.cx.ty(block), span);
                self.into(self.place(unit), block);
            }
            None => {
                let missing = exhaustive::Checker::new(self.cx).missing(&[pat], ty);
                if !missing.is_empty() {
                    self.error(MirError::RefutableLet {
                        file: self.cx.file,
                        span,
                        missing: missing.into_iter().map(Into::into).collect(),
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
        place: Place<A>,
        ty: TyId,
        ok: BlockId,
        fail: BlockId,
    ) {
        let candidates = self.candidates(pat, place, ty);
        self.match_candidates(pat, candidates, ok, fail);
    }

    /// As [`Self::match_pattern`], with `pat`'s candidates made.
    fn match_candidates(
        &mut self,
        pat: PatId,
        candidates: Vec<Candidate<A>>,
        ok: BlockId,
        fail: BlockId,
    ) {
        let count = candidates.len();
        let span = self.cx.hir.pat(pat).span;
        for (i, candidate) in candidates.into_iter().enumerate() {
            let next = if i + 1 == count {
                fail
            } else {
                self.new_block()
            };
            self.tests(&candidate.tests, next);
            self.bind(&candidate.binds);
            self.goto(ok, span);
            self.enter(next);
        }
        if count == 0 {
            self.goto(fail, span);
        }
    }

    /// As [`Self::match_candidates`], with a guard that must hold too.
    fn match_guarded(
        &mut self,
        candidates: Vec<Candidate<A>>,
        guard: ExprId,
        ok: BlockId,
        fail: BlockId,
    ) {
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
                    let referent = self.place_ty(&bind.place);
                    let temp = self.borrow_temp(false, referent, bind.span);
                    self.assign(
                        self.place(temp),
                        Rvalue::Ref {
                            mutable: false,
                            place: bind.place.clone(),
                            two_phase: false,
                        },
                        bind.span,
                    );
                    self.place(temp).project(Projection::Deref)
                };
                overrides.push((pat, place));
            }
            let saved = std::mem::replace(&mut self.guard_places, map_in(self.alloc.clone()));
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
    fn tests(&mut self, tests: &[Test<A>], fail: BlockId) {
        for test in tests {
            let pass = self.new_block();
            let span = test.span;
            match &test.kind {
                TestKind::Bool(value) => {
                    let discr = Operand::Copy(test.place.clone());
                    self.terminate(
                        TerminatorKind::Switch {
                            discr,
                            targets: collect_in([(u128::from(*value), pass)], self.alloc.clone()),
                            otherwise: fail,
                        },
                        span,
                    );
                }
                TestKind::Variant(index) => {
                    let read = self.tags.iter().find(|(p, _)| *p == test.place);
                    let temp = match read {
                        Some(&(_, tag)) => tag,
                        None => {
                            let temp = self.tag_local(span);
                            self.assign(
                                self.place(temp),
                                Rvalue::Discriminant(test.place.clone()),
                                span,
                            );
                            temp
                        }
                    };
                    self.terminate(
                        TerminatorKind::Switch {
                            discr: Operand::Copy(self.place(temp)),
                            targets: collect_in([(u128::from(*index), pass)], self.alloc.clone()),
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
        test: &Test<A>,
        constant: Constant<A>,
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
            self.place(temp),
            Rvalue::Binary(
                op,
                Operand::Copy(test.place.clone()),
                Operand::Constant(constant),
            ),
            test.span,
        );
        self.terminate(
            TerminatorKind::Switch {
                discr: Operand::Copy(self.place(temp)),
                targets: collect_in([(0, no)], self.alloc.clone()),
                otherwise: yes,
            },
            test.span,
        );
    }

    fn bind(&mut self, binds: &[Bind<A>]) {
        for bind in binds {
            let local = self.declare(bind.pat);
            let value = match bind.mode {
                BindingMode::Ref => Rvalue::Ref {
                    mutable: false,
                    place: bind.place.clone(),
                    two_phase: false,
                },
                BindingMode::RefMut => Rvalue::Ref {
                    mutable: true,
                    place: bind.place.clone(),
                    two_phase: false,
                },
                BindingMode::Value | BindingMode::ValueMut => {
                    Rvalue::Use(self.read(bind.place.clone(), bind.ty))
                }
            };
            let by_value = matches!(bind.mode, BindingMode::Value | BindingMode::ValueMut);
            let place = match &mut self.give {
                Some((given, dest, done)) if *given == local && by_value => {
                    *done = true;
                    dest.clone()
                }
                _ => self.place(local),
            };
            self.assign(place, value, bind.span);
        }
    }

    // ---- Candidates ----

    fn candidates(&self, pat: PatId, place: Place<A>, ty: TyId) -> Vec<Candidate<A>> {
        let mut out = vec![Candidate::default()];
        self.expand(pat, place, ty, &mut out);
        out
    }

    /// The place of a value under any references, which patterns look
    /// through, and its type there.
    fn under_refs(&self, mut place: Place<A>, mut ty: TyId) -> (Place<A>, TyId) {
        while let cyallo_air::types::TyKind::Ref { inner, .. } = self.cx.types.kind(ty) {
            place = place.project(Projection::Deref);
            ty = *inner;
        }
        (place, ty)
    }

    fn expand(&self, pat: PatId, place: Place<A>, ty: TyId, out: &mut Vec<Candidate<A>>) {
        let node = *self.cx.hir.pat(pat);
        let span = node.span;
        match node.kind {
            PatKind::Error | PatKind::Wild | PatKind::Rest => {}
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
            PatKind::Lit {
                negative,
                kind,
                lit,
            } => {
                let (place, _) = self.under_refs(place, ty);
                let kind = match kind {
                    LitKind::Bool(b) => TestKind::Bool(b),
                    _ => TestKind::Eq(self.literal(lit, negative, kind)),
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

    fn add_test(&self, out: &mut [Candidate<A>], test: Test<A>) {
        for c in out.iter_mut() {
            c.tests.push(test.clone());
        }
    }

    /// Tests for the variant `index` and gives the place of its payload.
    fn downcast(
        &self,
        place: &Place<A>,
        ty: TyId,
        index: u32,
        span: Span,
        out: &mut [Candidate<A>],
    ) -> Place<A> {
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
    fn positional(&self, items: &[PatId], place: Place<A>, ty: TyId, out: &mut Vec<Candidate<A>>) {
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
        place: Place<A>,
        ty: TyId,
        span: Span,
        out: &mut [Candidate<A>],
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

    fn literal(&self, span: Span, negative: bool, kind: LitKind) -> Constant<A> {
        let text = self.cx.text(span);
        let text = if negative {
            format!("-{text}")
        } else {
            text.to_owned()
        };
        Constant::Lit {
            kind,
            text: text.into(),
            ty: TyId::NONE,
        }
    }

    /// One end of a range pattern.
    fn endpoint(&self, pat: PatId) -> Constant<A> {
        let node = *self.cx.hir.pat(pat);
        match node.kind {
            PatKind::Lit {
                negative,
                kind,
                lit,
            } => self.literal(lit, negative, kind),
            _ => match self.cx.analysis.resolution.pats.get(&(self.cx.file, pat)) {
                Some(Res::Def(def)) => Constant::Const(*def),
                _ => Constant::Error,
            },
        }
    }
}
