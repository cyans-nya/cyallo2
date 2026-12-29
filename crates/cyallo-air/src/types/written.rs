//! Stage 1: each type written in the program, and each item's signature, into
//! the table.

use super::{
    AirError, Arc, ArgKind, Builder, ConstArg, ConstClass, DefId, ExprId, ExprKind, FieldTy,
    FileId, GenericParamKind, GenericSig, ItemKind, List, Local, NominalKind, ParamKind, ParamSig,
    PointerKind, Prim, Region, Res, RoutineSig, ShapeKind, Slot, Span, Symbol, TyArg, TyId, TyKind,
    TypeArgUse, TypeId, TypeKind, Wanted, Written, generics_of, span_text, to_index,
};
use crate::program::Program;
use crate::reasons::Hider;
use crate::resolve::Resolution;
use rustc_hash::FxHashMap as HashMap;

impl<'a> Builder<'a> {
    pub(super) fn ty(&mut self, file: FileId, ty: TypeId) -> TyId {
        if let Some(found) = self.table.of(file, ty) {
            return found;
        }
        let kind = self.ty_kind(file, ty);
        let id = match kind {
            Some(kind) => self.table.intern(kind),
            None => self.error(),
        };
        self.table.written.insert((file, ty), id);
        id
    }

    pub(super) fn types(&mut self, file: FileId, list: List<TypeId>) -> Arc<[TyId]> {
        let ids = self.hir(file).list(list);
        ids.iter().map(|&t| self.ty(file, t)).collect()
    }

    pub(super) fn opt_ty(&mut self, file: FileId, ty: Option<TypeId>) -> TyId {
        match ty {
            Some(ty) => self.ty(file, ty),
            None => self.unit(),
        }
    }

    pub(super) fn ty_kind(&mut self, file: FileId, id: TypeId) -> Option<TyKind> {
        let ty = *self.hir(file).ty(id);
        let kind = match ty.kind {
            TypeKind::Error => return None,
            TypeKind::Path {
                args, constraints, ..
            } => {
                let base = self.path_type(file, id, args, ty.span)?;
                let constraints = self.hir(file).list(constraints);
                if constraints.is_empty() {
                    return Some(base);
                }
                let base = self.table.intern(base);
                let constraints = constraints
                    .iter()
                    .map(|c| (c.name.name, self.ty(file, c.ty)))
                    .collect();
                TyKind::Constrained { base, constraints }
            }
            TypeKind::Tuple(items) => TyKind::Tuple(self.types(file, items)),
            TypeKind::Array { elem, len } => {
                let len = Written::Expr(file, len);
                self.slots.insert(len, Slot::Length);
                self.note_reads(len);
                TyKind::Array {
                    elem: self.ty(file, elem),
                    len,
                }
            }
            TypeKind::Slice(elem) => TyKind::Slice(self.ty(file, elem)),
            TypeKind::Ranged { base, start, end } => {
                let base = self.ty(file, base);
                let mut end_of = |end: Option<ExprId>| {
                    end.map(|end| {
                        let end = Written::Expr(file, end);
                        self.slots.insert(end, Slot::RangeEnd(base));
                        self.note_reads(end);
                        end
                    })
                };
                TyKind::InRange {
                    base,
                    start: end_of(start),
                    end: end_of(end),
                }
            }
            TypeKind::Ref {
                lifetime,
                mutable,
                inner,
            } => TyKind::Ref {
                region: lifetime.map_or(Region::Elided, |l| self.region(file, l.span)),
                mutable,
                inner: self.ty(file, inner),
            },
            TypeKind::Pointer { kind, inner } => TyKind::Pointer {
                kind,
                inner: self.ty(file, inner),
            },
            TypeKind::Dyn { traits, lifetime } => {
                let region = lifetime.map_or(Region::Elided, |l| self.region(file, l.span));
                let inner = self.ty(file, traits);
                match self.table.kind(inner).clone() {
                    TyKind::Bounds(bounds) => TyKind::Dyn(bounds, region),
                    _ => TyKind::Dyn(Arc::from([inner]), region),
                }
            }
            TypeKind::Bounds(list) => TyKind::Bounds(self.types(file, list)),
            TypeKind::Maybe(inner) => TyKind::Maybe(self.ty(file, inner)),
            TypeKind::Qualified {
                self_ty, trait_ref, ..
            } => {
                self.ty(file, self_ty);
                self.ty(file, trait_ref);
                TyKind::Deferred(file, id)
            }
            TypeKind::Shape {
                kind,
                gives_up,
                fields,
                open,
                ..
            } => {
                let given_up = self.given_up(file, gives_up);
                let fields = self.hir(file).list(fields);
                TyKind::Shape {
                    kind,
                    // A record written here is a type of its own; an
                    // object or view is its fields.
                    site: (kind == ShapeKind::Record).then_some((file, id)),
                    given_up,
                    fields: fields
                        .iter()
                        .map(|f| FieldTy {
                            name: f.name.name,
                            ty: self.ty(file, f.ty),
                            optional: f.optional,
                        })
                        .collect(),
                    open,
                }
            }
            TypeKind::Enum {
                gives_up, variants, ..
            } => {
                let given_up = self.given_up(file, gives_up);
                let variants = self.hir(file).list(variants);
                TyKind::Enum(
                    variants
                        .iter()
                        .map(|v| (v.name.name, v.payload.map(|p| self.ty(file, p))))
                        .collect(),
                    given_up,
                    Some((file, id)),
                )
            }
            TypeKind::Trait { supertraits, .. } => {
                self.types(file, supertraits);
                TyKind::Inline(file, id)
            }
            TypeKind::World(_) => TyKind::Inline(file, id),
            TypeKind::Routine { kind, params, ret } => TyKind::Routine {
                kind,
                params: self.types(file, params),
                ret: self.opt_ty(file, ret),
            },
        };
        Some(kind)
    }

