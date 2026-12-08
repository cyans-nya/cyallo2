//! Building layouts (B1.1): what each lifetime and generic parameter of
//! a type stands for ([`Cx`]), and what layouts need of built types:
//! their variance (B4.7), their fields, and the facts they imply (B4.3).

use std::collections::HashMap;

use cyallo_air::DefId;
use cyallo_air::types::{Expansion, ParamSig, Region, TyArg, TyId, TyKind};
use cyallo_hir::hir::{ExprKind, ItemKind, PointerKind, ShapeKind};
use cyallo_lexer::Symbol;

use super::rty::{Graph, Head, Key, Lt, RTy, RoutineRTy, Var, Variance};
use crate::mir::Projection;
use crate::ty::Types;

/// How deep implied facts look through the fields of built types, as a
/// guard against types that contain themselves.
const MAX_FIELD_DEPTH: u32 = 8;

/// What lifetimes and generic parameters stand for, while a layout is
/// built.
pub(super) trait Cx {
    /// A lifetime outside any routine type.
    fn region(&mut self, g: &mut Graph, region: &Region) -> Var;
    /// A generic parameter, or `Self`.
    fn param(&mut self, g: &mut Graph, key: Key) -> RTy;
    /// A type whose structure isn't known.
    fn unknown(&mut self, g: &mut Graph) -> RTy;
    /// The capture bound of a routine type outside any other: an elided
    /// lifetime (Q45.5).
    fn capture(&mut self, g: &mut Graph) -> Var {
        self.region(g, &Region::Elided)
    }
}

/// The lifetimes of a routine type being laid out: its bound ones.
#[derive(Default)]
struct Binder {
    next: u32,
    /// The distinct lifetimes of its parameters, for elision (B4.2).
    inputs: Vec<Lt>,
    /// True while its return type is laid out.
    output: bool,
    loose: Option<u32>,
}

impl Binder {
    fn bound(&mut self) -> Lt {
        self.next += 1;
        Lt::Bound(self.next - 1)
    }
}

/// Builds layouts, and answers what they need of built types: their
/// variance and fields.
pub(super) struct Layouts<'a> {
    pub types: Types<'a>,
    /// The body's [`Universal::Owned`] region.
    pub owned: Var,
    /// Each built type's variance in its parameters; `None` while it is
    /// being computed.
    variance: HashMap<DefId, Option<Vec<Variance>>>,
}

impl<'a> Layouts<'a> {
    pub fn new(types: Types<'a>, owned: Var) -> Self {
        Self {
            types,
            owned,
            variance: HashMap::new(),
        }
    }

    /// The layout of `ty`.
    pub fn layout(&mut self, g: &mut Graph, ty: TyId, cx: &mut dyn Cx) -> RTy {
        self.build(g, ty, cx, &mut None)
    }

    fn lt(
        &mut self,
        g: &mut Graph,
        region: &Region,
        cx: &mut dyn Cx,
        binder: &mut Option<&mut Binder>,
    ) -> Lt {
        let Some(b) = binder else {
            return Lt::Var(cx.region(g, region));
        };
        let found = match region {
            Region::Named(_) => Lt::Var(cx.region(g, region)),
            Region::Elided | Region::Anonymous if !b.output => b.bound(),
            Region::Elided | Region::Anonymous => {
                // B4.2, inside a routine type.
                if let [only] = b.inputs[..] {
                    return only;
                }
                let k = *b.loose.get_or_insert_with(|| {
                    b.next += 1;
                    b.next - 1
                });
                return Lt::Bound(k);
            }
        };
        if !b.output && !b.inputs.contains(&found) {
            b.inputs.push(found);
        }
        found
    }

