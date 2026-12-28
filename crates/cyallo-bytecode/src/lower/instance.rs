//! What a call runs for the types at hand (Q39.13): a body with its
//! generic parameters filled in, or a built-in rule on a primitive.
//!
//! MIR keeps a trait member's call as the trait's (Q37.4). Here the
//! receiver's type picks the `impl`, as Rust's monomorphization resolves a
//! trait call: the `impl`'s member if it has one, else the trait's default
//! body with `Self` filled in. A primitive has no `impl` of the operator
//! and comparison traits, only built-in rules (Q23.7); those become
//! instructions.

use cyallo_hir::LangDecl;
use cyallo_mir::MirAlloc;
use std::collections::HashMap;
use std::sync::Arc;

use cyallo_air::DefId;
use cyallo_air::prim::Prim;
use cyallo_air::types::{GenericSig, ParamSig, TyId, TyKind};
use cyallo_hir::hir::{BinaryOp, GenericParamKind, ItemKind, SelfMode, TypeKind, UnaryOp};
use cyallo_mir::Mir;
use cyallo_mir::mir::BodyOwner;

use super::Unlowered;
use super::body::typing::has_unknown;
use super::cty::{CArg, CTy, ImplEntry, Subst, Types};
use super::layout::is_run;
use super::unlowered::{Built, CallKind};

/// What a built-in rule computes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Builtin {
    /// `PartialEq::eq` and the others: both operands by reference.
    Compare(BinaryOp),
    /// `Ord::cmp`, giving an `Ordering`.
    Cmp,
    /// `Add::add` and the others, by value.
    Arith(BinaryOp),
    /// `AddAssign::add_assign` and the others: the first through `&mut`.
    Assign(BinaryOp),
    /// `Neg::neg` and `Not::not`.
    Unary(UnaryOp),
    /// `From::from` where one of the two is a ranged integer and every
    /// value fits, as `as` converts it (Q61.4).
    Widen,
    /// `Step::forward`: gives the value and moves it to the next.
    Forward,
}

/// A `#[cyallo::runtime]` member, computed in place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Native {
    /// `[]T::len`: the length a slice's reference holds.
    SliceLen,
    /// `Index::index` of a slice by a range: the part of it the range
    /// covers, checked.
    SliceIndex,
    /// `utf8::as_bytes`: the same reference, as bytes.
    AsBytes,
}

/// The `#[cyallo::runtime]` members of `[]T`'s `impl`s, by name.
const SLICE_NATIVES: &[(&str, Native)] = &[
    ("len", Native::SliceLen),
    ("index", Native::SliceIndex),
    ("index_mut", Native::SliceIndex),
];

/// The `#[cyallo::runtime]` members of `utf8`'s `impl`s, by name.
const UTF8_NATIVES: &[(&str, Native)] = &[
    ("len", Native::SliceLen),
    ("index", Native::SliceIndex),
    ("as_bytes", Native::AsBytes),
];