    pub(super) fn region(&mut self, file: FileId, span: Span) -> Region {
        let text = span_text(self.program, file, span);
        if text == "'_" {
            return Region::Anonymous;
        }
        match self.program.intern(&text) {
            Some(name) => Region::Named(name),
            None => Region::Anonymous,
        }
    }

    /// A path type, `a::B` or `List(i32)`, at `id`. `None` if it names no
    /// type, which is reported.
    pub(super) fn path_type(
        &mut self,
        file: FileId,
        id: TypeId,
        args: Option<List<ConstArg>>,
        span: Span,
    ) -> Option<TyKind> {
        // Unresolved names were reported by name resolution.
        let res = *self.resolution.types.get(&(file, id))?;
        let kind = match res {
            Res::Primitive(_) if self.goes_on(file, id) => TyKind::Deferred(file, id),
            Res::Primitive(name) => TyKind::Prim(self.primitives.get(&name).copied()?),
            Res::Def(def) => match self.hir(def.file).item(def.item).kind {
                ItemKind::Const { .. } => match self.const_type(def) {
                    Some(ty) => self.table.kind(ty).clone(),
                    None => return self.not_a_type(file, span, Hider::Value),
                },
                // `impl Copy for Pair {}`: the `fn` alone, every instance.
                // Any other `impl` naming it so is reported with markers.
                ItemKind::Routine(_)
                    if args.is_none()
                        && self.bare_impl_selves.contains(&(file, id))
                        && self.builds_type(def) =>
                {
                    TyKind::Named(def)
                }
                ItemKind::Routine(_) if self.builds_type(def) => {
                    let args = self.args(file, def, args, span);
                    return Some(TyKind::Apply {
                        def,
                        args: args.into(),
                    });
                }
                ItemKind::Routine(_) => return self.not_a_type(file, span, Hider::Routine),
                _ => return self.not_a_type(file, span, Hider::Item),
            },
            Res::Local(Local::GenericParam { def, index }) => {
                if !self.generic_is_type(def, index) {
                    return self.not_a_type(file, span, Hider::Parameter);
                }
                TyKind::Param { def, index }
            }
            Res::Local(Local::ConstParam { def, index }) => {
                if !self.const_param_is_type(def, index) {
                    return self.not_a_type(file, span, Hider::Parameter);
                }
                TyKind::ConstParam { def, index }
            }
            Res::SelfType => TyKind::SelfTy(None),
            Res::Deferred { .. } => TyKind::Deferred(file, id),
            // Desugared code names lang items; no type does.
            Res::Lang(_) => return None,
            Res::Local(Local::Binding { .. }) | Res::SelfValue => {
                return self.not_a_type(file, span, Hider::Binding);
            }
            Res::Variant { .. } => return self.not_a_type(file, span, Hider::Variant),
            Res::Module(_) => return self.not_a_type(file, span, Hider::Module),
            Res::Component(_) => return self.not_a_type(file, span, Hider::Component),
        };
        if args.is_some() {
            self.errors
                .extend([AirError::ArgumentsOnType { file, span }]);
        }
        Some(kind)
    }