    fn build(
        &mut self,
        g: &mut Graph,
        ty: TyId,
        cx: &mut dyn Cx,
        binder: &mut Option<&mut Binder>,
    ) -> RTy {
        if ty == TyId::NONE {
            return cx.unknown(g);
        }
        let types = self.types;
        match types.kind(ty) {
            TyKind::Prim(_) | TyKind::Literal(_) | TyKind::Named(_) => RTy::None,
            TyKind::Ref {
                region,
                mutable,
                inner,
            } => {
                let region = self.lt(g, region, cx, binder);
                RTy::Ref {
                    region,
                    mutable: *mutable,
                    inner: Box::new(self.build(g, *inner, cx, binder)),
                }
            }
            TyKind::Pointer { kind, inner } => {
                let v = if *kind == PointerKind::FrozenGc {
                    Variance::Co
                } else {
                    Variance::Inv
                };
                RTy::Node {
                    head: Head::Pointer(*kind),
                    parts: vec![(v, self.build(g, *inner, cx, binder))],
                }
            }
            TyKind::Tuple(items) => RTy::Node {
                head: Head::Tuple,
                parts: items
                    .iter()
                    .map(|&t| (Variance::Co, self.build(g, t, cx, binder)))
                    .collect(),
            },
            TyKind::Array { elem, .. } => RTy::Node {
                head: Head::Array,
                parts: vec![(Variance::Co, self.build(g, *elem, cx, binder))],
            },
            TyKind::Slice(elem) => RTy::Node {
                head: Head::Slice,
                parts: vec![(Variance::Co, self.build(g, *elem, cx, binder))],
            },
            TyKind::Apply { def, args } => {
                let variance = self.variance(*def);
                let parts: Vec<(Variance, RTy)> = args
                    .iter()
                    .enumerate()
                    .map(|(i, arg)| {
                        let v = variance.get(i).copied().unwrap_or(Variance::Inv);
                        let part = match arg {
                            TyArg::Region(r) => RTy::Lifetime(self.lt(g, r, cx, binder)),
                            TyArg::Ty(t) => self.build(g, *t, cx, binder),
                            TyArg::Value(_) => RTy::None,
                        };
                        (v, part)
                    })
                    .collect();
                if matches!(types.table.expansion(ty), Some(Expansion::Alias(_)))
                    && let Some(tail) = self.symbolic(*def)
                {
                    return self.substituted(g, *def, &parts, tail);
                }
                RTy::Node {
                    head: Head::Apply(*def),
                    parts,
                }
            }
            TyKind::Routine { params, ret, .. } => {
                let capture = match binder {
                    Some(b) => {
                        let l = b.bound();
                        if !b.output {
                            b.inputs.push(l);
                        }
                        l
                    }
                    None => Lt::Var(cx.capture(g)),
                };
                let mut inner = Binder::default();
                let params = params
                    .iter()
                    .map(|&p| self.build(g, p, cx, &mut Some(&mut inner)))
                    .collect();
                inner.output = true;
                let ret = self.build(g, *ret, cx, &mut Some(&mut inner));
                RTy::Routine(Box::new(RoutineRTy {
                    capture,
                    params,
                    ret,
                    loose: inner.loose.into_iter().collect(),
                }))
            }
            TyKind::Param { def, index } => cx.param(g, Key::Param(*def, *index)),
            TyKind::ConstParam { def, index } => cx.param(g, Key::ConstParam(*def, *index)),
            TyKind::SelfTy => cx.param(g, Key::SelfTy),
            // A trait object holds no region of its own: what it was made
            // from outlives the reference to it (B4.6), as Rust's default
            // `&'a (dyn Trait + 'a)`.
            TyKind::Dyn(_) => RTy::None,
            _ => cx.unknown(g),
        }
    }

    /// The type a type-building `fn`'s body ends with, as written, with
    /// its parameters still parameters; `None` if the body runs code, or
    /// the type is native.
    pub fn symbolic(&self, def: DefId) -> Option<TyId> {
        let hir = &self.types.program.file(def.file).hir;
        let ItemKind::Routine(routine) = hir.item(def.item).kind else {
            return None;
        };
        let ExprKind::Block { stmts, tail, .. } = hir.expr(routine.body?).kind else {
            return None;
        };
        if !stmts.is_empty() {
            return None;
        }
        let tail = tail?;
        let table = self.types.table;
        match hir.expr(tail).kind {
            ExprKind::Type(t) => table.of(def.file, t),
            ExprKind::Path(_) | ExprKind::Call { .. } | ExprKind::Tuple(_) => {
                table.expr_type(def.file, tail)
            }
            _ => None,
        }
    }

