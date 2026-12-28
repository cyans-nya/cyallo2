//! Building layouts (B1.1): what each lifetime and generic parameter of
//! a type stands for ([`Cx`]), and what layouts need of built types:
//! their variance (B4.7), their fields, and the facts they imply (B4.3).

use crate::map::{Map, Set, map_in, set_in};
use crate::mir::MirAlloc;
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
pub(super) trait Cx<A: MirAlloc> {
    /// A lifetime outside any routine type.
    fn region(&mut self, g: &mut Graph<A>, region: &Region) -> Var;
    /// A generic parameter, or `Self`.
    fn param(&mut self, g: &mut Graph<A>, key: Key) -> RTy;
    /// A type whose structure isn't known.
    fn unknown(&mut self, g: &mut Graph<A>) -> RTy;
    /// True if this lays out a type a declaration wrote, whose routine
    /// types' results hold only what they name.
    fn written(&self) -> bool {
        true
    }
    /// The capture bound of a routine type outside any other: an elided
    /// lifetime (Q45.5).
    fn capture(&mut self, g: &mut Graph<A>) -> Var {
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

/// A type-building `fn` whose variance is being solved.
struct Solving {
    def: DefId,
    /// What it builds.
    body: TyId,
    /// Its lifetime parameters, with their positions.
    lifetimes: Vec<(usize, Symbol)>,
    /// The variance of the uses of each parameter seen so far.
    uses: Vec<Option<Variance>>,
}

/// Builds layouts, and answers what they need of built types: their
/// variance and fields.
pub(super) struct Layouts<'a, A: MirAlloc> {
    pub types: Types<'a>,
    /// The body's [`Universal::Owned`] region.
    pub owned: Var,
    /// Each built type's variance in its parameters, once solved.
    variance: Map<DefId, Vec<Variance>, A>,
    /// The types whose variance is being solved together: those one of
    /// them reaches that aren't solved yet.
    solving: Vec<Solving>,
    /// The built types whose fields [`Self::implied`] has looked into.
    implied_seen: Set<RTy, A>,
    /// What the body's maps are allocated with.
    pub alloc: A,
}

impl<'a, A: MirAlloc> Layouts<'a, A> {
    pub fn new(types: Types<'a>, owned: Var, alloc: A) -> Self {
        Self {
            types,
            owned,
            variance: map_in(alloc.clone()),
            solving: Vec::new(),
            implied_seen: set_in(alloc.clone()),
            alloc,
        }
    }

    /// The layout of `ty`.
    pub fn layout(&mut self, g: &mut Graph<A>, ty: TyId, cx: &mut dyn Cx<A>) -> RTy {
        self.build(g, ty, cx, &mut None)
    }