    /// True if the path at `id` names something inside what it starts
    /// with, as `i64::Output`.
    fn goes_on(&self, file: FileId, id: TypeId) -> bool {
        matches!(
            self.hir(file).ty(id).kind,
            TypeKind::Path { path, .. } if self.hir(file).list(path.segments).len() > 1
        )
    }

    /// Reports that the path at `span`, which names a `hider`, names no
    /// type: as hiding a built-in type when its text is one's name.
    pub(super) fn not_a_type(&mut self, file: FileId, span: Span, hider: Hider) -> Option<TyKind> {
        let bytes = self.program.file(file).source.bytes();
        let shadows = bytes
            .get(span.start as usize..span.end as usize)
            .and_then(|text| std::str::from_utf8(text).ok())
            .and_then(|text| self.program.intern(text))
            .is_some_and(|name| self.primitives.contains_key(&name));
        self.errors.extend([if shadows {
            AirError::ShadowedPrimitive { file, span, hider }
        } else {
            AirError::NotAType { file, span }
        }]);
        None
    }

    /// Notes in [`super::TypeTable::reads_params`] the routine whose
    /// parameters `written`, a value written in a type, computes from, if
    /// it does: `N as usize` in `[N as usize]u8` does, while `N` alone is
    /// the parameter itself, which expanding a call puts the argument in
    /// for (Q44.10).
    fn note_reads(&mut self, written: Written) {
        let Written::Expr(file, expr) = written else {
            return;
        };
        if matches!(
            self.resolution.exprs.get(&(file, expr)),
            Some(Res::Local(
                Local::ConstParam { .. } | Local::GenericParam { .. }
            ))
        ) {
            return;
        }
        let span = self.hir(file).expr(expr).span;
        let Some(uses) = self.param_uses.get(&file) else {
            return;
        };
        let from = uses.partition_point(|(at, _)| at.start < span.start);
        let inside = uses[from..]
            .iter()
            .take_while(|(at, _)| at.start < span.end)
            .find(|(at, _)| at.end <= span.end);
        if let Some(&(_, def)) = inside {
            self.table.reads_params.insert(written, def);
        }
    }

    /// The arguments of a call of the type-building routine `def`,
    /// checked against its parameters.
    pub(super) fn args(
        &mut self,
        file: FileId,
        def: DefId,
        args: Option<List<ConstArg>>,
        span: Span,
    ) -> Vec<TyArg> {
        let wanted = self.wanted(def);
        let args = args.map(|a| self.hir(file).list(a)).unwrap_or_default();
        if args.len() != wanted.len() {
            self.errors.extend([AirError::TypeArgumentCount {
                file,
                span,
                expected: to_index(wanted.len()),
                found: to_index(args.len()),
            }]);
        }
        args.iter()
            .enumerate()
            .map(|(i, &arg)| {
                let want = wanted.get(i).copied();
                self.arg(file, (def, to_index(i)), arg, want)
            })
            .collect()
    }

