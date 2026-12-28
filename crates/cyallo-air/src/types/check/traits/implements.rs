//! Whether a type implements a trait: candidate `impl`s, bounds and built-in
//! rules.

use cyallo_hir::LangDecl;
use std::rc::Rc;
use std::sync::Arc;

use super::{
    Candidates, Checker, DefId, ImplEntry, Inst, ItemKind, MAX_GOAL_DEPTH, Prim, PrimClass,
    Selected, TyArg, TyId, TyKind, head,
};
use crate::types::ranged::Converts;

impl Checker<'_, '_, '_> {
    /// The `impl`s that might be for `ty`: those with its head, then the
    /// blanket ones.
    pub(super) fn candidates(&mut self, ty: TyId) -> Candidates {
        let kind = self.kind(ty);
        Candidates {
            head: head(&kind).and_then(|h| self.b.impls.by_head.get(&h).cloned()),
            blanket: self.b.impls.blanket.clone(),
        }
    }

    /// Unifies `entry`'s self type with `ty`, and its trait with `wanted`
    /// when the trait's arguments are known, with fresh variables for its
    /// generic parameters in `inst`, then checks their bounds. The bounds
    /// come last: one may ask about a parameter only the trait names, as
    /// `E` in `impl[E, F: From(E)] G(E) for W(F)`.
    pub(super) fn match_impl(
        &mut self,
        entry: &ImplEntry,
        ty: TyId,
        wanted: Option<TyId>,
        inst: &mut Inst,
        depth: u32,
    ) -> bool {
        self.fresh_generics(entry.def, inst);
        let self_ty = self.inst(entry.self_ty, inst);
        if !self.unify(self_ty, ty) {
            return false;
        }
        if let (Some(written), Some(wanted)) = (entry.trait_ty, wanted) {
            let mine = self.inst(written, inst);
            if !self.unify(mine, wanted) {
                return false;
            }
        }
        self.bounds_hold(entry.def, inst, depth)
    }

    /// The `impl`s that met the bounds of the generic parameters of the
    /// `impl` `def`, matched with `inst`.
    pub(in crate::types::check) fn chosen_for(
        &mut self,
        def: DefId,
        inst: &Inst,
        depth: u32,
    ) -> Vec<crate::types::Chosen> {
        let mut out = Vec::new();
        let hir = &self.b.program.file(def.file).hir;
        let ItemKind::Impl { generics, .. } = hir.item(def.item).kind else {
            return out;
        };
        let params = hir.list(generics);
        for (i, p) in params.iter().enumerate() {
            let cyallo_hir::hir::GenericParamKind::Type {
                bound: Some(bound), ..
            } = p.kind
            else {
                continue;
            };
            let index = crate::program::to_index(i);
            let Some(&var) = inst.params.get(&(def, index)) else {
                continue;
            };
            // With what matching inferred put in, as `From(&i64)` for
            // `From(S)`.
            let bound = self.b.ty(def.file, bound);
            let bound = self.inst(bound, inst);
            let bound = self.resolve(bound);
            let wanted = self.bound_traits(bound);
            // The bound's traits, then the supertraits of each.
            for &trait_ty in wanted.iter() {
                self.choose_for(var, trait_ty, index, depth, &mut out);
            }
            for &t in wanted.iter() {
                for &trait_ty in self.b.supertraits(t).iter() {
                    self.choose_for(var, trait_ty, index, depth, &mut out);
                }
            }
        }
        out
    }

    /// Reports, at `at`, each bound of the `impl` `def`'s own generic
    /// parameters, with `inst` put in, that the type inferred for it
    /// doesn't meet. Checked once inference is done: a parameter only the
    /// trait's arguments name, as `U` in `impl[T, U: From(T)] Into(U) for
    /// T`, is known only then, so `let b: bool = 5u8.into();` is reported
    /// here, since `bool` has no `From(u8)`.
    pub(in crate::types::check) fn report_unmet_impl_bounds(
        &mut self,
        at: cyallo_hir::ExprId,
        def: DefId,
        inst: &Inst,
    ) {
        let hir = &self.b.program.file(def.file).hir;
        let ItemKind::Impl { generics, .. } = hir.item(def.item).kind else {
            return;
        };
        let params = hir.list(generics);
        for (i, p) in params.iter().enumerate() {
            let cyallo_hir::hir::GenericParamKind::Type {
                bound: Some(bound),
                name,
                ..
            } = p.kind
            else {
                continue;
            };
            let Some(&var) = inst.params.get(&(def, crate::program::to_index(i))) else {
                continue;
            };
            let ty = self.defaulted(var);
            // Not inferred: its own check reports it.
            if !matches!(self.known(ty), crate::types::check::known::Known::Is(_))
                || matches!(self.kind(ty), TyKind::Var(_))
            {
                continue;
            }
            let bound = self.b.ty(def.file, bound);
            let bound = self.inst(bound, inst);
            let unmet = self.unmet_constraint(ty, bound);
            let bound = self.resolve(bound);
            let traits = self.bound_traits(bound);
            for trait_ty in traits.iter().copied().chain(unmet) {
                if Some(trait_ty) != unmet && self.implementing(ty, trait_ty, 0).is_some() {
                    continue;
                }
                let shown = self.resolve(ty);
                if self.has_error(shown) {
                    continue;
                }
                let span = self.span(at);
                self.b.errors.push(crate::error::AirError::BoundNotMet {
                    file: self.file,
                    span,
                    ty: shown,
                    bound: trait_ty,
                    param: name.name,
                });
            }
        }
    }

    /// The `impl` that meets the trait `trait_ty` for the parameter
    /// `index`, bound to `var`, if one does.
    fn choose_for(
        &mut self,
        var: TyId,
        trait_ty: TyId,
        index: u32,
        depth: u32,
        out: &mut impl Extend<crate::types::Chosen>,
    ) {
        if let Some(Some((impl_def, nested))) = self.implementing(var, trait_ty, depth + 1) {
            out.extend([crate::types::Chosen {
                of: crate::types::ChosenFor::Param(index),
                impl_def,
                nested,
            }]);
        }
    }

    /// True if every generic parameter of `def` meets its trait bounds.
    pub(super) fn bounds_hold(&mut self, def: DefId, inst: &Inst, depth: u32) -> bool {
        if depth >= MAX_GOAL_DEPTH {
            self.b.goal_cuts += 1;
            return false;
        }
        let hir = &self.b.program.file(def.file).hir;
        let generics = match hir.item(def.item).kind {
            ItemKind::Impl { generics, .. } => generics,
            _ => return true,
        };
        let params = hir.list(generics);
        for (i, p) in params.iter().enumerate() {
            let cyallo_hir::hir::GenericParamKind::Type {
                bound: Some(bound), ..
            } = p.kind
            else {
                continue;
            };
            let Some(&var) = inst.params.get(&(def, crate::program::to_index(i))) else {
                continue;
            };
            // The bound with what is matched put in: `From(T)` asks about
            // the type matched for `T`.
            let bound = self.b.ty(def.file, bound);
            let bound = self.inst(bound, inst);
            if self.unmet_constraint(var, bound).is_some() {
                return false;
            }
            for &trait_ty in self.bound_traits(bound).iter() {
                let t = self.defaulted(var);
                // A variable not yet known meets any bound for now:
                // `check_bounds` asks again once inference is over.
                if matches!(self.kind(t), TyKind::Var(_)) {
                    continue;
                }
                if !self.implements(t, trait_ty, depth + 1) {
                    return false;
                }
            }
        }
        true
    }

    /// The first constraint of `bound` that `ty` doesn't meet, as the
    /// bound that fixes it, `It[Item = i64]`. What the constraint names
    /// and checking hasn't bound yet, as `T` in `Item = T`, is bound.
    pub(in crate::types::check) fn unmet_constraint(
        &mut self,
        ty: TyId,
        bound: TyId,
    ) -> Option<TyId> {
        let constraints = self.b.constraints(bound);
        for c in constraints.iter() {
            let inst = Inst {
                self_ty: Some(ty),
                ..Inst::default()
            };
            let want = self.inst(c.ty, &inst);
            let trait_def = self.trait_def_of(c.trait_ty);
            let base = self.shallow(ty);
            // Not inferred: its own check reports it.
            if matches!(self.kind(base), TyKind::Var(_)) {
                continue;
            }
            let have = self
                .project(base, c.name, trait_def)
                .unwrap_or_else(|| self.intern(TyKind::Projection { base, name: c.name }));
            if !self.unify(have, want) {
                let want = self.resolve(want);
                return Some(self.intern(TyKind::Constrained {
                    base: c.trait_ty,
                    constraints: Arc::from([(c.name, want)]),
                }));
            }
        }
        None
    }

    /// The traits a bound names: `A + B`, or one, with any constraints
    /// dropped. Worked out once per bound; a bound not known yet, a
    /// variable, is worked out each time.
    pub(in crate::types::check) fn bound_traits(&mut self, bound: TyId) -> Rc<[TyId]> {
        if let Some(known) = self.b.bound_traits.get(&bound) {
            return known.clone();
        }
        let mut out = Vec::new();
        self.b.table.bound_traits(bound, &mut out);
        let list: Rc<[TyId]> = out.into();
        if !matches!(self.kind(bound), TyKind::Var(_)) {
            self.b.bound_traits.insert(bound, list.clone());
        }
        list
    }

    /// The trait's item a trait type names.
    pub(in crate::types::check) fn trait_def_of(&mut self, trait_ty: TyId) -> Option<DefId> {
        match self.kind(trait_ty) {
            TyKind::Named(d) | TyKind::Apply { def: d, .. } => Some(d),
            TyKind::Constrained { base, .. } => self.trait_def_of(base),
            _ => None,
        }
    }

    /// True if `ty` implements the trait `trait_ty`: by an `impl`, by a
    /// bound of a generic parameter, or by the built-in rules for primitive
    /// types.
    pub(in crate::types::check) fn implements(
        &mut self,
        ty: TyId,
        trait_ty: TyId,
        depth: u32,
    ) -> bool {
        self.implementing(ty, trait_ty, depth).is_some()
    }

    /// How `ty` implements the trait `trait_ty`: `Some(Some(impl))` by an
    /// `impl` item, with the `impl`s that met its own bounds, `Some(None)`
    /// otherwise (a bound, a built-in rule, a type not known), and `None`
    /// if it doesn't.
    pub(in crate::types::check) fn implementing(
        &mut self,
        ty: TyId,
        trait_ty: TyId,
        depth: u32,
    ) -> Selected {
        let Some(trait_def) = self.trait_def_of(trait_ty) else {
            return Some(None);
        };
        if let Some(m) = self.marker_of(trait_def) {
            return self.has_marker(ty, m).then_some(None);
        }
        let ty = self.shallow(ty);
        if self.ranged_from(ty, trait_def, trait_ty) {
            return Some(None);
        }
        match self.kind(ty) {
            // A primitive has the built-in rules, and the `impl`s written
            // for it, as `impl Num for f64`.
            TyKind::Prim(p) if self.builtin(trait_def, p) => return Some(None),
            TyKind::Ranged(_) if self.b.table.ranged_impls.contains(&trait_def) => {
                return Some(None);
            }
            TyKind::Param { def, index } => {
                return self
                    .bounds_of(def, index)
                    .into_iter()
                    .any(|b| self.bound_offers(b, trait_ty))
                    .then_some(None);
            }
            // A `dyn` type implements the traits it names (and theirs).
            TyKind::Dyn(bounds, _) if bounds.iter().any(|&b| self.bound_offers(b, trait_ty)) => {
                return Some(None);
            }
            // So does `Self` in a trait's default method.
            TyKind::SelfTy(_)
                if let Some(own) = self.trait_def
                    && {
                        let own = self.intern(TyKind::Named(own));
                        self.bound_offers(own, trait_ty)
                    } =>
            {
                return Some(None);
            }
            TyKind::Var(_) | TyKind::Unknown | TyKind::Error => return Some(None),
            _ => {}
        }
        let key = (ty, trait_ty);
        let ground = !self.b.table.has_var(ty) && !self.b.table.has_var(trait_ty);
        if ground && let Some(known) = self.b.goal_cache.get(&key) {
            return known.clone();
        }
        // A goal that needs itself is not proved by itself.
        if self.goals.contains(&(ty, trait_def)) {
            self.b.goal_cuts += 1;
            return None;
        }
        let cuts = self.b.goal_cuts;
        self.goals.push((ty, trait_def));
        let found = self.select_impl(ty, trait_def, trait_ty, depth);
        self.goals.pop();
        if ground && self.b.goal_cuts == cuts {
            self.b.goal_cache.insert(key, found.clone());
        }
        found
    }

    /// The `impl` of `trait_def` for `ty` (see [`Self::implementing`]).
    fn select_impl(&mut self, ty: TyId, trait_def: DefId, trait_ty: TyId, depth: u32) -> Selected {
        for index in self.candidates(ty).iter() {
            let entry = self.b.impls.all[index].clone();
            if entry.trait_def != Some(trait_def) {
                continue;
            }
            let mut inst = Inst::default();
            let found = self.probe(|c| c.match_impl(&entry, ty, Some(trait_ty), &mut inst, depth));
            if found {
                let nested = self.chosen_for(entry.def, &inst, depth);
                return Some(Some((entry.def, nested)));
            }
        }
        None
    }

    /// True if the bound `bound` is the trait `want`, or requires it,
    /// through supertraits of any depth.
    pub(in crate::types::check) fn trait_includes(&mut self, bound: TyId, want: DefId) -> bool {
        for &t in self.bound_traits(bound).iter() {
            if self.trait_def_of(t) == Some(want) {
                return true;
            }
            if self
                .b
                .supertraits(t)
                .iter()
                .any(|&s| self.trait_def_of(s) == Some(want))
            {
                return true;
            }
        }
        false
    }

    /// True if the bound `bound` gives the trait `wanted`, itself or as a
    /// supertrait, and for the same arguments where `wanted` has some.
    fn bound_offers(&mut self, bound: TyId, wanted: TyId) -> bool {
        let wanted = self.unconstrained(wanted);
        let Some(want) = self.trait_def_of(wanted) else {
            return false;
        };
        for &t in self.bound_traits(bound).iter() {
            let supers = self.b.supertraits(t);
            for offered in std::iter::once(t).chain(supers.iter().copied()) {
                if self.trait_def_of(offered) != Some(want) {
                    continue;
                }
                let offered = self.unconstrained(offered);
                let applied = |c: &Self, ty| matches!(c.b.table.kind(ty), TyKind::Apply { .. });
                // A trait named alone asks for any arguments.
                if !applied(self, wanted) {
                    return true;
                }
                if self.probe(|c| c.unify(offered, wanted)) {
                    // Keeps what matching them says of a variable.
                    return self.unify(offered, wanted);
                }
            }
        }
        false
    }

    /// The trait itself of `A[Item = T]`.
    fn unconstrained(&self, trait_ty: TyId) -> TyId {
        match self.b.table.kind(trait_ty) {
            TyKind::Constrained { base, .. } => *base,
            _ => trait_ty,
        }
    }

    /// The bounds of the generic parameter `index` of `def`.
    pub(in crate::types::check) fn bounds_of(&mut self, def: DefId, index: u32) -> Option<TyId> {
        let hir = &self.b.program.file(def.file).hir;
        let generics = match hir.item(def.item).kind {
            ItemKind::Impl { generics, .. } => generics,
            ItemKind::Routine(r) => r.generics,
            _ => return None,
        };
        match hir.list(generics).get(index as usize).map(|g| g.kind) {
            Some(cyallo_hir::hir::GenericParamKind::Type {
                bound: Some(bound), ..
            }) => Some(self.b.ty(def.file, bound)),
            _ => None,
        }
    }

    /// The bound of the type-building routine `def`'s `const` parameter
    /// `index`: `Num` in `const T: Num`.
    pub(in crate::types::check) fn const_bound_of(
        &mut self,
        def: DefId,
        index: u32,
    ) -> Option<TyId> {
        let hir = &self.b.program.file(def.file).hir;
        let ItemKind::Routine(r) = hir.item(def.item).kind else {
            return None;
        };
        match hir.list(r.params).get(index as usize).map(|p| p.kind) {
            Some(cyallo_hir::hir::ParamKind::Const { ty, .. }) => Some(self.b.ty(def.file, ty)),
            _ => None,
        }
    }

    /// True if `trait_ty` is `From(S)` and `ty` holds every value of `S`,
    /// one of them a ranged integer: the conversions `as` makes (Q61.4),
    /// which no `impl` could list. A type's own `From` is `core`'s `impl`.
    fn ranged_from(&mut self, ty: TyId, trait_def: DefId, trait_ty: TyId) -> bool {
        if self.cx.lang.decl(LangDecl::From) != Some(trait_def) {
            return false;
        }
        let TyKind::Apply { args, .. } = self.kind(trait_ty) else {
            return false;
        };
        let Some(&TyArg::Ty(source)) = args.first() else {
            return false;
        };
        self.ranged_widens(source, ty)
    }

    /// True if `source` and `ty` differ, one is a ranged integer, and every
    /// value of `source` is one of `ty`.
    pub(super) fn ranged_widens(&mut self, source: TyId, ty: TyId) -> bool {
        let source = self.shallow(source);
        let ranged = matches!(self.kind(source), TyKind::Ranged(_))
            || matches!(self.kind(ty), TyKind::Ranged(_));
        ranged && source != ty && self.b.table.converts(source, ty) == Converts::Fits
    }

    /// The traits a primitive type implements by built-in rules (Q23.7).
    pub(super) fn builtin(&mut self, trait_def: DefId, prim: Prim) -> bool {
        let Some(decl) = self
            .cx
            .lang
            .decls
            .iter()
            .find(|(_, d)| **d == trait_def)
            .map(|(decl, _)| *decl)
        else {
            return false;
        };
        builtin_rule(decl, prim)
    }
}

