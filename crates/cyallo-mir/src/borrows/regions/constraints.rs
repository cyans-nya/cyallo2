//! The associated `const`s bounds fix, `It[Item = &'a i64]`: a call of a
//! member gives that type with the bound's lifetimes, and a caller of a
//! routine with such a bound proves that its type gives the same.

use crate::mir::MirAlloc;
use std::borrow::Cow;

use cyallo_air::DefId;
use cyallo_air::types::{ParamSig, TyId, TyKind};
use cyallo_hir::hir::{GenericParamKind, ItemKind, SegmentName, TypeKind};
use cyallo_lexer::Symbol;

use super::Builder;
use crate::borrows::rty::{Graph, Head, Key, RTy, Unify, Variance};
use crate::borrows::sig;

/// What the trait object laid out as `parts` fixes.
fn of_object(parts: &[(Variance, RTy)]) -> impl Iterator<Item = (Symbol, &RTy)> {
    parts.iter().filter_map(|(_, part)| match part {
        RTy::Node {
            head: Head::Const(name),
            parts,
        } => parts.first().map(|(_, value)| (*name, value)),
        _ => None,
    })
}

/// What the bounds `bounds` fix for the parameter `key`.
fn constants_of(bounds: &[sig::Bound], key: Key) -> impl Iterator<Item = (Symbol, &RTy)> {
    bounds
        .iter()
        .filter(move |b| b.key == key)
        .flat_map(|b| b.consts.iter().map(|(name, value)| (*name, value)))
}