    /// Argument `param` of a type-building call, as written.
    pub(super) fn arg(
        &mut self,
        file: FileId,
        param: (DefId, u32),
        arg: ConstArg,
        want: Option<Wanted>,
    ) -> TyArg {
        let (def, index) = param;
        let found = match arg {
            ConstArg::Lifetime(lifetime) => {
                let region = self.region(file, lifetime.span);
                (Wanted::Lifetime, TyArg::Region(region), lifetime.span)
            }
            ConstArg::Expr(expr) => {
                let written = Written::Expr(file, expr);
                // A value where something else is wanted is reported below.
                if want == Some(Wanted::Value) {
                    self.slots.insert(written, Slot::Arg(def, index));
                    self.note_reads(written);
                }
                (
                    Wanted::Value,
                    TyArg::Value(written),
                    self.hir(file).expr(expr).span,
                )
            }
            ConstArg::Type(ty) => {
                let span = self.hir(file).ty(ty).span;
                // A path may name a value, as `N` in `Buf(N)` does.
                if want == Some(Wanted::Value) && self.names_value(file, ty) {
                    self.values.insert((file, ty));
                    let written = Written::Path(file, ty);
                    self.slots.insert(written, Slot::Arg(def, index));
                    (Wanted::Value, TyArg::Value(written), span)
                } else {
                    (Wanted::Type, TyArg::Ty(self.ty(file, ty)), span)
                }
            }
        };
        let (kind, arg, span) = found;
        if let (Some(Wanted::Type), TyArg::Ty(ty)) = (want, &arg) {
            self.type_args.push(TypeArgUse {
                file,
                span,
                def,
                index,
                ty: *ty,
            });
        }
        if let Some(want) = want
            && want != kind
        {
            self.errors.extend([AirError::TypeArgumentKind {
                file,
                span,
                expected: match want {
                    Wanted::Type => ArgKind::Type,
                    Wanted::Value => ArgKind::Value,
                    Wanted::Lifetime => ArgKind::Lifetime,
                },
            }]);
        }
        arg
    }

    /// True if the path type `ty` names a value rather than a type: a
    /// value `const`, or a parameter that stands for a value.
    pub(super) fn names_value(&mut self, file: FileId, ty: TypeId) -> bool {
        match self.resolution.types.get(&(file, ty)).copied() {
            Some(Res::Def(def)) => {
                matches!(
                    self.hir(def.file).item(def.item).kind,
                    ItemKind::Const { .. }
                ) && self.const_class(def) == ConstClass::Value
            }
            Some(Res::Local(Local::GenericParam { def, index })) => {
                !self.generic_is_type(def, index)
            }
            Some(Res::Local(Local::ConstParam { def, index })) => {
                !self.const_param_is_type(def, index)
            }
            Some(Res::Local(Local::Binding { .. })) => true,
            // An enum's variant, as `Mode::Fast` in `T(Mode::Fast)`.
            Some(Res::Variant { .. }) => true,
            _ => false,
        }
    }

    /// What each parameter of the type-building routine `def` takes.
    pub(super) fn wanted(&mut self, def: DefId) -> Vec<Wanted> {
        let ItemKind::Routine(routine) = self.hir(def.file).item(def.item).kind else {
            return Vec::new();
        };
        let params = self.hir(def.file).list(routine.params);
        params
            .iter()
            .enumerate()
            .filter_map(|(i, param)| match param.kind {
                ParamKind::Lifetime(_) => Some(Wanted::Lifetime),
                ParamKind::Const { .. } => Some(if self.const_param_is_type(def, to_index(i)) {
                    Wanted::Type
                } else {
                    Wanted::Value
                }),
                ParamKind::Value { .. } => Some(Wanted::Value),
                ParamKind::SelfShort(_) | ParamKind::SelfTyped(_) => None,
            })
            .collect()
    }

