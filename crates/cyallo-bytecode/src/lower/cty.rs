//! Concrete types, for lowering one instance of generic code (Q39.13).
//!
//! AIR's type table is closed once checking ends, and MIR is generic, so
//! a type like `Option(T)` with `T = i32` may not exist there. Lowering
//! keeps its own small tree of concrete types instead: a [`CTy`] is an AIR
//! type with every generic parameter, `Self` and `Self::Item`-style
//! projection put in from a [`Subst`].

use cyallo_hir::LangDecl;
use std::collections::HashMap;
use std::sync::Arc;

use cyallo_air::prim::Prim;
use cyallo_air::types::{ConstValue, Expansion, LitTy, TyArg, TyId, TyKind, Written};
use cyallo_air::{AnalysisRef, DefId, Program};
use cyallo_hir::hir::{
    ExprKind, ItemKind, PointerKind, RoutineKind, SegmentName, ShapeKind, TypeKind,
};
use cyallo_hir::{ExprId, TypeId};
use cyallo_lexer::Symbol;
use cyallo_lexer::number::IntLiteral;

use super::layout::is_run;

use cyallo_air::int_range::IntRange;
use cyallo_air::program::FileId;
use cyallo_air::res::{Local, Res};
use cyallo_air::types::ranged::{Converts, Scalar as ScalarTy};

/// A type with nothing left to fill in. Its parts are shared, so a copy
/// costs a count, not the tree.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum CTy {
    /// A built-in type, such as `i32`.
    Prim(Prim),
    /// A ranged integer, `u8 in 0..=9` (Q61), laid out as its base.
    Ranged(Arc<IntRange>),
    /// `(a, b)`.
    Tuple(Arc<[CTy]>),
    /// A named type, the value of a `const` item.
    Named(DefId),
    /// A type a call builds, with its arguments.
    Apply(DefId, Arc<[CArg]>),
    /// `&T` or `&mut T`. `sized` is whether `T` is `Sized` (Q41.2), so
    /// the reference is an address alone.
    Ref {
        mutable: bool,
        inner: Arc<CTy>,
        sized: bool,
    },
    /// `gc T` and the other pointers.
    Pointer { kind: PointerKind, inner: Arc<CTy> },
    /// `[N]T`.
    Array { elem: Arc<CTy>, len: Option<u64> },
    /// `[]T`.
    Slice(Arc<CTy>),
    /// A record, object or view written in place, by its fields: two
    /// records with the same fields have the same layout.
    Shape(ShapeKind, Arc<[(Symbol, CTy)]>),
    /// An enum written in place, by its variants.
    Enum(Arc<[(Symbol, Option<CTy>)]>),
    /// A routine value's type.
    Routine {
        kind: RoutineKind,
        params: Arc<[CTy]>,
        ret: Arc<CTy>,
    },
    /// `dyn A + B`: the traits written, in order.
    Dyn(Arc<[DefId]>),
    /// What couldn't be made concrete.
    Unknown,
}

impl CTy {
    /// `()`, shared: an empty tuple's list is made once.
    pub fn unit() -> Self {
        static UNIT: std::sync::LazyLock<Arc<[CTy]>> = std::sync::LazyLock::new(|| Arc::from([]));
        Self::Tuple(UNIT.clone())
    }
}

/// A concrete argument of a type-building call.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum CArg {
    /// A type.
    Ty(CTy),
    /// A type AIR has, as a type-building `fn` run while checking is given
    /// it (Q44.8): its value is a handle.
    Type(TyId),
    /// A value, as `16` in `Buf(16)` or `.{ on: true }` in
    /// `H(.{ on: true })`: any value known while checking, compared by
    /// its representation.
    Const(ConstValue),
    /// A lifetime, which lowering ignores.
    Region,
}

/// What fills the parameters of the code being lowered.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Subst {
    /// Each generic parameter, `[T]` of a routine or an `impl`, by its item
    /// and position.
    pub params: HashMap<(DefId, u32), CTy>,
    /// Each `const` parameter of a type-building or trait-building `fn`.
    pub consts: HashMap<(DefId, u32), CArg>,
    /// Each generic parameter that is a value, as `N` in `[N: usize]`, by
    /// its item and position: found from an array's length.
    pub values: HashMap<(DefId, u32), u64>,
    /// What `Self` is.
    pub self_ty: Option<CTy>,
    /// The `impl` the code is in, for `Self::Item`.
    pub impl_def: Option<DefId>,
    /// For a closure's body, the record of its captures, which its first
    /// parameter points to.
    pub closure_env: Option<CTy>,
}

/// One `impl` block, as lowering selects them.
#[derive(Clone, Debug)]
pub struct ImplEntry {
    /// The `impl` item.
    pub def: DefId,
    /// Its self type, with its generic parameters in.
    pub self_ty: TyId,
    /// The trait, if any.
    pub trait_def: Option<DefId>,
    /// The trait as written, as `FromResidual(Option(never))`.
    pub trait_ty: Option<TyId>,
}

/// AIR's types and the program, read only.
#[derive(Clone, Copy)]
pub struct Types<'a> {
    pub program: &'a Program,
    pub analysis: AnalysisRef<'a>,
    /// The register layouts worked out so far.
    pub layouts: &'a super::layout::Layouts,
    /// True when the code runs while checking (Q44): an integer literal
    /// nothing types is a `core::Int` then, and an `i64` at run time.
    pub checking: bool,
}

/// How deeply types nest before lowering gives up.
const MAX_DEPTH: u32 = 64;

impl<'a> Types<'a> {
    /// `core::Int`'s item: the lang item `Int` (Q44.7).
    pub fn int_def(&self) -> Option<DefId> {
        self.analysis.lang.decl(LangDecl::Int)
    }

    /// True if `ty` is `core::Int`.
    pub fn is_int(&self, ty: &CTy) -> bool {
        matches!(ty, CTy::Named(def) if Some(*def) == self.int_def())
    }