/// What a body with the bounds `bounds` knows the associated `const`s of
/// the type laid out as `rty` to be: its bounds' for a type parameter or
/// `Self`, or a trait object's own.
fn known_constants<'a, A: MirAlloc>(
    bounds: &'a [sig::Bound],
    g: &Graph<A>,
    mut rty: &'a RTy,
) -> impl Iterator<Item = (Symbol, &'a RTy)> + use<'a, A> {
    while let RTy::Ref { inner, .. } = rty {
        rty = inner;
    }
    let (key, parts): (Option<Key>, &[(Variance, RTy)]) = match rty {
        RTy::Opaque(var) => (g.param_of(*var), &[]),
        RTy::Node {
            head: Head::Dyn,
            parts,
        } => (None, parts),
        _ => (None, &[]),
    };
    key.into_iter()
        .flat_map(move |key| constants_of(bounds, key))
        .chain(of_object(parts))
}

/// Makes the associated type `key` of a call's signature `value`, noting
/// it in `fixed`.
fn fix<A: MirAlloc>(
    g: &mut Graph<A>,
    unify: &mut Unify<A>,
    fixed: &mut Vec<Key>,
    key: Key,
    value: Cow<'_, RTy>,
) {
    if !fixed.contains(&key) {
        fixed.push(key);
    }
    match unify.bindings.get(&key) {
        Some(known) => g.relate(known, &value, Variance::Inv),
        None => {
            unify.bindings.insert(key, value.into_owned());
        }
    }
}

impl<A: MirAlloc> Builder<'_, '_, '_, A> {
    /// Proves the callee's bound constraints at a call of which `unify`
    /// matched the arguments and result, where the type given is one of
    /// this body's; a concrete type's `impl` is proven where it is chosen
    /// (`chosen_impl`).
    pub(super) fn prove_constraints(&mut self, inst: &sig::Instance<A>, unify: &mut Unify<A>) {
        for bound in inst.bounds.iter().filter(|b| !b.consts.is_empty()) {
            // Taken out while `unify` is matched against it, and put back.
            let Some(actual) = unify.bindings.remove(&bound.key) else {
                // Neither an argument nor the result is of the type, so
                // nothing here shows what it gives. Asking the constraint
                // to borrow nothing can only reject more.
                for var in bound.consts.iter().flat_map(|c| c.1.vars()) {
                    self.g.outlives(var, self.layouts.owned);
                }
                continue;
            };
            for (name, want) in &bound.consts {
                let known = known_constants(&self.bounds, &self.g, &actual);
                for (_, given) in known.filter(|c| c.0 == *name) {
                    unify.unify(&mut self.g, given, want, Variance::Inv);
                }
            }
            unify.bindings.entry(bound.key).or_insert(actual);
        }
    }

    /// Applies the bound constraints at a call of `def`, its arguments
    /// matched in `unify`: each associated type of the signature a bound
    /// fixes, the callee's or one of this body's, is that type. Those are
    /// left in `self.fixed`: they hold nothing else.
    pub(super) fn apply_constraints(
        &mut self,
        def: DefId,
        inst: &sig::Instance<A>,
        via: Option<(DefId, u32)>,
        unify: &mut Unify<A>,
    ) {
        self.fixed.clear();
        let mut keys = std::mem::take(&mut self.keys);
        keys.clear();
        for rty in inst.params.iter().chain([&inst.ret]) {
            rty.holes_into(&mut keys);
        }
        for (i, &key) in keys.iter().enumerate() {
            let Some(key @ Key::Projection(ty)) = key else {
                continue;
            };
            if keys[..i].contains(&Some(key)) {
                continue;
            }
            let Some((base, name)) = self.projection_parts(def, ty) else {
                continue;
            };
            for bound in inst.bounds.iter().filter(|b| b.key == base) {
                for (_, want) in bound.consts.iter().filter(|c| c.0 == name) {
                    let value = want.fill(&|k| {
                        k.and_then(|k| unify.bindings.get(&k).cloned())
                            .unwrap_or(RTy::None)
                    });
                    fix(&mut self.g, unify, &mut self.fixed, key, Cow::Owned(value));
                }
            }
            // Taken out while `unify` changes, and put back.
            match unify.bindings.remove(&base) {
                Some(actual) => {
                    let known = known_constants(&self.bounds, &self.g, &actual);
                    for (_, value) in known.filter(|c| c.0 == name) {
                        fix(
                            &mut self.g,
                            unify,
                            &mut self.fixed,
                            key,
                            Cow::Borrowed(value),
                        );
                    }
                    unify.bindings.insert(base, actual);
                }
                // No argument is of the type: the bound it was found by.
                None => {
                    if base == Key::SelfTy
                        && let Some((owner, index)) = via
                    {
                        let mine = constants_of(&self.bounds, Key::Param(owner, index));
                        for (_, value) in mine.filter(|c| c.0 == name) {
                            fix(
                                &mut self.g,
                                unify,
                                &mut self.fixed,
                                key,
                                Cow::Borrowed(value),
                            );
                        }
                    }
                }
            }
        }
        self.keys = keys;
    }

    /// The member `name` of the one trait, among those the parameter
    /// `(owner, index)` is bounded by, that has it.
    pub(super) fn member_of_bound(
        &self,
        (owner, index): (DefId, u32),
        name: Symbol,
    ) -> Option<DefId> {
        let types = self.layouts.types;
        let key = Key::Param(owner, index);
        let mut found = types.table.member_traits.iter().filter(|&(member, of)| {
            let named = matches!(
                types.program.file(member.file).hir.item(member.item).kind,
                ItemKind::Routine(r) if r.name.name == name
            );
            named
                && self
                    .bounds
                    .iter()
                    .any(|b| b.key == key && b.trait_def == *of)
        });
        match (found.next(), found.next()) {
            (Some((&member, _)), None) => Some(member),
            _ => None,
        }
    }

    /// The parameter or `Self` the associated type `ty` of `def`'s
    /// signature starts with, and its name.
    fn projection_parts(&self, def: DefId, ty: TyId) -> Option<(Key, Symbol)> {
        let types = self.layouts.types;
        match types.kind(ty) {
            TyKind::Projection { base, name } => Some((self.key_of(*base)?, *name)),
            &TyKind::Deferred(file, written) => {
                let hir = &types.program.file(file).hir;
                match hir.ty(written).kind {
                    TypeKind::Path { path, .. } => {
                        let [first, .., last] = hir.list(path.segments) else {
                            return None;
                        };
                        let SegmentName::Ident(name) = last.name else {
                            return None;
                        };
                        let base = match first.name {
                            SegmentName::SelfType => Key::SelfTy,
                            SegmentName::Ident(param) => self.param_named(def, param)?,
                            _ => return None,
                        };
                        Some((base, name))
                    }
                    TypeKind::Qualified { self_ty, name, .. } => {
                        let base = self.key_of(types.table.of(file, self_ty)?)?;
                        Some((base, name.name))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn key_of(&self, ty: TyId) -> Option<Key> {
        match *self.layouts.types.kind(ty) {
            TyKind::Param { def, index } => Some(Key::Param(def, index)),
            TyKind::ConstParam { def, index } => Some(Key::ConstParam(def, index)),
            TyKind::SelfTy(_) => Some(Key::SelfTy),
            _ => None,
        }
    }

    /// The type parameter `name` of the routine `def` or of its `impl`.
    fn param_named(&self, def: DefId, name: Symbol) -> Option<Key> {
        let types = self.layouts.types;
        let hir = &types.program.file(def.file).hir;
        let impl_def = sig::impl_item(&self.layouts, def);
        for owner in [Some(def), impl_def].into_iter().flatten() {
            let generics = match hir.item(owner.item).kind {
                ItemKind::Impl { generics, .. } => generics,
                ItemKind::Routine(r) => r.generics,
                _ => continue,
            };
            let found = hir.list(generics).iter().position(
                |p| matches!(p.kind, GenericParamKind::Type { name: n, .. } if n.name == name),
            );
            if let Some(index) = found {
                return Some(Key::Param(owner, index as u32));
            }
        }
        let index = types
            .table
            .routines
            .get(&def)?
            .params
            .iter()
            .position(|p| matches!(p, ParamSig::Const { name: n, .. } if *n == name))?;
        Some(Key::ConstParam(def, index as u32))
    }
}