/// The built-in rules, by the lang name of the trait and the member.
const BUILTINS: &[(LangDecl, &str, Builtin)] = &[
    (LangDecl::PartialEq, "eq", Builtin::Compare(BinaryOp::Eq)),
    (LangDecl::PartialEq, "ne", Builtin::Compare(BinaryOp::Ne)),
    (LangDecl::PartialOrd, "lt", Builtin::Compare(BinaryOp::Lt)),
    (LangDecl::PartialOrd, "le", Builtin::Compare(BinaryOp::Le)),
    (LangDecl::PartialOrd, "gt", Builtin::Compare(BinaryOp::Gt)),
    (LangDecl::PartialOrd, "ge", Builtin::Compare(BinaryOp::Ge)),
    (LangDecl::Ord, "cmp", Builtin::Cmp),
    (LangDecl::Add, "add", Builtin::Arith(BinaryOp::Add)),
    (LangDecl::Sub, "sub", Builtin::Arith(BinaryOp::Sub)),
    (LangDecl::Mul, "mul", Builtin::Arith(BinaryOp::Mul)),
    (LangDecl::Div, "div", Builtin::Arith(BinaryOp::Div)),
    (LangDecl::Rem, "rem", Builtin::Arith(BinaryOp::Rem)),
    (LangDecl::BitAnd, "bitand", Builtin::Arith(BinaryOp::BitAnd)),
    (LangDecl::BitOr, "bitor", Builtin::Arith(BinaryOp::BitOr)),
    (LangDecl::BitXor, "bitxor", Builtin::Arith(BinaryOp::BitXor)),
    (LangDecl::Shl, "shl", Builtin::Arith(BinaryOp::Shl)),
    (LangDecl::Shr, "shr", Builtin::Arith(BinaryOp::Shr)),
    (
        LangDecl::AddAssign,
        "add_assign",
        Builtin::Assign(BinaryOp::Add),
    ),
    (
        LangDecl::SubAssign,
        "sub_assign",
        Builtin::Assign(BinaryOp::Sub),
    ),
    (
        LangDecl::MulAssign,
        "mul_assign",
        Builtin::Assign(BinaryOp::Mul),
    ),
    (
        LangDecl::DivAssign,
        "div_assign",
        Builtin::Assign(BinaryOp::Div),
    ),
    (
        LangDecl::RemAssign,
        "rem_assign",
        Builtin::Assign(BinaryOp::Rem),
    ),
    (
        LangDecl::BitAndAssign,
        "bitand_assign",
        Builtin::Assign(BinaryOp::BitAnd),
    ),
    (
        LangDecl::BitOrAssign,
        "bitor_assign",
        Builtin::Assign(BinaryOp::BitOr),
    ),
    (
        LangDecl::BitXorAssign,
        "bitxor_assign",
        Builtin::Assign(BinaryOp::BitXor),
    ),
    (
        LangDecl::ShlAssign,
        "shl_assign",
        Builtin::Assign(BinaryOp::Shl),
    ),
    (
        LangDecl::ShrAssign,
        "shr_assign",
        Builtin::Assign(BinaryOp::Shr),
    ),
    (LangDecl::Neg, "neg", Builtin::Unary(UnaryOp::Neg)),
    (LangDecl::Not, "not", Builtin::Unary(UnaryOp::Not)),
    (LangDecl::Step, "forward", Builtin::Forward),
];

/// What a call runs.
#[derive(Clone, Debug)]
pub(super) enum Target {
    /// A body, with what fills its parameters.
    Body { def: DefId, subst: Box<Subst> },
    /// A built-in rule on the primitive `Self`.
    Builtin(Builtin),
    /// A `#[cyallo::runtime]` member.
    Native(Native),
}

/// A call, resolved.
#[derive(Clone, Debug)]
pub(super) struct Resolved {
    pub target: Target,
    /// What `Self` is, for a member.
    pub self_ty: Option<CTy>,
    /// What it gives.
    pub ret: CTy,
}

/// Where each routine's body is, and which trait or `impl` a member is
/// in.
pub(super) struct Index {
    /// Each routine's MIR body.
    pub body_of: HashMap<DefId, usize>,
    trait_of: HashMap<DefId, DefId>,
    impl_of: HashMap<DefId, DefId>,
    impls: Vec<ImplEntry>,
    lang_of: HashMap<DefId, LangDecl>,
}