    /// True if the routine `def` is a type-building `fn`: it returns
    /// `type` from `const` parameters only, so a call of it is a type,
    /// known by the `fn` and its arguments (Q26). One that takes a type as
    /// an ordinary parameter, `fn without(t: type, m: constraint) -> type`,
    /// is a routine on type values instead: a call of it runs.
    pub(super) fn builds_type(&self, def: DefId) -> bool {
        let hir = self.hir(def.file);
        let ItemKind::Routine(routine) = hir.item(def.item).kind else {
            return false;
        };
        let consts_only = hir
            .list(routine.params)
            .iter()
            .all(|p| matches!(p.kind, ParamKind::Const { .. } | ParamKind::Lifetime(_)));
        consts_only
            && routine.ret.is_some_and(|ret| {
                self.is_type_type(def.file, ret) || self.is_prim(def.file, ret, Prim::Constraint)
            })
    }

    /// True if `ty` is a path that names the primitive `prim`, by its own
    /// name or a `const`'s.
    pub(super) fn is_prim(&self, file: FileId, ty: TypeId, prim: Prim) -> bool {
        let res = self.resolution.types.get(&(file, ty)).copied();
        matches!(
            res.map(|res| self.followed(res)),
            Some(Res::Primitive(name)) if self.primitives.get(&name) == Some(&prim)
        )
    }

    /// True if `ty` is a path that names `type`.
    pub(super) fn is_type_type(&self, file: FileId, ty: TypeId) -> bool {
        self.is_prim(file, ty, Prim::Type)
    }

    /// True if a parameter whose type or bound is `ty` stands for a type:
    /// `type`, a trait, a type-building call that gives a trait, or several
    /// bounds. Anything else, such as `usize`, makes it a value.
    pub(super) fn ranges_over_types(&mut self, file: FileId, ty: TypeId) -> bool {
        match self.hir(file).ty(ty).kind {
            TypeKind::Bounds(_) | TypeKind::Maybe(_) => true,
            TypeKind::Path { .. } => match self
                .resolution
                .types
                .get(&(file, ty))
                .map(|&res| self.followed(res))
            {
                Some(Res::Primitive(name)) => self.primitives.get(&name) == Some(&Prim::Type),
                Some(Res::Def(def)) => self.declares_trait(def),
                _ => false,
            },
            _ => false,
        }
    }

    /// True if a type-building routine's body ends with a type that isn't
    /// a trait: a record, object, view, enum or world.
    pub(super) fn tail_is_type(&self, file: FileId, body: Option<ExprId>) -> bool {
        let hir = self.hir(file);
        let Some(body) = body else { return false };
        let ExprKind::Block {
            tail: Some(tail), ..
        } = hir.expr(body).kind
        else {
            return false;
        };
        matches!(hir.expr(tail).kind, ExprKind::Type(t)
            if matches!(hir.ty(t).kind, TypeKind::Shape { .. } | TypeKind::Enum { .. } | TypeKind::World(_)))
    }

    /// True if a type-building routine's body ends with a trait.
    pub(super) fn tail_is_trait(&self, file: FileId, body: Option<ExprId>) -> bool {
        let hir = self.hir(file);
        let Some(body) = body else { return false };
        let ExprKind::Block {
            tail: Some(tail), ..
        } = hir.expr(body).kind
        else {
            return false;
        };
        matches!(hir.expr(tail).kind, ExprKind::Type(t)
            if matches!(hir.ty(t).kind, TypeKind::Trait { .. }))
    }

    pub(super) fn generic_is_type(&mut self, def: DefId, index: u32) -> bool {
        let generics = generics_of(self.hir(def.file), def.item);
        match self
            .hir(def.file)
            .list(generics)
            .get(index as usize)
            .map(|g| g.kind)
        {
            Some(GenericParamKind::Type { bound: None, .. }) => true,
            Some(GenericParamKind::Type {
                bound: Some(bound), ..
            }) => self.ranges_over_types(def.file, bound),
            _ => false,
        }
    }