    fn kind(&self, ty: TyId) -> &'a TyKind {
        static ERROR: TyKind = TyKind::Error;
        if ty == TyId::NONE {
            return &ERROR;
        }
        self.analysis.types.kind(ty)
    }

    fn hir(&self, file: FileId) -> &'a cyallo_hir::Hir {
        &self.program.file(file).hir
    }

    /// The name an item is written with.
    pub fn name(&self, def: DefId) -> String {
        cyallo_air::resolve::item_name(self.hir(def.file), def.item)
            .map_or_else(|| "_".to_owned(), |(n, _)| self.program.name(n))
    }

    /// `ty` with `subst` put in.
    pub fn concrete(&self, ty: TyId, subst: &Subst) -> CTy {
        self.concrete_at(ty, subst, 0)
    }

    fn concrete_at(&self, ty: TyId, subst: &Subst, depth: u32) -> CTy {
        if depth > MAX_DEPTH {
            return CTy::Unknown;
        }
        let go = |t: TyId| self.concrete_at(t, subst, depth + 1);
        let boxed = |t: TyId| Arc::new(self.concrete_at(t, subst, depth + 1));
        match self.kind(ty) {
            TyKind::Prim(p) => CTy::Prim(*p),
            TyKind::Ranged(range) => CTy::Ranged(Arc::new(*range)),
            TyKind::InRange { .. } => match self.analysis.types.expansion(ty) {
                Some(Expansion::Alias(to)) => go(*to),
                _ => CTy::Unknown,
            },
            TyKind::Literal(LitTy::Int) => match self.int_def() {
                Some(def) if self.checking => CTy::Named(def),
                _ => CTy::Prim(Prim::I64),
            },
            TyKind::Literal(LitTy::Float) => CTy::Prim(Prim::F64),
            TyKind::Tuple(items) => CTy::Tuple(items.iter().map(|&t| go(t)).collect()),
            TyKind::Array { elem, len } => CTy::Array {
                elem: boxed(*elem),
                len: self.written(*len, subst),
            },
            TyKind::Slice(elem) => CTy::Slice(boxed(*elem)),
            TyKind::Ref { mutable, inner, .. } => {
                let target = boxed(*inner);
                // AIR answers for every reference type it made; a generic
                // parameter is `Sized` (Q41.3), so the answer holds for
                // every instance, except for a `?Sized` one, which the
                // type that fills it decides.
                let sized = match self.analysis.types.kind(*inner) {
                    TyKind::Param { .. } => !is_run(&target),
                    _ => match self.analysis.types.sized.get(inner) {
                        Some(&sized) => sized,
                        // No answer, so no layout: not a thin pointer by
                        // guess, nor a fat one.
                        None => return CTy::Unknown,
                    },
                };
                CTy::Ref {
                    mutable: *mutable,
                    inner: target,
                    sized,
                }
            }
            TyKind::Pointer { kind, inner } => CTy::Pointer {
                kind: *kind,
                inner: boxed(*inner),
            },
            TyKind::Named(def) => CTy::Named(*def),
            TyKind::Apply { def, args } => {
                // A call that makes no new type is the type it names.
                if let Some(Expansion::Alias(to)) = self.analysis.types.expansion(ty) {
                    return go(*to);
                }
                // A value not known here leaves the type unknown, which
                // no layout takes: never an argument dropped in silence.
                let args: Option<Vec<CArg>> = args
                    .iter()
                    .map(|a| self.concrete_arg(a, subst, depth))
                    .collect();
                match args {
                    Some(args) => self.call(*def, args.into(), depth),
                    None => CTy::Unknown,
                }
            }
            TyKind::Const(def) => match self.analysis.types.computed.get(def) {
                Some(&t) => go(t),
                None => CTy::Unknown,
            },
            TyKind::Param { def, index } => subst
                .params
                .get(&(*def, *index))
                .cloned()
                .unwrap_or(CTy::Unknown),
            TyKind::ConstParam { def, index } => match subst.consts.get(&(*def, *index)) {
                Some(CArg::Ty(t)) => t.clone(),
                Some(CArg::Type(t)) => go(*t),
                _ => CTy::Unknown,
            },
            TyKind::SelfTy(_) => subst.self_ty.clone().unwrap_or(CTy::Unknown),
            TyKind::Deferred(file, written) => self.projection(ty, (*file, *written), subst, depth),
            TyKind::Projection { base, name } => {
                let base = self.concrete_at(*base, subst, depth + 1);
                self.project(&base, *name, (subst.impl_def, None), subst)
            }
            TyKind::Constrained { base, .. } => go(*base),
            TyKind::Shape { kind, fields, .. } => {
                CTy::Shape(*kind, fields.iter().map(|f| (f.name, go(f.ty))).collect())
            }
            TyKind::Enum(variants, ..) => CTy::Enum(
                variants
                    .iter()
                    .map(|(name, payload)| (*name, payload.map(go)))
                    .collect(),
            ),
            TyKind::Routine { kind, params, ret } => CTy::Routine {
                kind: *kind,
                params: params.iter().map(|&t| go(t)).collect(),
                ret: boxed(*ret),
            },
            TyKind::Dyn(bounds, _) => CTy::Dyn(self.trait_defs(bounds).into()),
            TyKind::Error
            | TyKind::Inline(..)
            | TyKind::Bounds(_)
            | TyKind::Maybe(_)
            | TyKind::Var(_)
            | TyKind::Unknown => CTy::Unknown,
        }
    }

    /// The traits a list of bounds names, `A + B` flattened.
    fn trait_defs(&self, bounds: &[TyId]) -> Vec<DefId> {
        let mut out = Vec::new();
        for &b in bounds {
            match self.kind(b) {
                TyKind::Named(d) | TyKind::Apply { def: d, .. } => out.push(*d),
                TyKind::Constrained { base, .. } => out.extend(self.trait_defs(&[*base])),
                TyKind::Bounds(inner) => out.extend(self.trait_defs(inner)),
                _ => {}
            }
        }
        out
    }

    /// The value a value argument written in a type stands for here: what
    /// checking recorded, the instance's own parameter, or what checking
    /// evaluated an expression over a type-building `fn`'s parameters to
    /// for the arguments this instance has (Q44.10).
    fn written_value(&self, written: Written, subst: &Subst) -> Option<ConstValue> {
        let table = self.analysis.types;
        if let Some(value) = table.values.get(&written) {
            return Some(value.clone());
        }
        if let (Written::Expr(file, expr), Some(&def)) = (written, table.reads_params.get(&written))
        {
            return self.applied_value(file, expr, def, subst);
        }
        let res = match written {
            Written::Expr(file, expr) => self.analysis.resolution.exprs.get(&(file, expr)),
            Written::Path(file, ty) => self.analysis.resolution.types.get(&(file, ty)),
            Written::Count(n) => {
                return Some(ConstValue::usize(n.into()));
            }
            // Recorded in `values` if checking could evaluate it.
            Written::Applied(_) => return None,
        };
        match res.copied()? {
            Res::Local(Local::ConstParam { def, index }) => match subst.consts.get(&(def, index)) {
                Some(CArg::Const(v)) => Some(v.clone()),
                _ => None,
            },
            Res::Local(Local::GenericParam { def, index }) => {
                let n = *subst.values.get(&(def, index))?;
                Some(ConstValue::usize(n))
            }
            _ => None,
        }
    }

    /// A count written in a type, as a number.
    fn written(&self, written: Written, subst: &Subst) -> Option<u64> {
        // What checking evaluated: a literal, a `const`, or arithmetic on
        // them.
        if let Some(&n) = self.analysis.types.counts.get(&written) {
            return Some(n);
        }
        if let Written::Expr(file, expr) = written
            && let ExprKind::Lit(cyallo_hir::hir::LitKind::Int) = self.hir(file).expr(expr).kind
        {
            let span = self.hir(file).expr(expr).span;
            let bytes = self.program.file(file).source.bytes();
            let text = bytes.get(span.start as usize..span.end as usize)?;
            return IntLiteral::new(std::str::from_utf8(text).ok()?)
                .magnitude()
                .and_then(|v| u64::try_from(v).ok());
        }
        self.written_value(written, subst)?.number()
    }

    /// What checking evaluated the expression `expr`, written in the
    /// type-building `fn` `def`'s body over its parameters, to for a call
    /// with the arguments `subst` gives them (Q44.10).
    fn applied_value(
        &self,
        file: FileId,
        expr: ExprId,
        def: DefId,
        subst: &Subst,
    ) -> Option<ConstValue> {
        let table = self.analysis.types;
        let (id, _) = table.all_applied().find(|(_, applied)| {
            applied.file == file
                && applied.expr == expr
                && applied.def == def
                && (0u32..).zip(applied.args.iter()).all(|(i, arg)| {
                    subst
                        .consts
                        .get(&(def, i))
                        .is_some_and(|given| self.arg_is(arg, given))
                })
        })?;
        table.values.get(&Written::Applied(id)).cloned()
    }

    /// The argument `arg` of a type call or a trait, with `subst` put in;
    /// `None` if it is a value not known here.
    fn concrete_arg(&self, arg: &TyArg, subst: &Subst, depth: u32) -> Option<CArg> {
        match arg {
            TyArg::Ty(t) => Some(CArg::Ty(self.concrete_at(*t, subst, depth + 1))),
            TyArg::Value(w) => self.written_value(*w, subst).map(CArg::Const),
            TyArg::Region(_) => Some(CArg::Region),
        }
    }

    /// What the associated type path `ty`, written at `at`, means for an
    /// instance.
    fn projection(&self, ty: TyId, (file, at): (FileId, TypeId), subst: &Subst, depth: u32) -> CTy {
        let hir = self.hir(file);
        // What checking found: for a path on a type named outright, all
        // there is to say (Q54).
        let resolved = self.analysis.types.written_projections.get(&ty);
        let via = self.analysis.types.projection_traits.get(&ty).copied();
        let (base, name, via) = match hir.ty(at).kind {
            TypeKind::Qualified {
                self_ty,
                trait_ref,
                name,
            } => {
                if let Some(&to) = resolved {
                    return self.concrete_at(to, subst, depth + 1);
                }
                let written = |t| {
                    self.analysis
                        .types
                        .of(file, t)
                        .map_or(CTy::Unknown, |t| self.concrete_at(t, subst, depth + 1))
                };
                let trait_ty = self.analysis.types.of(file, trait_ref);
                (written(self_ty), name.name, trait_ty)
            }
            TypeKind::Path { path, .. } => {
                let segments = hir.list(path.segments);
                let (Some(first), Some(last)) = (segments.first(), segments.last()) else {
                    return CTy::Unknown;
                };
                let SegmentName::Ident(name) = last.name else {
                    return CTy::Unknown;
                };
                let base = match first.name {
                    SegmentName::SelfType => subst.self_ty.clone(),
                    SegmentName::Ident(param) => self.param_named(param, subst),
                    _ => None,
                };
                match (base, resolved) {
                    (Some(base), _) => (base, name, via),
                    (None, Some(&to)) => return self.concrete_at(to, subst, depth + 1),
                    (None, None) => return CTy::Unknown,
                }
            }
            _ => return CTy::Unknown,
        };
        self.project(&base, name, (subst.impl_def, via), subst)
    }

    /// The generic parameter named `name` in `subst`, by its name in HIR.
    fn param_named(&self, name: Symbol, subst: &Subst) -> Option<CTy> {
        subst.params.iter().find_map(|((def, index), ty)| {
            let hir = self.hir(def.file);
            let generics = match hir.item(def.item).kind {
                ItemKind::Impl { generics, .. } => generics,
                ItemKind::Routine(r) => r.generics,
                _ => return None,
            };
            match hir.list(generics).get(*index as usize)?.kind {
                cyallo_hir::hir::GenericParamKind::Type { name: n, .. } if n.name == name => {
                    Some(ty.clone())
                }
                _ => None,
            }
        })
    }

    /// The associated `const` `name` of `base`: the value of that `const`
    /// in the `impl` for it that has one (`prefer` first, if it is one).
    /// With `via`, a trait as written, only that trait's `impl`s taking
    /// its arguments, as `outer` has them, are asked.
    pub fn project(
        &self,
        base: &CTy,
        name: Symbol,
        (prefer, via): (Option<DefId>, Option<TyId>),
        outer: &Subst,
    ) -> CTy {
        let via = via.and_then(|t| self.asked_trait(t, outer));
        let impls = self.impls();
        let order = impls
            .iter()
            .filter(|e| Some(e.def) == prefer)
            .chain(
                impls
                    .iter()
                    .filter(|e| Some(e.def) != prefer && !self.is_blanket(e)),
            )
            .chain(
                impls
                    .iter()
                    .filter(|e| Some(e.def) != prefer && self.is_blanket(e)),
            );
        for entry in order {
            if via
                .as_ref()
                .is_some_and(|(trait_def, _)| entry.trait_def != Some(*trait_def))
            {
                continue;
            }
            let Some(value) = self.impl_const(entry.def, name) else {
                continue;
            };
            let asked = (entry.def, base.clone(), name);
            let projecting = &self.layouts.projecting;
            // Values that keep asking of bigger types name none.
            if projecting.borrow().len() > MAX_DEPTH as usize {
                return CTy::Unknown;
            }
            if projecting.borrow().contains(&asked) {
                continue;
            }
            let mut subst = Subst {
                impl_def: Some(entry.def),
                ..Subst::default()
            };
            let takes = |subst: &mut Subst| {
                via.as_ref().is_none_or(|(_, args)| {
                    self.trait_args_match(entry, |i| args.get(i as usize).cloned().flatten(), subst)
                })
            };
            if self.applies(&impls, entry, base, &mut subst) && takes(&mut subst) {
                subst.self_ty = Some(base.clone());
                projecting.borrow_mut().push(asked);
                let found = self.denoted(entry.def.file, value, &subst);
                projecting.borrow_mut().pop();
                return found;
            }
        }
        // A primitive's built-in operators give the primitive itself.
        match base {
            CTy::Prim(_) | CTy::Ranged(_) if self.program.name_is(name, "Output") => base.clone(),
            _ => CTy::Unknown,
        }
    }

    /// The trait `trait_ty` names.
    pub fn trait_named(&self, trait_ty: TyId) -> Option<DefId> {
        match self.kind(trait_ty) {
            TyKind::Named(def) | TyKind::Apply { def, .. } => Some(*def),
            TyKind::Constrained { base, .. } => self.trait_named(*base),
            _ => None,
        }
    }

    /// The trait `trait_ty` names and its arguments, as `subst` has them.
    fn asked_trait(&self, trait_ty: TyId, subst: &Subst) -> Option<(DefId, Vec<Option<CArg>>)> {
        match self.kind(trait_ty) {
            TyKind::Named(d) => Some((*d, Vec::new())),
            TyKind::Apply { def, args } => {
                // One not known here says nothing about the choice.
                let args = args
                    .iter()
                    .map(|a| self.concrete_arg(a, subst, 0))
                    .collect();
                Some((*def, args))
            }
            TyKind::Constrained { base, .. } => self.asked_trait(*base, subst),
            _ => None,
        }
    }

    /// True if `entry`'s self type is a parameter alone.
    pub fn is_blanket(&self, entry: &ImplEntry) -> bool {
        matches!(self.kind(entry.self_ty), TyKind::Param { .. })
    }

    /// True if `entry` is an `impl` for `self_ty`: the types match, and what
    /// that puts in its parameters implements what they are bound to.
    /// Fills `subst` with the parameters.
    pub fn applies(
        &self,
        impls: &[ImplEntry],
        entry: &ImplEntry,
        self_ty: &CTy,
        subst: &mut Subst,
    ) -> bool {
        self.applies_within(impls, entry, self_ty, subst, &mut Vec::new())
    }

    fn applies_within(
        &self,
        impls: &[ImplEntry],
        entry: &ImplEntry,
        self_ty: &CTy,
        subst: &mut Subst,
        asked: &mut Vec<(CTy, DefId)>,
    ) -> bool {
        if !self.bind(entry.self_ty, self_ty, subst) {
            return false;
        }
        let Some(required) = self.analysis.types.impl_requirements.get(&entry.def) else {
            return true;
        };
        required.iter().all(|&(index, trait_ty)| {
            let Some((trait_def, args)) = self.asked_trait(trait_ty, subst) else {
                return true;
            };
            // One the self type doesn't name is proven by the checker.
            subst
                .params
                .get(&(entry.def, index))
                .is_none_or(|ty| self.implements(impls, ty, (trait_def, &args), asked))
        })
    }

    /// True if `entry`'s trait arguments can be `given`, filling `subst`;
    /// one not given says nothing.
    pub fn trait_args_match(
        &self,
        entry: &ImplEntry,
        given: impl Fn(u32) -> Option<CArg>,
        subst: &mut Subst,
    ) -> bool {
        let Some(TyKind::Apply { args, .. }) = entry.trait_ty.map(|t| self.kind(t)) else {
            return true;
        };
        (0..)
            .zip(args.iter())
            .all(|(i, pat)| given(i).is_none_or(|actual| self.bind_arg(pat, &actual, subst)))
    }

    fn implements(
        &self,
        impls: &[ImplEntry],
        ty: &CTy,
        (trait_def, args): (DefId, &[Option<CArg>]),
        asked: &mut Vec<(CTy, DefId)>,
    ) -> bool {
        match ty {
            CTy::Unknown => return true,
            CTy::Dyn(traits) if traits.contains(&trait_def) => return true,
            CTy::Prim(p) if self.analysis.types.builtin_impls.contains(&(trait_def, *p)) => {
                return true;
            }
            CTy::Ranged(_) if self.analysis.types.ranged_impls.contains(&trait_def) => {
                return true;
            }
            _ => {}
        }
        if let Some(Some(CArg::Ty(source))) = args.first()
            && self.widens_from(ty, trait_def, source)
        {
            return true;
        }
        let question = (ty.clone(), trait_def);
        if asked.contains(&question) {
            return false;
        }
        asked.push(question);
        let found = impls
            .iter()
            .filter(|e| e.trait_def == Some(trait_def))
            .any(|e| {
                let mut subst = Subst::default();
                self.applies_within(impls, e, ty, &mut subst, asked)
                    && self.trait_args_match(
                        e,
                        |i| args.get(i as usize).cloned().flatten(),
                        &mut subst,
                    )
            });
        asked.pop();
        found
    }

    /// True if the built-in rule gives `ty` the trait `trait_def` made with
    /// `source`: `From`, one of the two a ranged integer, and every value
    /// of `source` one of `ty`'s (Q61.4).
    pub fn widens_from(&self, ty: &CTy, trait_def: DefId, source: &CTy) -> bool {
        self.analysis.lang.decl(LangDecl::From) == Some(trait_def)
            && source != ty
            && match (scalar_ty(source), scalar_ty(ty)) {
                (Some(from), Some(to)) => from.converts(to) == Converts::Fits,
                _ => false,
            }
    }

    /// The value of the `const` item `name` in the `impl` `def`.
    fn impl_const(&self, def: DefId, name: Symbol) -> Option<ExprId> {
        let hir = self.hir(def.file);
        let ItemKind::Impl { items, .. } = hir.item(def.item).kind else {
            return None;
        };
        hir.list(items)
            .iter()
            .find_map(|&item| match hir.item(item).kind {
                ItemKind::Const {
                    name: n,
                    value: Some(v),
                    ..
                } if n.name == name => Some(v),
                _ => None,
            })
    }

    /// The type an expression written as a type denotes, as `T` or
    /// `Option(T)` in `const Item = ..`.
    pub fn denoted(&self, file: FileId, expr: ExprId, subst: &Subst) -> CTy {
        self.denoted_at(file, expr, subst, 0)
    }

    fn denoted_at(&self, file: FileId, expr: ExprId, subst: &Subst, depth: u32) -> CTy {
        if depth > MAX_DEPTH {
            return CTy::Unknown;
        }
        let hir = self.hir(file);
        match hir.expr(expr).kind {
            ExprKind::Type(t) => match self.analysis.types.of(file, t) {
                Some(ty) => self.concrete_at(ty, subst, depth + 1),
                None => CTy::Unknown,
            },
            ExprKind::Tuple(items) => CTy::Tuple(
                hir.list(items)
                    .iter()
                    .map(|&e| self.denoted_at(file, e, subst, depth + 1))
                    .collect(),
            ),
            ExprKind::Path(_) => match self.analysis.resolution.exprs.get(&(file, expr)) {
                Some(&Res::Primitive(name)) => {
                    Prim::from_name(&self.program.name(name)).map_or(CTy::Unknown, CTy::Prim)
                }
                Some(&Res::Def(def)) => match self.analysis.types.const_type(def) {
                    Some(ty) => self.concrete_at(ty, subst, depth + 1),
                    None => CTy::Unknown,
                },
                Some(&Res::Local(Local::GenericParam { def, index })) => subst
                    .params
                    .get(&(def, index))
                    .cloned()
                    .unwrap_or(CTy::Unknown),
                Some(&Res::Local(Local::ConstParam { def, index })) => {
                    match subst.consts.get(&(def, index)) {
                        Some(CArg::Ty(t)) => t.clone(),
                        _ => CTy::Unknown,
                    }
                }
                _ => self.path_projection(file, expr, subst),
            },
            ExprKind::Call { callee, args } => {
                let Some(&Res::Def(def)) = self.analysis.resolution.exprs.get(&(file, callee))
                else {
                    return CTy::Unknown;
                };
                let args = hir
                    .list(args)
                    .iter()
                    .map(|&a| CArg::Ty(self.denoted_at(file, a, subst, depth + 1)))
                    .collect();
                self.call(def, args, depth + 1)
            }
            _ => CTy::Unknown,
        }
    }

    /// `I::Item` written as an expression.
    fn path_projection(&self, file: FileId, expr: ExprId, subst: &Subst) -> CTy {
        let hir = self.hir(file);
        let ExprKind::Path(cyallo_hir::hir::PathRef::Written(path)) = hir.expr(expr).kind else {
            return CTy::Unknown;
        };
        let segments = hir.list(path.segments);
        let (Some(first), Some(last)) = (segments.first(), segments.last()) else {
            return CTy::Unknown;
        };
        let (SegmentName::Ident(param), SegmentName::Ident(name)) = (first.name, last.name) else {
            return CTy::Unknown;
        };
        match self.param_named(param, subst) {
            Some(base) => self.project(&base, name, (None, None), subst),
            None => CTy::Unknown,
        }
    }

    /// Every `impl` in the program.
    pub fn impls(&self) -> Vec<ImplEntry> {
        let mut out = Vec::new();
        for info in &self.analysis.resolution.impls {
            let hir = self.hir(info.def.file);
            let ItemKind::Impl {
                self_ty, trait_ref, ..
            } = hir.item(info.def.item).kind
            else {
                continue;
            };
            let Some(self_ty) = self.analysis.types.of(info.def.file, self_ty) else {
                continue;
            };
            let trait_ty = trait_ref.and_then(|t| self.analysis.types.of(info.def.file, t));
            out.push(ImplEntry {
                def: info.def,
                self_ty,
                trait_def: trait_ty.and_then(|t| self.trait_named(t)),
                trait_ty,
            });
        }
        out
    }

    /// Matches an array pattern's length, written `len`, against an
    /// array's, `actual`: a length that names a `const` parameter, as `N`
    /// in `fn first[N: usize](a: [N]T)`, is filled with it. False if they
    /// can't match.
    fn bind_len(&self, len: Written, actual: Option<u64>, subst: &mut Subst) -> bool {
        // A length not known here matches any.
        let Some(n) = actual else {
            return true;
        };
        self.bind_value(len, &ConstValue::usize(n), subst)
    }

    /// Matches a value a pattern writes, an array's length or a call's
    /// argument, against `actual`: a parameter takes it, and anything else
    /// must come to it. False where what is written can't be evaluated, so
    /// no `impl` is chosen by guess.
    fn bind_value(&self, pat: Written, actual: &ConstValue, subst: &mut Subst) -> bool {
        match self.param_of(pat) {
            Some(&Res::Local(Local::ConstParam { def, index })) => {
                match subst.consts.get(&(def, index)) {
                    Some(CArg::Const(known)) => known == actual,
                    Some(CArg::Ty(_) | CArg::Type(_) | CArg::Region) => false,
                    None => {
                        let value = CArg::Const(actual.clone());
                        subst.consts.insert((def, index), value);
                        true
                    }
                }
            }
            Some(&Res::Local(Local::GenericParam { def, index })) => actual
                .number()
                .is_some_and(|n| *subst.values.entry((def, index)).or_insert(n) == n),
            _ => match self.written_value(pat, subst) {
                Some(known) => known == *actual,
                // A count checking kept, or a literal.
                None => self
                    .written(pat, subst)
                    .is_some_and(|n| actual.number() == Some(n)),
            },
        }
    }

    /// Matches an argument of a pattern's call against the call's, filling
    /// `subst` with what the pattern's parameters must be.
    pub fn bind_arg(&self, pat: &TyArg, actual: &CArg, subst: &mut Subst) -> bool {
        self.bind_arg_at(pat, actual, subst, 0)
    }

    fn bind_arg_at(&self, pat: &TyArg, actual: &CArg, subst: &mut Subst, depth: u32) -> bool {
        match (pat, actual) {
            (TyArg::Ty(p), CArg::Ty(a)) => self.bind_at(*p, a, subst, depth),
            (TyArg::Ty(p), CArg::Type(a)) => p == a,
            (TyArg::Value(w), CArg::Const(v)) => self.bind_value(*w, v, subst),
            // A lifetime, or an argument the body doesn't use.
            (TyArg::Region(_), _) | (_, CArg::Region) => true,
            (TyArg::Ty(_), CArg::Const(_)) | (TyArg::Value(_), CArg::Ty(_) | CArg::Type(_)) => {
                false
            }
        }
    }

    /// What the path written as `value` names, if it is a path.
    fn param_of(&self, value: Written) -> Option<&Res> {
        match value {
            Written::Expr(file, expr) => self.analysis.resolution.exprs.get(&(file, expr)),
            Written::Path(file, ty) => self.analysis.resolution.types.get(&(file, ty)),
            Written::Count(_) | Written::Applied(_) => None,
        }
    }

    /// Matches the pattern `pat` against `actual`, filling `subst` with what
    /// its parameters must be. False if they can't match.
    pub fn bind(&self, pat: TyId, actual: &CTy, subst: &mut Subst) -> bool {
        self.bind_at(pat, actual, subst, 0)
    }

    fn bind_at(&self, pat: TyId, actual: &CTy, subst: &mut Subst, depth: u32) -> bool {
        if depth > MAX_DEPTH || *actual == CTy::Unknown {
            return true;
        }
        let sub = |p: TyId, a: &CTy, s: &mut Subst| self.bind_at(p, a, s, depth + 1);
        // A call that makes no new type matches as the type it names.
        let pat = self.analysis.types.named(pat);
        match (self.kind(pat), actual) {
            (TyKind::Param { def, index }, _) => match subst.params.get(&(*def, *index)) {
                Some(known) => known == actual,
                None => {
                    subst.params.insert((*def, *index), actual.clone());
                    true
                }
            },
            (TyKind::ConstParam { def, index }, _) => match subst.consts.get(&(*def, *index)) {
                Some(CArg::Ty(known)) => known == actual,
                Some(_) => false,
                None => {
                    subst
                        .consts
                        .insert((*def, *index), CArg::Ty(actual.clone()));
                    true
                }
            },
            (TyKind::SelfTy(_), _) => match &subst.self_ty {
                Some(known) => known == actual,
                None => {
                    subst.self_ty = Some(actual.clone());
                    true
                }
            },
            (TyKind::Prim(p), CTy::Prim(q)) => p == q,
            (TyKind::Ranged(p), CTy::Ranged(q)) => *p == **q,
            (TyKind::InRange { .. }, _) => match self.analysis.types.expansion(pat) {
                Some(&Expansion::Alias(to)) => sub(to, actual, subst),
                _ => false,
            },
            (TyKind::Literal(_), CTy::Prim(_) | CTy::Ranged(_)) => true,
            (TyKind::Tuple(items), CTy::Tuple(actuals)) => {
                items.len() == actuals.len()
                    && items
                        .iter()
                        .zip(actuals.iter())
                        .all(|(&p, a)| sub(p, a, subst))
            }
            (
                TyKind::Ref { mutable, inner, .. },
                CTy::Ref {
                    mutable: m,
                    inner: a,
                    ..
                },
            ) => (!*mutable || *m) && sub(*inner, a, subst),
            (TyKind::Pointer { kind, inner }, CTy::Pointer { kind: k, inner: a }) => {
                kind == k && sub(*inner, a, subst)
            }
            // An array unsizes to a slice behind a reference.
            (TyKind::Slice(e), CTy::Slice(a) | CTy::Array { elem: a, .. }) => sub(*e, a, subst),
            (TyKind::Array { elem, len }, CTy::Array { elem: a, len: n }) => {
                self.bind_len(*len, *n, subst) && sub(*elem, a, subst)
            }
            (TyKind::Named(d), CTy::Named(a)) => d == a,
            // A record or enum written in place, as a parameter's type.
            (TyKind::Shape { kind, fields, .. }, CTy::Shape(k, actuals)) => {
                kind == k
                    && fields.len() == actuals.len()
                    && fields
                        .iter()
                        .zip(actuals.iter())
                        .all(|(f, (name, a))| f.name == *name && sub(f.ty, a, subst))
            }
            (TyKind::Enum(variants, ..), CTy::Enum(actuals)) => {
                variants.len() == actuals.len()
                    && variants.iter().zip(actuals.iter()).all(|((n, p), (m, a))| {
                        n == m
                            && match (p, a) {
                                (Some(p), Some(a)) => sub(*p, a, subst),
                                (None, None) => true,
                                _ => false,
                            }
                    })
            }
            (TyKind::Apply { def, args }, CTy::Apply(a_def, a_args)) => {
                def == a_def
                    && args.len() == a_args.len()
                    && args
                        .iter()
                        .zip(a_args.iter())
                        .all(|(p, a)| self.bind_arg_at(p, a, subst, depth + 1))
            }
            (
                TyKind::Routine { params, ret, .. },
                CTy::Routine {
                    params: ps, ret: r, ..
                },
            ) => {
                params.len() == ps.len()
                    && params.iter().zip(ps.iter()).all(|(&p, a)| sub(p, a, subst))
                    && sub(*ret, r, subst)
            }
            // `<A as It>::Item` in an `impl`'s header is one type, not any.
            // One through a parameter is opaque here, and matches as the
            // rest below do.
            (TyKind::Deferred(..), _) => match self.analysis.types.written_projections.get(&pat) {
                Some(&to) if !matches!(self.kind(to), TyKind::Projection { .. }) => {
                    sub(to, actual, subst)
                }
                _ => true,
            },
            (
                TyKind::Unknown
                | TyKind::Error
                | TyKind::Var(_)
                | TyKind::Constrained { .. }
                | TyKind::Const(_)
                | TyKind::Dyn(..)
                | TyKind::Bounds(_)
                | TyKind::Maybe(_)
                | TyKind::Inline(..),
                _,
            ) => true,
            _ => false,
        }
    }

    /// `ty` as Cyallo writes it.
    pub fn show(&self, ty: &CTy) -> String {
        self.written_as(ty, &|def| self.name(def))
    }

    /// [`Self::show`], with every item's full path.
    pub fn show_qualified(&self, ty: &CTy) -> String {
        self.written_as(ty, &|def| self.path(def))
    }

    /// The full path of the item `def`.
    pub fn path(&self, def: DefId) -> String {
        cyallo_air::paths::item_path(self.program, self.analysis.resolution, def)
    }

    fn written_as(&self, ty: &CTy, item: &dyn Fn(DefId) -> String) -> String {
        let show = |t: &CTy| self.written_as(t, item);
        match ty {
            CTy::Prim(p) => p.name().to_owned(),
            CTy::Ranged(range) => range.to_string(),
            CTy::Tuple(items) => {
                let parts: Vec<String> = items.iter().map(show).collect();
                format!("({})", parts.join(", "))
            }
            CTy::Named(def) => item(*def),
            CTy::Apply(def, args) => {
                let parts: Vec<String> = args
                    .iter()
                    .filter_map(|a| match a {
                        CArg::Ty(t) => Some(show(t)),
                        CArg::Const(v) => Some(v.to_string()),
                        CArg::Type(t) => Some(show(&self.concrete(*t, &Subst::default()))),
                        CArg::Region => None,
                    })
                    .collect();
                format!("{}({})", item(*def), parts.join(", "))
            }
            CTy::Ref { mutable, inner, .. } => {
                format!("&{}{}", if *mutable { "mut " } else { "" }, show(inner))
            }
            CTy::Pointer { kind, inner } => format!("{} {}", pointer_word(*kind), show(inner)),
            CTy::Array { elem, len } => match len {
                Some(n) => format!("[{n}]{}", show(elem)),
                None => format!("[_]{}", show(elem)),
            },
            CTy::Slice(elem) => format!("[]{}", show(elem)),
            CTy::Shape(..) => "record { .. }".to_owned(),
            CTy::Enum(..) => "enum { .. }".to_owned(),
            CTy::Routine { .. } => "fn(..)".to_owned(),
            CTy::Dyn(traits) => {
                let names: Vec<String> = traits.iter().map(|&d| item(d)).collect();
                format!("dyn {}", names.join(" + "))
            }
            CTy::Unknown => "_".to_owned(),
        }
    }

    /// The structure a named type or call has: its record fields or enum
    /// variants, with its arguments in.
    pub fn expand(&self, ty: &CTy) -> Option<CTy> {
        match ty {
            CTy::Shape(..) | CTy::Enum(_) => Some(ty.clone()),
            CTy::Named(def) => {
                let hir = self.hir(def.file);
                let ItemKind::Const {
                    value: Some(value), ..
                } = hir.item(def.item).kind
                else {
                    return None;
                };
                let ExprKind::Type(t) = hir.expr(value).kind else {
                    return None;
                };
                let body = self.analysis.types.of(def.file, t)?;
                Some(self.concrete(body, &Subst::default()))
            }
            CTy::Apply(def, args) => match self.call_body(*def, args, 0)? {
                CallBody::Builds { body, subst } => Some(self.concrete(body, &subst)),
                CallBody::Names(_) => None,
            },
            _ => None,
        }
    }
}