impl Index {
    pub fn new<A: MirAlloc>(types: Types<'_>, mir: &Mir<A>) -> Self {
        let body_of = mir
            .bodies
            .iter()
            .enumerate()
            .filter_map(|(i, b)| match b.owner {
                BodyOwner::Routine(def) | BodyOwner::Const(def) => Some((def, i)),
                BodyOwner::Closure { .. } | BodyOwner::Anon { .. } => None,
            })
            .collect();
        let mut trait_of = HashMap::new();
        for &(def, _) in &types.analysis.resolution.defs {
            let hir = &types.program.file(def.file).hir;
            let Some(ty) = cyallo_air::scope::defined_type(types.program, def) else {
                continue;
            };
            if let TypeKind::Trait { items, .. } = hir.ty(ty).kind {
                for &item in hir.list(items) {
                    if matches!(hir.item(item).kind, ItemKind::Routine(_)) {
                        trait_of.insert(
                            DefId {
                                file: def.file,
                                item,
                            },
                            def,
                        );
                    }
                }
            }
        }
        let mut impl_of = HashMap::new();
        for info in &types.analysis.resolution.impls {
            let hir = &types.program.file(info.def.file).hir;
            if let ItemKind::Impl { items, .. } = hir.item(info.def.item).kind {
                for &item in hir.list(items) {
                    impl_of.insert(
                        DefId {
                            file: info.def.file,
                            item,
                        },
                        info.def,
                    );
                }
            }
        }
        let lang_of = types
            .analysis
            .lang
            .decls
            .iter()
            .map(|(&decl, &def)| (def, decl))
            .collect();
        Self {
            body_of,
            trait_of,
            impl_of,
            impls: types.impls(),
            lang_of,
        }
    }

    /// True if `def` is a member of a trait or a generic `impl`, or has
    /// generic parameters of its own: it runs only as an instance.
    pub fn is_generic(&self, types: Types<'_>, def: DefId) -> bool {
        if self.trait_of.contains_key(&def) {
            return true;
        }
        if let Some(&imp) = self.impl_of.get(&def)
            && (!type_generics(types, imp).is_empty() || !value_generics(types, imp).is_empty())
        {
            return true;
        }
        !type_generics(types, def).is_empty()
            || !value_generics(types, def).is_empty()
            || has_const_params(types, def)
    }

    /// The lang item `def` is, as `Range`, if it is one.
    pub fn lang(&self, def: DefId) -> Option<LangDecl> {
        self.lang_of.get(&def).copied()
    }

    /// The `impl` a member is in, if any.
    pub fn impl_of(&self, def: DefId) -> Option<DefId> {
        self.impl_of.get(&def).copied()
    }

    /// True if `def` is a member of a trait or an `impl`.
    pub fn is_member(&self, def: DefId) -> bool {
        self.trait_of.contains_key(&def) || self.impl_of.contains_key(&def)
    }

    /// The trait `def` is a member of, if it is one's.
    pub fn trait_of(&self, def: DefId) -> Option<DefId> {
        self.trait_of.get(&def).copied()
    }

    /// What the trait's method `member` runs for `Self` = `self_ty`: the
    /// body a vtable's slot calls.
    pub fn resolve_for(
        &self,
        types: Types<'_>,
        member: DefId,
        self_ty: &CTy,
    ) -> Result<(DefId, Subst), Unlowered> {
        let trait_def = self
            .trait_of(member)
            .ok_or(Unlowered::Callee(CallKind::TraitObjectMethod))?;
        let name = types.name(member);
        let Some((entry, mut found)) = self.select(types, trait_def, self_ty, &Subst::default())
        else {
            return Err(Unlowered::NoImpl {
                member: format!("{}::{name}", types.name(trait_def)),
                ty: types.show(self_ty),
            });
        };
        found.self_ty = Some(impl_self(types, entry.self_ty, &found, self_ty.clone()));
        found.impl_def = Some(entry.def);
        let callee = self.member_named(types, entry.def, &name).unwrap_or(member);
        match self.finish(types, callee, found)?.target {
            Target::Body { def, subst } => Ok((def, *subst)),
            _ => Err(Unlowered::Callee(CallKind::NativeMethodThroughDyn)),
        }
    }

    /// The member `method` of the lang trait `decl`.
    pub fn operator(&self, types: Types<'_>, decl: LangDecl, method: &str) -> Option<DefId> {
        let trait_def = types.analysis.lang.decl(decl)?;
        let method = types.program.intern(method)?;
        let item = cyallo_air::scope::trait_member(types.program, trait_def, method)?;
        Some(DefId {
            file: trait_def.file,
            item,
        })
    }