    pub(super) fn const_param_is_type(&mut self, def: DefId, index: u32) -> bool {
        let ItemKind::Routine(routine) = self.hir(def.file).item(def.item).kind else {
            return false;
        };
        match self
            .hir(def.file)
            .list(routine.params)
            .get(index as usize)
            .map(|p| p.kind)
        {
            Some(ParamKind::Const { ty, .. }) => self.ranges_over_types(def.file, ty),
            _ => false,
        }
    }

    /// What the `const` item `def` is.
    pub(super) fn const_class(&mut self, def: DefId) -> ConstClass {
        if let Some(class) = self.table.consts.get(&def) {
            return class.clone();
        }
        let ItemKind::Const { name, ty, value } = self.hir(def.file).item(def.item).kind else {
            return ConstClass::Value;
        };
        if !self.classifying.insert(def) {
            self.errors.extend([AirError::TypeAliasCycle {
                file: def.file,
                span: name.span,
            }]);
            let error = self.error();
            self.table.classify(def, ConstClass::Alias(error));
            return ConstClass::Alias(error);
        }
        let declared_type = ty.is_some_and(|t| self.is_type_type(def.file, t));
        let class = match value.and_then(|v| self.value_type(def.file, v)) {
            Some(class) => class,
            None if declared_type => ConstClass::Computed,
            None => ConstClass::Value,
        };
        self.classifying.remove(&def);
        // An alias of itself already stored its error.
        self.table.classify(def, class);
        self.table.consts[&def].clone()
    }

    /// The type the `const` item `def` names, `None` if it is a value: see
    /// [`TypeTable::const_type`](super::TypeTable::const_type).
    pub(super) fn const_type(&mut self, def: DefId) -> Option<TyId> {
        self.const_class(def);
        self.table.const_type(def)
    }

    /// What `res` names, through every `const` that only names it.
    pub(super) fn followed(&self, res: Res) -> Res {
        crate::scope::followed(self.program, res, |file, value| {
            self.resolution.exprs.get(&(file, value)).copied()
        })
    }

    /// What a `const`'s value is as a type, if it is one stage 1 can see.
    pub(super) fn value_type(&mut self, file: FileId, value: ExprId) -> Option<ConstClass> {
        let expr = *self.hir(file).expr(value);
        match expr.kind {
            ExprKind::Type(ty) => Some(match self.hir(file).ty(ty).kind {
                TypeKind::Shape { kind, .. } => ConstClass::Nominal(match kind {
                    ShapeKind::Record => NominalKind::Record,
                    ShapeKind::Object => NominalKind::Object,
                    ShapeKind::Dynamic => NominalKind::Dynamic,
                }),
                TypeKind::Enum { .. } => ConstClass::Nominal(NominalKind::Enum),
                TypeKind::Trait { .. } => ConstClass::Nominal(NominalKind::Trait),
                TypeKind::World(_) => ConstClass::Nominal(NominalKind::World),
                _ => ConstClass::Alias(self.ty(file, ty)),
            }),
            ExprKind::Path(_)
            | ExprKind::Call { .. }
            | ExprKind::Tuple(_)
            | ExprKind::Alloc { .. }
            | ExprKind::GcRef { .. }
            | ExprKind::Unary { .. } => self.expr_type(file, value).map(ConstClass::Alias),
            _ => None,
        }
    }