    fn lt(
        &mut self,
        g: &mut Graph<A>,
        region: &Region,
        cx: &mut dyn Cx<A>,
        binder: &mut Option<&mut Binder>,
    ) -> Lt {
        let Some(b) = binder else {
            return Lt::Var(cx.region(g, region));
        };
        let found = match region {
            // Not part of a routine type's own signature.
            Region::Inferred => return Lt::Var(cx.region(g, region)),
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

    /// The bound of a routine value or trait object that writes none.
    fn unwritten_bound(
        &mut self,
        g: &mut Graph<A>,
        cx: &mut dyn Cx<A>,
        binder: &mut Option<&mut Binder>,
    ) -> Lt {
        match binder {
            Some(b) => {
                let l = b.bound();
                if !b.output {
                    b.inputs.push(l);
                }
                l
            }
            None => Lt::Var(cx.capture(g)),
        }
    }

    /// A trait object's layout (B4.6): its own bound, which the value it
    /// was made from outlives, then each of its traits with its arguments,
    /// which are invariant.
    fn object(
        &mut self,
        g: &mut Graph<A>,
        traits: &[TyId],
        bound: Lt,
        cx: &mut dyn Cx<A>,
        binder: &mut Option<&mut Binder>,
    ) -> RTy {
        let mut parts = vec![(Variance::Co, RTy::Lifetime(bound))];
        // What its bounds fix comes after the traits.
        let mut found = Vec::new();
        for &t in traits {
            self.traits(g, t, cx, binder, &mut found);
        }
        parts.extend(found.into_iter().map(|(def, args)| {
            let head = Head::Trait(def);
            let parts = args.into_iter().map(|a| (Variance::Inv, a)).collect();
            (Variance::Inv, RTy::Node { head, parts })
        }));
        for &t in traits {
            let fixed = |name, value| {
                let part = RTy::Node {
                    head: Head::Const(name),
                    parts: vec![(Variance::Inv, value)],
                };
                (Variance::Inv, part)
            };
            self.constants(g, (t, None), cx, fixed, &mut parts);
        }
        RTy::Node {
            head: Head::Dyn,
            parts,
        }
    }

    /// Each trait the bound `ty` names, and each one's supertraits, with
    /// its arguments laid out.
    fn traits(
        &mut self,
        g: &mut Graph<A>,
        ty: TyId,
        cx: &mut dyn Cx<A>,
        binder: &mut Option<&mut Binder>,
        out: &mut impl Extend<(DefId, Vec<RTy>)>,
    ) {
        let types = self.types;
        match types.kind(ty) {
            TyKind::Bounds(list) => {
                for &b in list.iter() {
                    self.traits(g, b, cx, binder, out);
                }
            }
            TyKind::Constrained { base, .. } => self.traits(g, *base, cx, binder, out),
            _ => {
                let Some(found) = self.one_trait(g, ty, cx, binder) else {
                    return;
                };
                out.extend([found]);
                let supers = types.table.supertraits.get(&ty);
                for &s in supers.into_iter().flat_map(|s| s.iter()) {
                    if let Some(found) = self.one_trait(g, s, cx, binder) {
                        out.extend([found]);
                    }
                }
            }
        }
    }

    /// The trait `ty` names, with its arguments laid out.
    fn one_trait(
        &mut self,
        g: &mut Graph<A>,
        ty: TyId,
        cx: &mut dyn Cx<A>,
        binder: &mut Option<&mut Binder>,
    ) -> Option<(DefId, Vec<RTy>)> {
        let types = self.types;
        match types.kind(ty) {
            TyKind::Named(def) => Some((*def, Vec::new())),
            TyKind::Apply { def, args } => {
                let args = args
                    .iter()
                    .map(|arg| match arg {
                        TyArg::Ty(t) => self.build(g, *t, cx, binder),
                        TyArg::Region(r) => RTy::Lifetime(self.lt(g, r, cx, binder)),
                        TyArg::Value(_) => RTy::None,
                    })
                    .collect();
                Some((*def, args))
            }
            _ => None,
        }
    }

    /// The traits the bound `ty` names, laid out with `cx`.
    pub fn bound_traits(
        &mut self,
        g: &mut Graph<A>,
        ty: TyId,
        cx: &mut dyn Cx<A>,
        out: &mut impl Extend<(DefId, Vec<RTy>)>,
    ) {
        self.traits(g, ty, cx, &mut None, out);
    }

    /// Each associated `const` `bound` fixes, through the trait
    /// `through` if given, its value laid out with `cx`, as `wrap` makes
    /// it, to `out`.
    pub fn constants<T>(
        &mut self,
        g: &mut Graph<A>,
        (bound, through): (TyId, Option<DefId>),
        cx: &mut dyn Cx<A>,
        wrap: impl Fn(Symbol, RTy) -> T,
        out: &mut impl Extend<T>,
    ) {
        let table = self.types.table;
        let Some(constraints) = table.constraints.get(&bound) else {
            return;
        };
        for c in constraints.iter() {
            let named = matches!(table.kind(c.trait_ty),
                TyKind::Named(def) | TyKind::Apply { def, .. } if through.is_none_or(|t| t == *def));
            if named {
                let value = self.build(g, c.ty, cx, &mut None);
                out.extend([wrap(c.name, value)]);
            }
        }
    }

    fn build(
        &mut self,
        g: &mut Graph<A>,
        ty: TyId,
        cx: &mut dyn Cx<A>,
        binder: &mut Option<&mut Binder>,
    ) -> RTy {
        if ty == TyId::NONE {
            return cx.unknown(g);
        }
        let types = self.types;
        match types.kind(ty) {
            TyKind::Prim(_)
            | TyKind::Ranged(_)
            | TyKind::InRange { .. }
            | TyKind::Literal(_)
            | TyKind::Named(_) => RTy::None,
            TyKind::Ref {
                region,
                mutable,
                inner,
            } => {
                let region = self.lt(g, region, cx, binder);
                // `&'a dyn A` is `&'a (dyn A + 'a)` (S41).
                let inner = match types.kind(*inner) {
                    TyKind::Dyn(traits, Region::Elided) => {
                        self.object(g, traits, region, cx, binder)
                    }
                    _ => self.build(g, *inner, cx, binder),
                };
                RTy::Ref {
                    region,
                    mutable: *mutable,
                    inner: Box::new(inner),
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
                let capture = self.unwritten_bound(g, cx, binder);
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
                    leak: Lt::Var(g.fresh()),
                    written: cx.written(),
                }))
            }
            TyKind::Param { def, index } => cx.param(g, Key::Param(*def, *index)),
            TyKind::ConstParam { def, index } => cx.param(g, Key::ConstParam(*def, *index)),
            TyKind::SelfTy(_) => cx.param(g, Key::SelfTy),
            TyKind::Projection { .. } => cx.param(g, Key::Projection(ty)),
            // One no `impl` named resolves is as opaque as a projection.
            TyKind::Deferred(..) => match self.types.table.written_projections.get(&ty) {
                Some(&to) => self.build(g, to, cx, binder),
                None => cx.param(g, Key::Projection(ty)),
            },
            // Outside a reference, a trait object's bound is elided as a
            // routine value's capture bound is (Q45.5).
            TyKind::Dyn(traits, region) => {
                let bound = match region {
                    Region::Elided => self.unwritten_bound(g, cx, binder),
                    written => self.lt(g, written, cx, binder),
                };
                self.object(g, traits, bound, cx, binder)
            }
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
        g: &mut Graph<A>,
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
        g: &mut Graph<A>,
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
        if !self.variance.contains_key(&def) {
            self.estimate(def);
            self.solve();
        }
        self.variance.get(&def).cloned().unwrap_or_default()
    }

    /// `def`'s variance as far as it is known: `None` for a parameter no
    /// use has been seen of yet. A type not seen before joins the group
    /// being solved.
    fn estimate(&mut self, def: DefId) -> Vec<Option<Variance>> {
        if let Some(solved) = self.variance.get(&def) {
            return solved.iter().copied().map(Some).collect();
        }
        if let Some(member) = self.solving.iter().find(|m| m.def == def) {
            return member.uses.clone();
        }
        let count = self
            .types
            .table
            .routines
            .get(&def)
            .map_or(0, |s| s.params.len());
        let Some(body) = self.symbolic(def) else {
            self.variance.insert(def, vec![Variance::Inv; count]);
            return vec![Some(Variance::Inv); count];
        };
        self.solving.push(Solving {
            def,
            body,
            lifetimes: self.lifetime_params(def),
            uses: vec![None; count],
        });
        vec![None; count]
    }

    /// Solves the group of types that reach each other, as a fixed point:
    /// a use of one inside another counts what is known of it so far, until
    /// nothing changes. What is then still unused is invariant, and the
    /// group is solved again so that its users see that.
    fn solve(&mut self) {
        self.settle_group();
        for member in &mut self.solving {
            for slot in &mut member.uses {
                slot.get_or_insert(Variance::Inv);
            }
        }
        self.settle_group();
        for member in std::mem::take(&mut self.solving) {
            let solved = member
                .uses
                .into_iter()
                .map(|u| u.unwrap_or(Variance::Inv))
                .collect();
            self.variance.insert(member.def, solved);
        }
    }

    /// Recomputes every member's uses until none changes. Each parameter
    /// only goes from unused to one variance to invariant, so this ends.
    fn settle_group(&mut self) {
        let mut changed = true;
        while changed {
            changed = false;
            let mut at = 0;
            // Reaching a new type adds it to the group.
            while let Some(member) = self.solving.get(at) {
                let (def, body, lifetimes) = (member.def, member.body, member.lifetimes.clone());
                let mut uses = member.uses.clone();
                let start = match self.types.kind(body) {
                    TyKind::Shape {
                        kind: ShapeKind::Object | ShapeKind::Dynamic,
                        ..
                    } => Variance::Inv,
                    _ => Variance::Co,
                };
                self.uses(def, &lifetimes, body, start, &mut uses);
                if uses != self.solving[at].uses {
                    self.solving[at].uses = uses;
                    changed = true;
                }
                at += 1;
            }
        }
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
            TyKind::Prim(_)
            | TyKind::Ranged(_)
            | TyKind::InRange { .. }
            | TyKind::Literal(_)
            | TyKind::Named(_)
            | TyKind::Param { .. } => {}
            TyKind::ConstParam { def: d, index } if *d == def => mark(*index as usize, out),
            TyKind::ConstParam { .. } | TyKind::SelfTy(_) => {}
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
                let inner_v = self.estimate(*inner);
                for (i, arg) in args.iter().enumerate() {
                    // Not used yet: it says nothing until it is.
                    let Some(&Some(av)) = inner_v.get(i) else {
                        continue;
                    };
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
    pub fn implied(&mut self, g: &mut Graph<A>, rty: &RTy, out: &mut impl Extend<(Var, Var)>) {
        self.implied_seen.clear();
        self.implied_at(g, rty, out, 0);
    }

    fn implied_at(
        &mut self,
        g: &mut Graph<A>,
        rty: &RTy,
        out: &mut impl Extend<(Var, Var)>,
        depth: u32,
    ) {
        // What names no region needs none to outlive another.
        if !rty.has_vars() {
            return;
        }
        match rty {
            RTy::Ref {
                region: Lt::Var(r),
                inner,
                ..
            } => {
                // An associated type that isn't normalized implies
                // nothing: facts implied through projections are unsound.
                let held = inner.outliving_vars().into_iter();
                out.extend(held.filter(|&v| !g.is_associated(v)).map(|v| (v, *r)));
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
                    // A field is often a part again, as in `Option(T)`:
                    // once is enough, or each level would double the work.
                    && self.implied_seen.insert(rty.clone())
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

impl<A: MirAlloc> Cx<A> for FieldCx {
    fn region(&mut self, g: &mut Graph<A>, region: &Region) -> Var {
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

    fn param(&mut self, g: &mut Graph<A>, key: Key) -> RTy {
        match key {
            Key::ConstParam(def, index) if def == self.def => {
                self.parts.get(index as usize).cloned().unwrap_or(RTy::None)
            }
            _ => self.unknown(g),
        }
    }

    fn unknown(&mut self, g: &mut Graph<A>) -> RTy {
        // What it holds can only come from the arguments.
        let v = g.fresh();
        let all = self.every_var();
        g.equate_all(&[v], &all);
        RTy::Opaque(v)
    }
}