    /// The `impl` of the lang trait `decl` for `ty`, if it has one.
    pub fn has_impl(&self, types: Types<'_>, decl: LangDecl, ty: &CTy) -> bool {
        let Some(trait_def) = types.analysis.lang.decl(decl) else {
            return false;
        };
        self.select(types, trait_def, ty, &Subst::default())
            .is_some()
    }

    /// What calling `def` with arguments of types `args` and a result of
    /// type `dest` runs, `given` being what checking took its generic
    /// parameters to be. A type not known is [`CTy::Unknown`].
    pub fn resolve(
        &self,
        types: Types<'_>,
        def: DefId,
        (args, dest, given): (&[CTy], &CTy, &[CTy]),
        consts: &[Option<CArg>],
    ) -> Result<Resolved, Unlowered> {
        let mut subst = Subst::default();
        fill_generics(def, given, &mut subst);
        // A `const` argument fills its parameter, and is not passed.
        let positions = const_positions(types, def);
        for &(arg, index) in &positions {
            let value = consts.get(arg).cloned().flatten();
            let value = value.ok_or(Unlowered::Rvalue(Built::ConstArgKind))?;
            subst.consts.insert((def, index), value);
        }
        let passed: Vec<CTy> = args
            .iter()
            .enumerate()
            .filter(|(i, _)| positions.iter().all(|&(arg, _)| arg != *i))
            .map(|(_, t)| t.clone())
            .collect();
        let args = passed.as_slice();
        bind_signature(types, def, args, dest, &mut subst)?;
        if let Some(&trait_def) = self.trait_of.get(&def) {
            return self.resolve_member(types, def, trait_def, (args, dest, given), subst);
        }
        if let Some(&imp) = self.impl_of.get(&def) {
            subst.impl_def = Some(imp);
            let entry = self.impls.iter().find(|e| e.def == imp);
            if let Some(entry) = entry {
                match subst.self_ty.clone() {
                    Some(self_ty) => {
                        types.bind(entry.self_ty, &self_ty, &mut subst);
                        subst.self_ty = Some(impl_self(types, entry.self_ty, &subst, self_ty));
                    }
                    None => {
                        let self_ty = types.concrete(entry.self_ty, &subst);
                        subst.self_ty = Some(self_ty);
                    }
                }
            }
        }
        self.finish(types, def, subst)
    }

    /// A trait member's call: through the `impl` for `Self`.
    fn resolve_member(
        &self,
        types: Types<'_>,
        def: DefId,
        trait_def: DefId,
        (args, dest, given): (&[CTy], &CTy, &[CTy]),
        subst: Subst,
    ) -> Result<Resolved, Unlowered> {
        let name = types.name(def);
        let self_ty = match subst.self_ty.clone() {
            Some(t) if t != CTy::Unknown => t,
            _ => return Err(Unlowered::Generic),
        };
        if let Some((entry, mut found)) = self.select(types, trait_def, &self_ty, &subst) {
            found.self_ty = Some(impl_self(types, entry.self_ty, &found, self_ty));
            found.impl_def = Some(entry.def);
            // The trait's own parameters, as `Rhs` of `Add(Rhs)`.
            found.consts.extend(subst.consts.clone());
            let member = self.member_named(types, entry.def, &name);
            let callee = member.unwrap_or(def);
            if member.is_some() {
                fill_generics(callee, given, &mut found);
                bind_signature(types, callee, args, dest, &mut found)?;
            } else {
                // The trait's default body: its own generic parameters.
                for (k, v) in &subst.params {
                    found.params.entry(*k).or_insert_with(|| v.clone());
                }
            }
            return self.finish(types, callee, found);
        }
        if let Some(CArg::Ty(source)) = subst.consts.get(&(trait_def, 0))
            && types.widens_from(&self_ty, trait_def, source)
        {
            return Ok(Resolved {
                target: Target::Builtin(Builtin::Widen),
                self_ty: Some(self_ty.clone()),
                ret: self_ty,
            });
        }
        let builtin = self.lang_of.get(&trait_def).and_then(|t| {
            BUILTINS
                .iter()
                .find(|(tr, m, _)| tr == t && *m == name)
                .map(|&(_, _, b)| b)
        });
        match (builtin, &self_ty) {
            (Some(b), CTy::Prim(_) | CTy::Ranged(_)) => {
                let ret = match b {
                    Builtin::Compare(_) => CTy::Prim(cyallo_air::prim::Prim::Bool),
                    Builtin::Cmp => types.concrete(signature_ret(types, def), &subst),
                    Builtin::Arith(_) | Builtin::Unary(_) | Builtin::Forward | Builtin::Widen => {
                        self_ty.clone()
                    }
                    Builtin::Assign(_) => CTy::unit(),
                };
                Ok(Resolved {
                    target: Target::Builtin(b),
                    self_ty: Some(self_ty),
                    ret,
                })
            }
            _ => Err(Unlowered::NoImpl {
                member: format!("{}::{name}", types.name(trait_def)),
                ty: types.show(&self_ty),
            }),
        }
    }