    /// An expression that is a type, `f64` or `List(i32)`, as a type.
    pub(super) fn expr_type(&mut self, file: FileId, expr: ExprId) -> Option<TyId> {
        let node = *self.hir(file).expr(expr);
        match node.kind {
            ExprKind::Type(ty) => Some(self.ty(file, ty)),
            // `&T` and `&mut T` of a type are reference types (S38).
            ExprKind::Unary {
                op: op @ (cyallo_hir::hir::UnaryOp::Ref | cyallo_hir::hir::UnaryOp::RefMut),
                operand,
            } => {
                let inner = self.expr_type(file, operand)?;
                Some(self.table.intern(TyKind::Ref {
                    region: Region::Elided,
                    mutable: op == cyallo_hir::hir::UnaryOp::RefMut,
                    inner,
                }))
            }
            // So are `gc T`, `frozen gc T` and `rc T` pointer types.
            ExprKind::Alloc { kind, value } => {
                let inner = self.expr_type(file, value)?;
                let kind = kind.pointer();
                Some(self.table.intern(TyKind::Pointer { kind, inner }))
            }
            // And `gc ref T` and `frozen gc ref T` (Q34.5).
            ExprKind::GcRef { frozen, place } => {
                let inner = self.expr_type(file, place)?;
                let kind = PointerKind::gc_ref(frozen);
                Some(self.table.intern(TyKind::Pointer { kind, inner }))
            }
            ExprKind::Path(_) => {
                let res = *self.resolution.exprs.get(&(file, expr))?;
                let kind = match res {
                    Res::Primitive(name) => TyKind::Prim(self.primitives.get(&name).copied()?),
                    Res::Def(def) => match self.hir(def.file).item(def.item).kind {
                        ItemKind::Const { .. } => return self.const_type(def),
                        _ => return None,
                    },
                    // A parameter that stands for a type, as `T` in a
                    // type-building `fn`'s body `{ T }`.
                    Res::Local(Local::ConstParam { def, index })
                        if self.const_param_is_type(def, index) =>
                    {
                        TyKind::ConstParam { def, index }
                    }
                    Res::Local(Local::GenericParam { def, index })
                        if self.generic_is_type(def, index) =>
                    {
                        TyKind::Param { def, index }
                    }
                    _ => return None,
                };
                Some(self.table.intern(kind))
            }
            // `(i32, i32)`: a tuple of types, or `()`.
            ExprKind::Tuple(items) => {
                let items = self.hir(file).list(items);
                let items = items
                    .iter()
                    .map(|&item| self.expr_type(file, item))
                    .collect::<Option<Arc<[_]>>>()?;
                Some(self.table.intern(TyKind::Tuple(items)))
            }
            ExprKind::Call { callee, args } => {
                let Some(&Res::Def(def)) = self.resolution.exprs.get(&(file, callee)) else {
                    return None;
                };
                if !self.builds_type(def) {
                    return None;
                }
                let wanted = self.wanted(def);
                let args = self.hir(file).list(args);
                // A value can't write a lifetime (Q35.9), so each one is
                // elided, as in a written type that leaves it to elision.
                let lifetimes = wanted.iter().filter(|&&w| w == Wanted::Lifetime).count();
                let fits = args.len() + lifetimes == wanted.len();
                let found = to_index(args.len());
                let mut args = args.iter();
                let args: Arc<[TyArg]> = wanted
                    .iter()
                    .enumerate()
                    .map_while(|(i, &want)| {
                        if want == Wanted::Lifetime && fits {
                            return Some(TyArg::Region(Region::Elided));
                        }
                        let &arg = args.next()?;
                        if want == Wanted::Type
                            && let Some(ty) = self.expr_type(file, arg)
                        {
                            return Some(TyArg::Ty(ty));
                        }
                        let written = Written::Expr(file, arg);
                        if want == Wanted::Value {
                            self.slots.insert(written, Slot::Arg(def, to_index(i)));
                            self.note_reads(written);
                        }
                        Some(TyArg::Value(written))
                    })
                    .collect();
                if !fits && self.misfit_calls.insert((file, expr)) {
                    self.errors.push(AirError::TypeArgumentCount {
                        file,
                        span: self.hir(file).expr(expr).span,
                        expected: to_index(wanted.len() - lifetimes),
                        found,
                    });
                }
                if !fits {
                    return None;
                }
                Some(self.table.intern(TyKind::Apply { def, args }))
            }
            _ => None,
        }
    }

