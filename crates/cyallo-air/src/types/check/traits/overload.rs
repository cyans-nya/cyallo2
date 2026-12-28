//! Choosing among several `impl`s that give one thing (Q51): those of one
//! trait taking different arguments, as `From(i32)` and `From(u8)`, or a
//! literal receiver that several types' `impl`s could take.
//!
//! The arguments that tell the candidates apart are typed first, with
//! nothing expected of them, and the candidates they fit are kept; then
//! those whose result fits what is expected; then those a literal fits as
//! its default type. Several left is an ambiguity.

use super::{Checker, DefId, ExprId, Found, Inst, Prim, TyId, TyKind, VarKind};
use crate::error::AirError;
use crate::types::check::call::Args;

/// One `impl`, or bound, that could give the member looked for.
#[derive(Clone, Copy, Debug)]
pub(in crate::types::check) enum Candidate {
    /// A member of the `impl` at `index`, or the trait's default for it.
    Impl { index: usize, member: DefId },
    /// A member of a trait a bound, or a `dyn` type, names as `written`.
    Bound {
        written: TyId,
        trait_def: DefId,
        member: DefId,
    },
    /// `From::from` by the built-in rule, from each type a ranged integer
    /// makes `as` widen (Q61.4). Comes after the `impl`s.
    Widens { trait_def: DefId, member: DefId },
}

impl Candidate {
    /// The routine it gives.
    fn member(self) -> DefId {
        match self {
            Self::Impl { member, .. }
            | Self::Bound { member, .. }
            | Self::Widens { member, .. } => member,
        }
    }
}

/// What looking a member up found.
pub(in crate::types::check) enum Lookup {
    /// The one there is.
    One(Found),
    /// Two or more of one trait, for the arguments to choose among.
    Several(Vec<Candidate>),
}

impl Lookup {
    /// The routine found, or the first of several: they are members of one
    /// trait, alike in how they take `self`.
    pub(in crate::types::check) fn member(&self) -> Option<DefId> {
        match self {
            Self::One(found) => Some(found.def),
            Self::Several(candidates) => candidates.first().map(|c| c.member()),
        }
    }
}

/// The `impl`s of one trait for one type.
pub(in crate::types::check) enum ImplFor {
    /// None matches, or the type isn't known well enough to ask.
    None,
    /// The one, with what its generic parameters are.
    One(usize, Inst),
    /// Several match, for what isn't known yet to choose among.
    Several(Vec<usize>),
}

/// A call's arguments, each with its type if it was typed to choose by.
pub(in crate::types::check) type Choosing = Vec<(ExprId, Option<TyId>)>;