    /// The `impl` of `trait_def` for `self_ty`, with what fills its
    /// parameters: the most specific, so a blanket `impl[T] .. for T`
    /// comes last.
    pub(super) fn select(
        &self,
        types: Types<'_>,
        trait_def: DefId,
        self_ty: &CTy,
        call: &Subst,
    ) -> Option<(&ImplEntry, Subst)> {
        let mut found: Vec<(&ImplEntry, Subst)> = Vec::new();
        for entry in self.impls.iter().filter(|e| e.trait_def == Some(trait_def)) {
            let mut s = Subst::default();
            if !types.applies(&self.impls, entry, self_ty, &mut s) {
                continue;
            }
            // The trait's arguments, as `Option(never)` in
            // `FromResidual(Option(never))`, against the call's.
            let given = |i: u32| call.consts.get(&(trait_def, i)).cloned();
            let args_match = types.trait_args_match(entry, given, &mut s);
            if args_match {
                found.push((entry, s));
            }
        }
        found.sort_by_key(|(e, _)| types.is_blanket(e));
        found.into_iter().next()
    }

    /// The routine `name` in the `impl` `imp`.
    pub(super) fn member_named(&self, types: Types<'_>, imp: DefId, name: &str) -> Option<DefId> {
        let hir = &types.program.file(imp.file).hir;
        let ItemKind::Impl { items, .. } = hir.item(imp.item).kind else {
            return None;
        };
        hir.list(items)
            .iter()
            .find_map(|&item| match hir.item(item).kind {
                ItemKind::Routine(r) if types.program.name(r.name.name) == name => Some(DefId {
                    file: imp.file,
                    item,
                }),
                _ => None,
            })
    }

    /// Checks every generic parameter of `def`, and of its `impl`, is
    /// filled, and gives the call: of its body, or of what a `#[cyallo::runtime]`
    /// member computes.
    fn finish(&self, types: Types<'_>, def: DefId, subst: Subst) -> Result<Resolved, Unlowered> {
        if !self.body_of.contains_key(&def)
            && let Some(native) = slice_native(types, def, &subst)
        {
            return Ok(Resolved {
                target: Target::Native(native),
                ret: types.concrete(signature_ret(types, def), &subst),
                self_ty: subst.self_ty,
            });
        }
        let owners = std::iter::once(def).chain(self.impl_of.get(&def).copied());
        for owner in owners {
            let typed = type_generics(types, owner)
                .into_iter()
                .all(|i| subst.params.contains_key(&(owner, i)));
            // A routine's own values are found in its body, where it
            // isn't run without one.
            let valued = self.impl_of.get(&def) != Some(&owner)
                || value_generics(types, owner)
                    .into_iter()
                    .all(|i| subst.values.contains_key(&(owner, i)));
            if !(typed && valued) {
                return Err(Unlowered::Generic);
            }
        }
        let ret = types.concrete(signature_ret(types, def), &subst);
        Ok(Resolved {
            self_ty: subst.self_ty.clone(),
            target: Target::Body {
                def,
                subst: Box::new(subst),
            },
            ret,
        })
    }
}