    /// Builds the signature of the routine `def`.
    pub(super) fn routine(&mut self, def: DefId) {
        let ItemKind::Routine(routine) = self.hir(def.file).item(def.item).kind else {
            return;
        };
        let file = def.file;
        // A `fn` that builds a trait returns `constraint`, and one that
        // builds any other type returns `type` (Q42.2).
        if let Some(ret) = routine.ret
            && routine.body.is_some()
            && self.builds_type(def)
        {
            let says_constraint = self.is_prim(file, ret, Prim::Constraint);
            let builds_trait = self.tail_is_trait(file, routine.body);
            if says_constraint != builds_trait
                && (builds_trait || self.tail_is_type(file, routine.body))
            {
                self.errors.extend([AirError::BuildsOtherKind {
                    file,
                    span: self.hir(file).ty(ret).span,
                    trait_built: builds_trait,
                }]);
            }
        }
        let generics = self.hir(file).list(routine.generics);
        let generics = generics
            .iter()
            .enumerate()
            .map(|(i, g)| match g.kind {
                GenericParamKind::Type { name, bound } => GenericSig::Type {
                    name: name.name,
                    bound: bound.map(|b| self.ty(file, b)),
                    is_type: self.generic_is_type(def, to_index(i)),
                },
                GenericParamKind::Lifetime { lifetime, outlives } => {
                    let outlives = self.hir(file).list(outlives);
                    GenericSig::Lifetime {
                        name: self.region_name(file, lifetime.span),
                        outlives: outlives
                            .iter()
                            .map(|l| self.region_name(file, l.span))
                            .collect(),
                    }
                }
            })
            .collect();
        let params = self.hir(file).list(routine.params);
        let params = params
            .iter()
            .enumerate()
            .map(|(i, p)| match p.kind {
                ParamKind::Value { ty, .. } => ParamSig::Value(self.ty(file, ty)),
                ParamKind::Const { name, ty } => ParamSig::Const {
                    name: name.name,
                    ty: self.ty(file, ty),
                    is_type: self.const_param_is_type(def, to_index(i)),
                },
                ParamKind::SelfShort(mode) => ParamSig::SelfShort(mode),
                ParamKind::SelfTyped(ty) => ParamSig::SelfTyped(self.ty(file, ty)),
                ParamKind::Lifetime(lifetime) => {
                    ParamSig::Lifetime(self.region_name(file, lifetime.span))
                }
            })
            .collect();
        let ret = self.opt_ty(file, routine.ret);
        let sig = RoutineSig {
            kind: routine.kind,
            generics,
            params,
            ret,
            builds_type: self.builds_type(def),
        };
        self.table.routines.insert(def, sig);
    }

    /// A lifetime's name, quote included.
    pub(super) fn region_name(&mut self, file: FileId, span: Span) -> Symbol {
        let text = span_text(self.program, file, span);
        // A name the full interner can't take is an anonymous lifetime.
        self.program
            .intern(&text)
            .unwrap_or_else(|| self.program.anonymous_region())
    }
}

/// Each use of a routine's parameter in an expression or a type, by file,
/// in source order.
pub(super) fn param_uses(
    program: &Program,
    resolution: &Resolution,
) -> HashMap<FileId, Vec<(Span, DefId)>> {
    let mut uses: HashMap<FileId, Vec<(Span, DefId)>> = HashMap::default();
    let param = |res: &Res| match *res {
        Res::Local(Local::ConstParam { def, .. } | Local::GenericParam { def, .. }) => Some(def),
        _ => None,
    };
    for (&(file, expr), res) in &resolution.exprs {
        if let Some(def) = param(res) {
            let span = program.file(file).hir.expr(expr).span;
            uses.entry(file).or_default().push((span, def));
        }
    }
    for (&(file, ty), res) in &resolution.types {
        if let Some(def) = param(res) {
            let span = program.file(file).hir.ty(ty).span;
            uses.entry(file).or_default().push((span, def));
        }
    }
    for list in uses.values_mut() {
        list.sort_by_key(|&(span, _)| (span.start, span.end));
    }
    uses
}