/// What a call of a type-building `fn` gives, for some arguments.
enum CallBody {
    /// A record or enum the call builds, a type of its own: its structure,
    /// made concrete with `subst` only when asked for, since a recursive
    /// type's fields hold calls of it again.
    Builds { body: TyId, subst: Subst },
    /// A type that already exists, which the call is.
    Names(CTy),
}

impl Types<'_> {
    /// The call `def(args)`: the type it names, or the type it builds.
    fn call(&self, def: DefId, args: Arc<[CArg]>, depth: u32) -> CTy {
        match self.call_body(def, &args, depth) {
            Some(CallBody::Names(ty)) => ty,
            _ => CTy::Apply(def, self.used_args(def, args)),
        }
    }

    /// `args` with each argument `def`'s body doesn't use left out, as a
    /// lifetime is: it isn't part of the type (Q46.1), so `Pair(i32, u8)`
    /// and `Pair(i32, bool)` are one type when the body uses only the
    /// first.
    fn used_args(&self, def: DefId, args: Arc<[CArg]>) -> Arc<[CArg]> {
        let table = self.analysis.types;
        if (0..args.len()).all(|i| table.body_uses(def, i)) {
            return args;
        }
        args.iter()
            .enumerate()
            .map(|(i, arg)| {
                if table.body_uses(def, i) {
                    arg.clone()
                } else {
                    CArg::Region
                }
            })
            .collect()
    }

    /// What `def(args)` gives: `None` for a `#[cyallo::runtime]` type,
    /// one that couldn't be told, or a trait or world.
    fn call_body(&self, def: DefId, args: &[CArg], depth: u32) -> Option<CallBody> {
        if depth > MAX_DEPTH {
            return None;
        }
        let hir = self.hir(def.file);
        let ItemKind::Routine(r) = hir.item(def.item).kind else {
            return None;
        };
        let ExprKind::Block {
            stmts,
            tail: Some(tail),
            ..
        } = hir.expr(r.body?).kind
        else {
            return None;
        };
        let mut subst = Subst::default();
        for (i, arg) in args.iter().enumerate() {
            subst.consts.insert((def, to_u32(i)), arg.clone());
        }
        if hir.list(stmts).is_empty() {
            match hir.expr(tail).kind {
                ExprKind::Type(t) => {
                    let body = self.analysis.types.of(def.file, t)?;
                    return match self.kind(body) {
                        TyKind::Shape { .. } | TyKind::Enum(..) => {
                            Some(CallBody::Builds { body, subst })
                        }
                        TyKind::Inline(..) => None,
                        _ => Some(CallBody::Names(self.concrete_at(body, &subst, depth + 1))),
                    };
                }
                ExprKind::Path(_) | ExprKind::Call { .. } | ExprKind::Tuple(_) => {
                    let ty = self.denoted_at(def.file, tail, &subst, depth + 1);
                    if ty != CTy::Unknown {
                        return Some(CallBody::Names(ty));
                    }
                }
                _ => {}
            }
        }
        // A body that runs: what checking made, for the instance with
        // these arguments.
        match self.checked(def, args)? {
            Expansion::Nominal { body, .. } => Some(CallBody::Builds {
                body: *body,
                subst: Subst::default(),
            }),
            Expansion::Alias(to) => Some(CallBody::Names(self.concrete_at(
                *to,
                &Subst::default(),
                depth + 1,
            ))),
            Expansion::Native | Expansion::Stuck => None,
        }
    }

    /// What checking expanded `def(args)` to, for a type-building `fn`
    /// whose body runs (Q44.8): the instance among those it expanded whose
    /// arguments are `args`, as values.
    fn checked(&self, def: DefId, args: &[CArg]) -> Option<&Expansion> {
        let table = self.analysis.types;
        let ty = *table
            .instances
            .get(&def)?
            .iter()
            .find(|&&ty| self.has_args(ty, args))?;
        table.expansions.get(&ty)
    }

    /// True if the call `ty` that checking made has `args` as its arguments.
    fn has_args(&self, ty: TyId, args: &[CArg]) -> bool {
        let table = self.analysis.types;
        let TyKind::Apply { args: written, .. } = table.kind(ty) else {
            return false;
        };
        written.len() == args.len() && written.iter().zip(args).all(|(w, a)| self.arg_is(w, a))
    }

    /// True if the argument `written` checking made is `arg`.
    fn arg_is(&self, written: &TyArg, arg: &CArg) -> bool {
        match (written, arg) {
            (TyArg::Value(w), CArg::Const(v)) => match self.analysis.types.values.get(w) {
                Some(known) => known == v,
                None => self.written_value(*w, &Subst::default()).as_ref() == Some(v),
            },
            (TyArg::Ty(t), CArg::Ty(c)) => self.concrete(*t, &Subst::default()) == *c,
            (TyArg::Ty(t), CArg::Type(c)) => t == c,
            // A lifetime, or an argument the body doesn't use.
            (_, CArg::Region) => true,
            _ => false,
        }
    }
}

use cyallo_lexer::error::to_offset as to_u32;

/// How a pointer of kind `kind` is written, before what it points to.
fn pointer_word(kind: PointerKind) -> &'static str {
    match kind {
        PointerKind::Gc => "gc",
        PointerKind::Rc => "rc",
        PointerKind::WeakGc => "weak gc",
        PointerKind::WeakRc => "weak rc",
        PointerKind::PinnedGc => "pinned gc",
        PointerKind::IndirectGc => "indirect gc",
        PointerKind::FrozenGc => "frozen gc",
        PointerKind::GcRef => "gc ref",
        PointerKind::FrozenGcRef => "frozen gc ref",
    }
}

/// `ty` as a primitive or a ranged integer, if it is one.
fn scalar_ty(ty: &CTy) -> Option<ScalarTy> {
    match *ty {
        CTy::Prim(prim) => Some(ScalarTy::Prim(prim)),
        CTy::Ranged(ref range) => Some(ScalarTy::Ranged(**range)),
        _ => None,
    }
}