impl Checker<'_, '_, '_> {
    /// `candidate` for a value of type `ty`, keeping what matching them
    /// says of a variable.
    pub(in crate::types::check) fn found(
        &mut self,
        candidate: Candidate,
        ty: TyId,
    ) -> Option<Found> {
        match candidate {
            Candidate::Impl { index, member } => {
                let entry = self.b.impls.all[index].clone();
                let mut inst = Inst {
                    impl_index: Some(index),
                    trait_def: entry.trait_def,
                    ..Inst::default()
                };
                if !self.probe(|c| c.match_impl(&entry, ty, None, &mut inst, 0)) {
                    return None;
                }
                inst.self_ty = Some(ty);
                if let Some(written) = entry.trait_ty
                    && let Some(t) = entry.trait_def
                {
                    self.bind_trait_args(written, t, &mut inst);
                }
                Some(Found { def: member, inst })
            }
            Candidate::Bound {
                written,
                trait_def,
                member,
            } => {
                let mut inst = Inst {
                    self_ty: Some(ty),
                    trait_def: Some(trait_def),
                    ..Inst::default()
                };
                self.bind_trait_args(written, trait_def, &mut inst);
                Some(Found { def: member, inst })
            }
            Candidate::Widens { trait_def, member } => {
                let source = self.fresh(VarKind::Any);
                let mut inst = Inst {
                    self_ty: Some(ty),
                    trait_def: Some(trait_def),
                    ..Inst::default()
                };
                inst.const_params.insert((trait_def, 0), source);
                Some(Found { def: member, inst })
            }
        }
    }

    /// Chooses among `candidates` for a call at `at` on `ty` with `args`,
    /// expecting `expected`, and gives the arguments with the types found
    /// for those that told them apart.
    pub(in crate::types::check) fn choose(
        &mut self,
        at: ExprId,
        candidates: &[Candidate],
        ty: TyId,
        args: Args<'_>,
        expected: Option<TyId>,
    ) -> (Option<Found>, Choosing) {
        let differ = self.differing(candidates, ty, args.len());
        let typed: Choosing = (0..args.len())
            .map(|i| {
                let known = match args {
                    Args::Written(written) if differ[i] => Some(self.expr(written[i], None)),
                    Args::Written(_) => None,
                    Args::Typed(typed) => Some(typed[i].1),
                    Args::Mixed(typed) => typed[i].1,
                };
                (args.expr(i), known)
            })
            .collect();
        let mut fits: Vec<Candidate> = candidates
            .iter()
            .copied()
            .filter(|&c| self.fits(c, ty, (&typed, &differ), None, false))
            .collect();
        for (expected, defaulted) in [(expected, false), (expected, true)] {
            if fits.len() < 2 {
                break;
            }
            let narrowed: Vec<Candidate> = fits
                .iter()
                .copied()
                .filter(|&c| self.fits(c, ty, (&typed, &differ), expected, defaulted))
                .collect();
            if !narrowed.is_empty() {
                fits = narrowed;
            }
        }
        let reported = typed
            .iter()
            .any(|&(_, t)| t.is_some_and(|t| self.holds_problem(t)));
        if fits.len() > 1 && !reported {
            let impls = fits
                .iter()
                .filter_map(|&c| match c {
                    Candidate::Impl { index, .. } => self.written_impl(index),
                    Candidate::Bound { written, .. } => Some((written, ty)),
                    Candidate::Widens { .. } => None,
                })
                .collect();
            self.b.errors.push(AirError::AmbiguousImpl {
                file: self.file,
                span: self.span(at),
                impls,
            });
        }
        // None fitting: checking against the first says why.
        let chosen = fits.first().or(candidates.first()).copied();
        (chosen.and_then(|c| self.found(c, ty)), typed)
    }

    /// Which of the `count` arguments the candidates take differently.
    fn differing(&mut self, candidates: &[Candidate], ty: TyId, count: usize) -> Vec<bool> {
        // The built-in `From` takes any type, so its one argument always
        // tells it from the others.
        let widens = candidates
            .iter()
            .any(|c| matches!(c, Candidate::Widens { .. }));
        let mut differ = vec![widens; count];
        // Nothing the probe binds is kept.
        self.probe(|c| {
            let params: Vec<Vec<TyId>> = candidates
                .iter()
                .filter_map(|&candidate| {
                    let found = c.found(candidate, ty)?;
                    Some(c.found_signature(&found, None, &[])?.1)
                })
                .collect();
            if let Some((first, rest)) = params.split_first() {
                for other in rest {
                    for (i, differ) in differ.iter_mut().enumerate() {
                        let (Some(&a), Some(&b)) = (first.get(i), other.get(i)) else {
                            continue;
                        };
                        let mut same = false;
                        c.probe(|c| {
                            same = c.unify(a, b);
                            false
                        });
                        *differ |= !same;
                    }
                }
            }
            false
        });
        differ
    }

    /// True if `candidate` takes the arguments typed, gives what is
    /// `expected`, and, with `defaulted`, does so for a literal taken as
    /// its default type.
    fn fits(
        &mut self,
        candidate: Candidate,
        ty: TyId,
        (typed, differ): (&[(ExprId, Option<TyId>)], &[bool]),
        expected: Option<TyId>,
        defaulted: bool,
    ) -> bool {
        let mut fits = false;
        // Nothing the probe binds is kept.
        self.probe(|c| {
            let Some(found) = c.found(candidate, ty) else {
                return false;
            };
            let Some((_, params, ret)) = c.found_signature(&found, None, &[]) else {
                return false;
            };
            fits = params.len() == typed.len()
                && typed
                    .iter()
                    .zip(differ)
                    .zip(&params)
                    .all(|((&(_, found), &differ), &param)| match found {
                        Some(found) if differ => {
                            (!defaulted || c.take_default(found)) && c.coerces(found, param)
                        }
                        _ => true,
                    })
                && expected.is_none_or(|e| c.coerces(ret, e))
                && c.widens_source(candidate, ty, &found.inst)
                // What the arguments and the result fixed may leave a
                // bound of a blanket `impl` unmet.
                && found.inst.impl_index.is_none_or(|i| {
                    let def = c.b.impls.all[i].def;
                    c.bounds_hold(def, &found.inst, 0)
                });
            false
        });
        fits
    }

    /// True unless `candidate` is the built-in `From` and the source type
    /// `inst` found for it isn't one that widens to `ty`.
    fn widens_source(&mut self, candidate: Candidate, ty: TyId, inst: &Inst) -> bool {
        let Candidate::Widens { trait_def, .. } = candidate else {
            return true;
        };
        let Some(&source) = inst.const_params.get(&(trait_def, 0)) else {
            return false;
        };
        self.ranged_widens(source, ty)
    }

    /// The type a number literal nothing has fixed takes by default.
    pub(in crate::types::check) fn literal_default(&mut self, ty: TyId) -> Option<Prim> {
        let ty = self.shallow(ty);
        let TyKind::Var(id) = self.kind(ty) else {
            return None;
        };
        match self.var(id).map(|i| self.vars[i].kind) {
            Some(VarKind::Int) => Some(Prim::I64),
            Some(VarKind::Float) => Some(Prim::F64),
            _ => None,
        }
    }

    /// Makes `ty`, if it is a literal's, its default type.
    fn take_default(&mut self, ty: TyId) -> bool {
        match self.literal_default(ty) {
            Some(prim) => {
                let prim = self.prim(prim);
                self.unify(ty, prim)
            }
            None => true,
        }
    }

    /// The trait and self type of the `impl` at `index`, as written.
    fn written_impl(&self, index: usize) -> Option<(TyId, TyId)> {
        let entry = &self.b.impls.all[index];
        entry.trait_ty.map(|t| (t, entry.self_ty))
    }

    /// The `impl` of `trait_def` for `ty` whose trait is the one `asked`
    /// for. A literal receiver takes the `impl`s of every type it could be.
    pub(in crate::types::check) fn impl_for(
        &mut self,
        ty: TyId,
        trait_def: DefId,
        asked: &Inst,
    ) -> ImplFor {
        let literal = self.literal_default(ty);
        match self.kind(ty) {
            TyKind::Unknown | TyKind::Error => return ImplFor::None,
            TyKind::Var(_) if literal.is_none() => return ImplFor::None,
            _ => {}
        }
        // A number's built-in operators ask for no `impl`.
        if literal.is_some_and(|p| self.builtin(trait_def, p)) {
            return ImplFor::None;
        }
        let want = self.trait_as_asked(trait_def, asked);
        let mut indices: Vec<usize> = if literal.is_some() {
            (0..self.b.impls.all.len()).collect()
        } else {
            self.candidates(ty).iter().collect()
        };
        indices.retain(|&i| self.b.impls.all[i].trait_def == Some(trait_def));
        if indices.len() > 1 {
            indices.retain(|&i| self.would_match(i, ty, want, &[]));
        }
        if indices.len() > 1 {
            // What a literal fixes: the receiver and the trait's arguments.
            let literals: Vec<TyId> = std::iter::once(ty)
                .chain(asked.const_params.values().copied())
                .filter(|&t| self.literal_default(t).is_some())
                .collect();
            if !literals.is_empty() {
                let narrowed: Vec<usize> = indices
                    .iter()
                    .copied()
                    .filter(|&i| self.would_match(i, ty, want, &literals))
                    .collect();
                if narrowed.len() == 1 {
                    indices = narrowed;
                }
            }
        }
        match indices[..] {
            [] => ImplFor::None,
            [index] => {
                let entry = self.b.impls.all[index].clone();
                let mut inst = Inst {
                    impl_index: Some(index),
                    ..Inst::default()
                };
                if !self.probe(|c| c.match_impl(&entry, ty, want, &mut inst, 0)) {
                    return ImplFor::None;
                }
                inst.self_ty = Some(ty);
                ImplFor::One(index, inst)
            }
            _ => ImplFor::Several(indices),
        }
    }

    /// True if the `impl` at `index` matches `ty` and `want` once each of
    /// `defaulted` is its default type. Nothing stays bound.
    fn would_match(
        &mut self,
        index: usize,
        ty: TyId,
        want: Option<TyId>,
        defaulted: &[TyId],
    ) -> bool {
        let entry = self.b.impls.all[index].clone();
        let mut matched = false;
        self.probe(|c| {
            matched = defaulted.iter().all(|&t| c.take_default(t))
                && c.match_impl(&entry, ty, want, &mut Inst::default(), 0);
            false
        });
        matched
    }

    /// Reports, at `span`, that each of the `impl`s at `indices` fits.
    pub(in crate::types::check) fn report_ambiguous_impls(
        &mut self,
        span: crate::types::Span,
        indices: &[usize],
    ) {
        let impls = indices
            .iter()
            .filter_map(|&i| self.written_impl(i))
            .collect();
        self.b.errors.push(AirError::AmbiguousImpl {
            file: self.file,
            span,
            impls,
        });
    }
}