/// `Self` for a member of the `impl` whose self type is `written`, called
/// on `actual`: an array calling a slice's member runs as the slice's, so
/// one instance serves every length.
fn impl_self(types: Types<'_>, written: TyId, subst: &Subst, actual: CTy) -> CTy {
    match types.analysis.types.kind(written) {
        TyKind::Slice(_) => types.concrete(written, subst),
        _ => actual,
    }
}

/// What a `#[cyallo::runtime]` member of a slice or of `utf8` computes, if `def`
/// is one.
fn slice_native(types: Types<'_>, def: DefId, subst: &Subst) -> Option<Native> {
    let natives = match subst.self_ty {
        Some(CTy::Slice(_)) => SLICE_NATIVES,
        Some(CTy::Prim(Prim::Utf8)) => UTF8_NATIVES,
        _ => return None,
    };
    let name = types.name(def);
    natives.iter().find(|(n, _)| name == *n).map(|&(_, b)| b)
}

/// True if `def` has a `const` parameter that isn't a type: each value
/// passed to it makes its own instance.
fn has_const_params(types: Types<'_>, def: DefId) -> bool {
    types.analysis.types.routines.get(&def).is_some_and(|sig| {
        !sig.builds_type
            && sig
                .params
                .iter()
                .any(|p| matches!(p, ParamSig::Const { is_type: false, .. }))
    })
}

/// The positions, among the arguments of a call of `def`, of those its
/// `const` parameters take.
pub(super) fn const_positions(types: Types<'_>, def: DefId) -> Vec<(usize, u32)> {
    let Some(sig) = types.analysis.types.routines.get(&def) else {
        return Vec::new();
    };
    sig.params
        .iter()
        .enumerate()
        .filter(|(_, p)| {
            !matches!(
                p,
                ParamSig::SelfShort(_) | ParamSig::SelfTyped(_) | ParamSig::Lifetime(_)
            )
        })
        .enumerate()
        .filter(|(_, (_, p))| matches!(p, ParamSig::Const { is_type: false, .. }))
        .map(|(arg, (index, _))| (arg, to_u32(index)))
        .collect()
}

/// The positions of the type parameters of the routine or `impl` `def`.
pub(super) fn type_generics(types: Types<'_>, def: DefId) -> Vec<u32> {
    generics(types, def, true)
}

/// The positions of the routine or `impl` `def`'s generic parameters that
/// are values, as `N` in `[N: usize]`.
pub(super) fn value_generics(types: Types<'_>, def: DefId) -> Vec<u32> {
    generics(types, def, false)
}

/// The positions of `def`'s generic parameters that stand for types, if
/// `types_wanted`, or for values.
fn generics(types: Types<'_>, def: DefId, types_wanted: bool) -> Vec<u32> {
    let table = types.analysis.types;
    if let Some(sig) = table.routines.get(&def) {
        return sig
            .generics
            .iter()
            .enumerate()
            .filter(
                |(_, g)| matches!(g, GenericSig::Type { is_type, .. } if *is_type == types_wanted),
            )
            .map(|(i, _)| to_u32(i))
            .collect();
    }
    let hir = &types.program.file(def.file).hir;
    let ItemKind::Impl { generics, .. } = hir.item(def.item).kind else {
        return Vec::new();
    };
    (0..)
        .zip(hir.list(generics))
        .filter(|(i, g)| {
            matches!(g.kind, GenericParamKind::Type { .. })
                && table.impl_values.contains(&(def, *i)) != types_wanted
        })
        .map(|(i, _)| i)
        .collect()
}