/// The built-in types a trait is given to without an `impl` (Q23.7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rule {
    /// `PartialEq` and `PartialOrd`: numbers, `bool` and `char`.
    Partial,
    /// `Eq` and `Ord`: those but the floats.
    Total,
    /// `Step`: integers.
    Step,
    /// `Add` and the others: numbers.
    Arithmetic,
    /// `BitAnd` and the others: integers and `bool`.
    Bitwise,
    /// `Shl` and `Shr`: integers.
    Shift,
    /// `Number` and `Numeric`: ranged integers alone, since `core` has an
    /// `impl` for each other number type.
    Number,
    /// Only what has an `impl`.
    None,
}

/// The rule for the trait `decl`.
fn rule(decl: LangDecl) -> Rule {
    match decl {
        LangDecl::PartialEq | LangDecl::PartialOrd => Rule::Partial,
        LangDecl::Eq | LangDecl::Ord => Rule::Total,
        LangDecl::Step => Rule::Step,
        LangDecl::Add
        | LangDecl::Sub
        | LangDecl::Mul
        | LangDecl::Div
        | LangDecl::Rem
        | LangDecl::Neg
        | LangDecl::AddAssign
        | LangDecl::SubAssign
        | LangDecl::MulAssign
        | LangDecl::DivAssign
        | LangDecl::RemAssign => Rule::Arithmetic,
        LangDecl::BitAnd
        | LangDecl::BitOr
        | LangDecl::BitXor
        | LangDecl::Not
        | LangDecl::BitAndAssign
        | LangDecl::BitOrAssign
        | LangDecl::BitXorAssign => Rule::Bitwise,
        LangDecl::Shl | LangDecl::Shr | LangDecl::ShlAssign | LangDecl::ShrAssign => Rule::Shift,
        LangDecl::Number | LangDecl::Numeric => Rule::Number,
        LangDecl::From
        | LangDecl::Int
        | LangDecl::Vec
        | LangDecl::Box
        | LangDecl::Sized
        | LangDecl::Plain
        | LangDecl::Owned
        | LangDecl::Send
        | LangDecl::Sync
        | LangDecl::Copy
        | LangDecl::FromList
        | LangDecl::FromFields
        | LangDecl::Result
        | LangDecl::Fixed
        | LangDecl::Drop
        | LangDecl::Option
        | LangDecl::Iterator
        | LangDecl::IntoIterator
        | LangDecl::Range
        | LangDecl::RangeInclusive
        | LangDecl::RangeFrom
        | LangDecl::RangeTo
        | LangDecl::RangeToInclusive
        | LangDecl::RangeFull
        | LangDecl::Try
        | LangDecl::ControlFlow
        | LangDecl::FromResidual
        | LangDecl::Index
        | LangDecl::IndexMut
        | LangDecl::Deref
        | LangDecl::DerefMut
        | LangDecl::Truncate
        | LangDecl::Exact => Rule::None,
    }
}

/// True if the built-in rules give every ranged integer the trait `decl`
/// (Q61.5): what its operators and conversions go through. A range says
/// nothing useful of a number's bits, so it has no bitwise operators.
pub(super) fn ranged_rule(decl: LangDecl) -> bool {
    match rule(decl) {
        Rule::Partial | Rule::Total | Rule::Arithmetic | Rule::Number => true,
        Rule::Step | Rule::Bitwise | Rule::Shift | Rule::None => false,
    }
}

/// True if the built-in rules give `prim` the trait `decl` (Q23.7).
pub(super) fn builtin_rule(decl: LangDecl, prim: Prim) -> bool {
    let int = prim.is_int();
    let float = prim.is_float();
    let scalar = matches!(prim.class(), PrimClass::Bool | PrimClass::Char);
    match rule(decl) {
        Rule::Partial => int || float || scalar,
        Rule::Total => int || scalar,
        Rule::Arithmetic => int || float,
        Rule::Bitwise => int || prim == Prim::Bool,
        Rule::Step | Rule::Shift => int,
        Rule::Number | Rule::None => false,
    }
}
