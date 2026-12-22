//! Paths and literals as values: constants, variants and records.

use super::{
    Aggregate, Builder, Constant, ExprId, FieldInit, FieldName, ItemKind, LangTarget, List, Local,
    Operand, PathRef, PathValue, Place, Projection, Res, Rvalue, SegmentName, Symbol, TyId, TyKind,
};
use crate::mir::MirAlloc;

impl<'a, A: MirAlloc> Builder<'a, '_, A> {
    pub(super) fn path_value(&mut self, expr: ExprId, path: PathRef) -> PathValue<A> {
        let ty = self.cx.ty(expr);
        let path = match path {
            PathRef::Lang(item) => {
                return match self.cx.lang().get(item) {
                    Some(LangTarget::Variant { index, .. }) => self.variant_value(ty, index),
                    Some(LangTarget::Member { def, member }) => {
                        PathValue::Constant(Constant::Routine(
                            cyallo_air::DefId {
                                file: def.file,
                                item: member,
                            },
                            Vec::new_in(self.alloc.clone()),
                        ))
                    }
                    Some(LangTarget::Item(def)) => {
                        PathValue::Constant(Constant::Routine(def, Vec::new_in(self.alloc.clone())))
                    }
                    None => PathValue::Constant(Constant::Error),
                };
            }
            PathRef::Written(path) => path,
        };
        let res = self
            .cx
            .analysis
            .resolution
            .exprs
            .get(&(self.cx.file, expr))
            .copied();
        match res {
            Some(Res::Local(Local::Binding { pat, .. })) => match self.binding_place(pat) {
                Some(place) => PathValue::Place(place),
                None => PathValue::Constant(Constant::Error),
            },
            Some(Res::Local(Local::ConstParam { def, index })) => {
                PathValue::Constant(Constant::Param {
                    def,
                    index,
                    generic: false,
                })
            }
            Some(Res::Local(Local::GenericParam { def, index })) => {
                PathValue::Constant(Constant::Param {
                    def,
                    index,
                    generic: true,
                })
            }
            Some(Res::SelfValue) => match self.self_value() {
                Some(place) => PathValue::Place(place),
                None => PathValue::Constant(Constant::Error),
            },
            Some(Res::Def(def)) => {
                let kind = self.cx.program.file(def.file).hir.item(def.item).kind;
                PathValue::Constant(match kind {
                    // B4.6: the `impl`s that met its bounds here.
                    ItemKind::Routine(_) => Constant::Routine(def, self.chosen_at(expr)),
                    ItemKind::Const { .. }
                        if self.cx.analysis.types.consts.get(&def)
                            == Some(&cyallo_air::types::ConstClass::Value) =>
                    {
                        Constant::Const(def)
                    }
                    _ => Constant::Type(self.denoted(expr, ty)),
                })
            }
            Some(Res::Variant { index, .. }) => self.variant_value(ty, index),
            Some(Res::Primitive(_) | Res::SelfType | Res::Deferred { .. }) => {
                if let Some(r) = self.cx.analysis.types.resolved.get(&(self.cx.file, expr)) {
                    return PathValue::Constant(Constant::Routine(r.def, self.chosen_at(expr)));
                }
                let segments = self.cx.hir.list(path.segments);
                let last = segments.last().and_then(|s| match s.name {
                    SegmentName::Ident(sym) => Some(sym),
                    _ => None,
                });
                let enum_ty = self.enum_of(ty);
                let found = last.and_then(|name| {
                    self.cx
                        .types
                        .variants(enum_ty)?
                        .iter()
                        .position(|(n, _)| *n == name)
                });
                match found {
                    Some(index) => self.variant_value(ty, index as u32),
                    None if segments.len() > 1 => PathValue::Constant(Constant::Error),
                    None => PathValue::Constant(Constant::Type(self.denoted(expr, ty))),
                }
            }
            _ => PathValue::Constant(Constant::Error),
        }
    }

    /// The type the type value `expr` names, where checking recorded one;
    /// else `ty`.
    pub(super) fn denoted(&self, expr: ExprId, ty: TyId) -> TyId {
        self.cx
            .analysis
            .types
            .denoted
            .get(&(self.cx.file, expr))
            .copied()
            .unwrap_or(ty)
    }

    /// The enum a variant path's type names: the type itself, or what a
    /// constructor returns.
    pub(super) fn enum_of(&self, ty: TyId) -> TyId {
        match self.cx.types.kind(ty) {
            TyKind::Routine { ret, .. } => *ret,
            _ => ty,
        }
    }

    pub(super) fn variant_value(&self, ty: TyId, index: u32) -> PathValue<A> {
        let enum_ty = self.enum_of(ty);
        let variant = self
            .cx
            .types
            .variants(enum_ty)
            .and_then(|v| v.get(index as usize));
        PathValue::Variant {
            ty: enum_ty,
            index,
            name: variant.map(|v| v.0),
            payload: variant.is_some_and(|v| v.1.is_some()),
        }
    }

    /// Where a binding is: a local, or a closure's capture.
    pub(crate) fn binding_place(&mut self, pat: cyallo_hir::PatId) -> Option<Place<A>> {
        let pat = self.cx.representative(pat);
        if let Some(place) = self.guard_places.get(&pat) {
            return Some(place.clone());
        }
        if let Some(&local) = self.bindings.get(&pat) {
            return Some(self.place(local));
        }
        let name = match self.cx.hir.pat(pat).kind {
            cyallo_hir::hir::PatKind::Binding {
                name: cyallo_hir::hir::BindingName::Ident(ident),
                ..
            } => ident.name,
            _ => return None,
        };
        self.capture(crate::mir::LocalName::Ident(name), self.cx.local_ty(pat))
    }

    /// Where `self` is.
    pub(super) fn self_value(&mut self) -> Option<Place<A>> {
        if let Some(place) = &self.self_place {
            return Some(place.clone());
        }
        self.capture(crate::mir::LocalName::SelfValue, TyId::NONE)
    }

    /// A typed literal's variant, with its payload type, when the path
    /// names one: `Shape::Rect{ w: 1, h: 2 }`.
    pub(super) fn literal_variant(
        &self,
        expr: ExprId,
        path: PathRef,
        ty: TyId,
    ) -> Option<(u32, Option<Symbol>, TyId)> {
        let index = match path {
            PathRef::Lang(item) => match self.cx.lang().get(item)? {
                LangTarget::Variant { index, .. } => index,
                _ => return None,
            },
            PathRef::Written(path) => {
                match self.cx.analysis.resolution.exprs.get(&(self.cx.file, expr)) {
                    Some(Res::Variant { index, .. }) => *index,
                    Some(Res::Deferred { .. } | Res::SelfType) => {
                        let last = self.cx.hir.list(path.segments).last()?;
                        let SegmentName::Ident(name) = last.name else {
                            return None;
                        };
                        self.cx
                            .types
                            .variants(ty)?
                            .iter()
                            .position(|(n, _)| *n == name)? as u32
                    }
                    _ => return None,
                }
            }
        };
        let (name, payload) = *self.cx.types.variants(ty)?.get(index as usize)?;
        Some((index, Some(name), payload.unwrap_or(TyId::NONE)))
    }

    /// A record literal of type `ty`.
    pub(super) fn record(
        &mut self,
        expr: ExprId,
        ty: TyId,
        fields: List<FieldInit>,
        base: Option<ExprId>,
        bare_rest: bool,
    ) -> Rvalue<A> {
        let mut names = Vec::new_in(self.alloc.clone());
        let mut operands = Vec::new_in(self.alloc.clone());
        for (i, field) in self.cx.hir.list(fields).iter().copied().enumerate() {
            let Some(name) = self.field_name(field.name) else {
                continue;
            };
            let operand = match field.value {
                Some(value) => self.as_operand(value),
                None => match self.shorthand_place(expr, i as u32) {
                    Some(place) => {
                        let ty = self.place_ty(&place);
                        self.read(place, ty)
                    }
                    None => Operand::Constant(Constant::Error),
                },
            };
            names.push(name);
            operands.push(operand);
        }
        if let Some(base) = base {
            let place = self.as_place_value(base);
            let all: Vec<_> = self
                .cx
                .types
                .fields(ty)
                .map(|f| f.iter().map(|f| (f.name, f.ty)).collect())
                .unwrap_or_default();
            for (name, fty) in all {
                if !names.contains(&name) {
                    names.push(name);
                    operands.push(self.read(place.project(Projection::Field(name)), fty));
                }
            }
        }
        Rvalue::Aggregate(
            Aggregate::Record {
                ty,
                fields: names,
                rest: bare_rest,
            },
            operands,
        )
    }

    /// A literal field's name, as a symbol.
    /// The variable the shorthand field at `index` of `literal` names.
    pub(super) fn shorthand_place(&mut self, literal: ExprId, index: u32) -> Option<Place<A>> {
        let key = (self.cx.file, literal, index);
        match self.cx.analysis.resolution.shorthands.get(&key).copied() {
            Some(Res::Local(Local::Binding { pat, .. })) => self.binding_place(pat),
            _ => None,
        }
    }

    pub(super) fn field_name(&self, name: FieldName) -> Option<Symbol> {
        match name {
            FieldName::Ident(ident) => Some(ident.name),
            FieldName::Lang(field) => self.cx.symbol(field.name()),
        }
    }
}