/// One parameter in parentheses, as a signature gives it.
#[derive(Clone, Copy, Debug)]
pub(super) enum SigParam {
    /// Its type.
    Ty(TyId),
    /// `self`, `&self` or `&mut self` of a member AIR checked no body of,
    /// so it recorded no type for it.
    SelfShort(SelfMode),
}

/// `def`'s parameters in parentheses, `self` first.
pub(super) fn signature_params(types: Types<'_>, def: DefId) -> Vec<SigParam> {
    let Some(sig) = types.analysis.types.routines.get(&def) else {
        return Vec::new();
    };
    sig.params
        .iter()
        .filter_map(|p| match p {
            ParamSig::Value(t) | ParamSig::SelfTyped(t) => Some(SigParam::Ty(*t)),
            ParamSig::SelfShort(mode) => Some(match types.analysis.types.self_types.get(&def) {
                Some(&t) => SigParam::Ty(t),
                None => SigParam::SelfShort(*mode),
            }),
            ParamSig::Const { .. } | ParamSig::Lifetime(_) => None,
        })
        .collect()
}

/// A parameter's type for an instance; `self` is `Self` behind the
/// reference its mode says.
pub(super) fn param_ty(types: Types<'_>, param: SigParam, subst: &Subst) -> CTy {
    match param {
        SigParam::Ty(t) => types.concrete(t, subst),
        SigParam::SelfShort(mode) => {
            let self_ty = subst.self_ty.clone().unwrap_or(CTy::Unknown);
            match mode {
                SelfMode::Value => self_ty,
                mode => CTy::Ref {
                    mutable: mode == SelfMode::RefMut,
                    // A generic `Self` is `Sized` (Q41.3); a slice's
                    // or text's `impl` names its own.
                    sized: !is_run(&self_ty),
                    inner: Arc::new(self_ty),
                },
            }
        }
    }
}

/// `def`'s return type.
pub(super) fn signature_ret(types: Types<'_>, def: DefId) -> TyId {
    types
        .analysis
        .types
        .routines
        .get(&def)
        .map_or(TyId::NONE, |s| s.ret)
}

/// Puts what checking took `def`'s generic parameters to be in `subst`, so
/// that one the operands don't say, as an unused literal's, is still
/// filled.
fn fill_generics(def: DefId, given: &[CTy], subst: &mut Subst) {
    for (index, ty) in given.iter().enumerate() {
        if !has_unknown(ty) {
            subst.params.insert((def, to_u32(index)), ty.clone());
        }
    }
}

/// Fills `subst` from `def`'s signature against the call's types.
fn bind_signature(
    types: Types<'_>,
    def: DefId,
    args: &[CTy],
    dest: &CTy,
    subst: &mut Subst,
) -> Result<(), Unlowered> {
    let ok = types.bind(signature_ret(types, def), dest, subst)
        && signature_params(types, def)
            .iter()
            .zip(args)
            .all(|(&p, a)| match p {
                SigParam::Ty(t) => types.bind(t, a, subst),
                SigParam::SelfShort(mode) => {
                    let actual = match (mode, a) {
                        (SelfMode::Value, a) => a.clone(),
                        (_, CTy::Ref { inner, .. }) => (**inner).clone(),
                        _ => CTy::Unknown,
                    };
                    match &subst.self_ty {
                        _ if actual == CTy::Unknown => true,
                        Some(known) => *known == actual || unsizes(&actual, known),
                        None => {
                            subst.self_ty = Some(actual);
                            true
                        }
                    }
                }
            });
    if ok { Ok(()) } else { Err(Unlowered::Generic) }
}

/// True if an array of type `actual` is seen as the slice `slice`.
fn unsizes(actual: &CTy, slice: &CTy) -> bool {
    matches!((actual, slice), (CTy::Array { elem, .. }, CTy::Slice(e)) if elem == e)
}

use cyallo_lexer::error::to_offset as to_u32;