    /// Each lifetime parameter of a type-building `fn`, with its position.
    fn lifetime_params(&self, def: DefId) -> Vec<(usize, Symbol)> {
        self.types
            .table
            .routines
            .get(&def)
            .map(|sig| {
                sig.params
                    .iter()
                    .enumerate()
                    .filter_map(|(i, p)| match p {
                        ParamSig::Lifetime(name) => Some((i, *name)),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The layout of `ty`, written in `def`'s body, with `def`'s
    /// parameters replaced by `parts`.
    fn substituted(
        &mut self,
        g: &mut Graph,
        def: DefId,
        parts: &[(Variance, RTy)],
        ty: TyId,
    ) -> RTy {
        let mut cx = FieldCx {
            def,
            owned: self.owned,
            lifetimes: self.lifetime_params(def),
            parts: parts.iter().map(|(_, p)| p.clone()).collect(),
        };
        self.layout(g, ty, &mut cx)
    }

    /// The layout of the field `name`, or with `field: None` of the
    /// payload of variant `variant`, of the built type `def(parts)`;
    /// `None` if its structure isn't known.
    pub fn part(
        &mut self,
        g: &mut Graph,
        def: DefId,
        parts: &[(Variance, RTy)],
        step: &Projection,
    ) -> Option<RTy> {
        let body = self.symbolic(def)?;
        let types = self.types;
        let ty = match (step, types.kind(body)) {
            (Projection::Field(name), TyKind::Shape { fields, .. }) => {
                fields.iter().find(|f| f.name == *name)?.ty
            }
            (Projection::Downcast { index, .. }, TyKind::Enum(variants, ..)) => {
                variants.get(*index as usize)?.1?
            }
            _ => return None,
        };
        Some(self.substituted(g, def, parts, ty))
    }

    /// B4.7: `def`'s variance in each of its parameters, from how its
    /// body uses them. A parameter used nowhere, or where structure isn't
    /// known, is invariant; so is every parameter of a native type.
    pub fn variance(&mut self, def: DefId) -> Vec<Variance> {
        if let Some(known) = self.variance.get(&def) {
            // While it is computed, a use of it inside itself adds
            // nothing.
            return known.clone().unwrap_or_default();
        }
        let count = self
            .types
            .table
            .routines
            .get(&def)
            .map_or(0, |s| s.params.len());
        let Some(body) = self.symbolic(def) else {
            let all = vec![Variance::Inv; count];
            self.variance.insert(def, Some(all.clone()));
            return all;
        };
        self.variance.insert(def, None);
        let lifetimes = self.lifetime_params(def);
        let mut uses: Vec<Option<Variance>> = vec![None; count];
        let start = match self.types.kind(body) {
            TyKind::Shape {
                kind: ShapeKind::Object | ShapeKind::Dynamic,
                ..
            } => Variance::Inv,
            _ => Variance::Co,
        };
        self.uses(def, &lifetimes, body, start, &mut uses);
        let out: Vec<Variance> = uses
            .into_iter()
            .map(|u| u.unwrap_or(Variance::Inv))
            .collect();
        self.variance.insert(def, Some(out.clone()));
        out
    }

    /// Records the variance of each use of `def`'s parameters in `ty`.
    fn uses(
        &mut self,
        def: DefId,
        lifetimes: &[(usize, Symbol)],
        ty: TyId,
        v: Variance,
        out: &mut [Option<Variance>],
    ) {
        let mark = |i: usize, out: &mut [Option<Variance>]| {
            if let Some(slot) = out.get_mut(i) {
                *slot = Some(slot.map_or(v, |old| old.join(v)));
            }
        };
        let region = |r: &Region, out: &mut [Option<Variance>]| {
            if let Region::Named(name) = r
                && let Some(&(i, _)) = lifetimes.iter().find(|(_, n)| n == name)
                && let Some(slot) = out.get_mut(i)
            {
                *slot = Some(slot.map_or(v, |old| old.join(v)));
            }
        };
        let types = self.types;
        match types.kind(ty) {
            TyKind::Prim(_) | TyKind::Literal(_) | TyKind::Named(_) | TyKind::Param { .. } => {}
            TyKind::ConstParam { def: d, index } if *d == def => mark(*index as usize, out),
            TyKind::ConstParam { .. } | TyKind::SelfTy => {}
            TyKind::Ref {
                region: r,
                mutable,
                inner,
            } => {
                region(r, out);
                let inner_v = if *mutable {
                    Variance::Inv
                } else {
                    Variance::Co
                };
                self.uses(def, lifetimes, *inner, v.then(inner_v), out);
            }
            TyKind::Pointer { kind, inner } => {
                let inner_v = if *kind == PointerKind::FrozenGc {
                    Variance::Co
                } else {
                    Variance::Inv
                };
                self.uses(def, lifetimes, *inner, v.then(inner_v), out);
            }
            TyKind::Tuple(items) => {
                for &t in items.iter() {
                    self.uses(def, lifetimes, t, v, out);
                }
            }
            TyKind::Array { elem, .. } | TyKind::Slice(elem) => {
                self.uses(def, lifetimes, *elem, v, out);
            }
            TyKind::Apply { def: inner, args } => {
                let inner_v = self.variance(*inner);
                for (i, arg) in args.iter().enumerate() {
                    let Some(&av) = inner_v.get(i) else { continue };
                    match arg {
                        TyArg::Region(r) => {
                            if let Region::Named(name) = r
                                && let Some(&(j, _)) = lifetimes.iter().find(|(_, n)| n == name)
                                && let Some(slot) = out.get_mut(j)
                            {
                                let w = v.then(av);
                                *slot = Some(slot.map_or(w, |old| old.join(w)));
                            }
                        }
                        TyArg::Ty(t) => self.uses(def, lifetimes, *t, v.then(av), out),
                        TyArg::Value(_) => {}
                    }
                }
            }
            TyKind::Routine { params, ret, .. } => {
                for &p in params.iter() {
                    self.uses(def, lifetimes, p, v.then(Variance::Contra), out);
                }
                self.uses(def, lifetimes, *ret, v, out);
            }
            TyKind::Shape { kind, fields, .. } => {
                let fv = if *kind == ShapeKind::Record {
                    v
                } else {
                    Variance::Inv
                };
                for f in fields.iter() {
                    self.uses(def, lifetimes, f.ty, fv, out);
                }
            }
            TyKind::Enum(variants, ..) => {
                for &(_, payload) in variants.iter() {
                    if let Some(p) = payload {
                        self.uses(def, lifetimes, p, v, out);
                    }
                }
            }
            // A type that hides its structure may use any parameter.
            _ => {
                for i in 0..out.len() {
                    if let Some(slot) = out.get_mut(i) {
                        *slot = Some(Variance::Inv);
                    }
                }
            }
        }
    }

    /// B4.3: the facts a value laid out as `rty` needs to be well-formed,
    /// as `(sup, sub)`: `&'a T` needs `T: 'a`, and a built type what its
    /// fields need.
    pub fn implied(&mut self, g: &mut Graph, rty: &RTy, out: &mut impl Extend<(Var, Var)>) {
        self.implied_at(g, rty, out, 0);
    }

    fn implied_at(
        &mut self,
        g: &mut Graph,
        rty: &RTy,
        out: &mut impl Extend<(Var, Var)>,
        depth: u32,
    ) {
        match rty {
            RTy::Ref {
                region: Lt::Var(r),
                inner,
                ..
            } => {
                out.extend(inner.vars().into_iter().map(|v| (v, *r)));
                self.implied_at(g, inner, out, depth);
            }
            RTy::Ref { inner, .. } => self.implied_at(g, inner, out, depth),
            RTy::Node { head, parts } => {
                for (_, p) in parts {
                    self.implied_at(g, p, out, depth);
                }
                if let Head::Apply(def) = head
                    && depth < MAX_FIELD_DEPTH
                    && let Some(body) = self.symbolic(*def)
                {
                    let types = self.types;
                    let inner: Vec<TyId> = match types.kind(body) {
                        TyKind::Shape { fields, .. } => fields.iter().map(|f| f.ty).collect(),
                        TyKind::Enum(variants, ..) => variants.iter().filter_map(|v| v.1).collect(),
                        _ => Vec::new(),
                    };
                    for ty in inner {
                        let field = self.substituted(g, *def, parts, ty);
                        self.implied_at(g, &field, out, depth + 1);
                    }
                }
            }
            _ => {}
        }
    }
}

/// A built type's body, with its parameters replaced by the arguments'
/// layouts. A lifetime elided in a field holds nothing borrowed (Q45.5).
struct FieldCx {
    def: DefId,
    owned: Var,
    lifetimes: Vec<(usize, Symbol)>,
    parts: Vec<RTy>,
}

impl FieldCx {
    fn every_var(&self) -> Vec<Var> {
        self.parts.iter().flat_map(RTy::vars).collect()
    }
}

impl Cx for FieldCx {
    fn region(&mut self, g: &mut Graph, region: &Region) -> Var {
        let Region::Named(name) = region else {
            return self.owned;
        };
        let Some(&(i, _)) = self.lifetimes.iter().find(|(_, n)| n == name) else {
            return self.owned;
        };
        match self.parts.get(i) {
            Some(RTy::Lifetime(Lt::Var(v)) | RTy::Opaque(v)) => *v,
            // An argument checking didn't see as a lifetime: its regions.
            Some(other) if !other.vars().is_empty() => {
                let v = g.fresh();
                g.equate_all(&[v], &other.vars());
                v
            }
            _ => self.owned,
        }
    }

    fn param(&mut self, g: &mut Graph, key: Key) -> RTy {
        match key {
            Key::ConstParam(def, index) if def == self.def => {
                self.parts.get(index as usize).cloned().unwrap_or(RTy::None)
            }
            _ => self.unknown(g),
        }
    }

    fn unknown(&mut self, g: &mut Graph) -> RTy {
        // What it holds can only come from the arguments.
        let v = g.fresh();
        let all = self.every_var();
        g.equate_all(&[v], &all);
        RTy::Opaque(v)
    }
}
