//! Region layouts (B1.1, B4.7): a value's regions laid out as its type
//! is, one variable at each position a region can be, and the outlives
//! constraints that relate two layouts.
//!
//! A layout ([`RTy`]) is built from AIR's type by a `Cx` (`layout`), which says
//! what each lifetime and generic parameter stands for: in a body, a
//! fresh variable or a universal one; in a callee's signature, one
//! instantiated for the call (B4.4). A type MIR doesn't know, or that
//! only a later stage can tell (`T::Item`), is *opaque*: one variable for
//! every region in it, related both ways to everything it meets, which
//! only rejects more.
//!
//! A routine type keeps its elided lifetimes *bound* (B4.5): each is a
//! [`Lt::Bound`], instantiated afresh at each call. Relating two routine
//! types makes the bound lifetimes of the more general side placeholders,
//! universal regions no fact names, as rustc does for higher-ranked
//! subtyping.

use crate::map::{Map, map_in};
use crate::mir::MirAlloc;
use cyallo_air::types::TyId;

use cyallo_air::DefId;
use cyallo_hir::hir::PointerKind;
use cyallo_lexer::{Span, Symbol};

/// A region variable.
pub(super) type Var = usize;

/// How a position relates to the whole type (B4.7).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Variance {
    Co,
    Contra,
    Inv,
}

impl Variance {
    /// The variance of a position at `inner` inside one at `self`.
    pub fn then(self, inner: Self) -> Self {
        match (self, inner) {
            (Self::Inv, _) | (_, Self::Inv) => Self::Inv,
            (Self::Co, v) => v,
            (Self::Contra, Self::Co) => Self::Contra,
            (Self::Contra, Self::Contra) => Self::Co,
        }
    }

    /// One parameter used at two positions.
    pub fn join(self, other: Self) -> Self {
        if self == other { self } else { Self::Inv }
    }
}

/// A lifetime in a layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Lt {
    Var(Var),
    /// A routine type's own lifetime, bound in it (B4.5).
    Bound(u32),
}

/// A generic parameter a callee's signature is generic over.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Key {
    Param(DefId, u32),
    ConstParam(DefId, u32),
    SelfTy,
    /// An associated type the body can't see into, such as `I::Item`, by its
    /// type: the same base and name are the same type (Q55).
    Projection(TyId),
}

/// What a [`RTy::Node`] is made by.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Head {
    Tuple,
    Array,
    Slice,
    Pointer(PointerKind),
    /// A type a call builds; its parts are its arguments, in order.
    Apply(DefId),
    /// A trait object: its own lifetime bound, then each of its traits.
    Dyn,
    /// One trait of a trait object; its parts are the trait's arguments.
    Trait(DefId),
    /// An associated `const` a trait object's bound fixes, as `Item` in
    /// `dyn It[Item = &'a i64]`; its one part is the value.
    Const(Symbol),
}

/// A value's regions, laid out as its type is.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum RTy {
    /// Holds no region.
    None,
    /// `&'r T` or `&'r mut T`.
    Ref {
        region: Lt,
        mutable: bool,
        inner: Box<RTy>,
    },
    /// A lifetime argument of a built type.
    Lifetime(Lt),
    /// A type made of others, each at its variance.
    Node {
        head: Head,
        parts: Vec<(Variance, RTy)>,
    },
    /// `fn(A) -> R` or `proc(A) -> R`.
    Routine(Box<RoutineRTy>),
    /// A type whose structure isn't known: every region in one variable.
    Opaque(Var),
    /// In a callee's signature: a generic parameter, bound by what the
    /// call gives it; `None` for a type only a later stage can tell.
    Hole(Option<Key>),
}

/// A routine type's regions.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct RoutineRTy {
    /// The region its captures live for (Q45.5).
    pub capture: Lt,
    pub params: Vec<RTy>,
    pub ret: RTy,
    /// Bound lifetimes of the result that no rule of elision gave: each
    /// call makes every argument's regions outlive them.
    pub loose: Vec<u32>,
    /// The region of the captures a closure's body puts in its result
    /// (B4.8), which must outlive what a declared type says the result
    /// holds.
    pub leak: Lt,
    /// True if a declaration wrote the type, so its result holds only the
    /// regions it names: a call adds nothing to them (B4.5).
    pub written: bool,
}

impl RTy {
    /// Every variable in it, bound lifetimes left out.
    pub fn vars(&self) -> Vec<Var> {
        let mut out = Vec::new();
        self.collect(&mut out);
        out
    }

    /// True if it holds a region variable.
    pub fn has_vars(&self) -> bool {
        let is_var = |lt: &Lt| matches!(lt, Lt::Var(_));
        match self {
            Self::None | Self::Hole(_) => false,
            Self::Ref { region, inner, .. } => is_var(region) || inner.has_vars(),
            Self::Lifetime(l) => is_var(l),
            Self::Node { parts, .. } => parts.iter().any(|(_, p)| p.has_vars()),
            Self::Routine(r) => {
                is_var(&r.capture)
                    || is_var(&r.leak)
                    || r.params.iter().any(Self::has_vars)
                    || r.ret.has_vars()
            }
            Self::Opaque(_) => true,
        }
    }

    /// The variables that outlive `'a` where the type does: all but those
    /// of a trait object's trait arguments, which its bound stands for.
    pub fn outliving_vars(&self) -> Vec<Var> {
        match self {
            Self::Node {
                head: Head::Dyn,
                parts,
            } => parts.iter().take(1).flat_map(|(_, p)| p.vars()).collect(),
            Self::Ref { region, inner, .. } => {
                let mut out = inner.outliving_vars();
                if let Lt::Var(v) = region {
                    out.push(*v);
                }
                out
            }
            Self::Node { parts, .. } => {
                parts.iter().flat_map(|(_, p)| p.outliving_vars()).collect()
            }
            _ => self.vars(),
        }
    }

    fn collect(&self, out: &mut impl Extend<Var>) {
        let var = |lt: &Lt| match lt {
            Lt::Var(v) => Some(*v),
            _ => None,
        };
        match self {
            Self::None | Self::Hole(_) => {}
            Self::Ref { region, inner, .. } => {
                out.extend(var(region));
                inner.collect(out);
            }
            Self::Lifetime(l) => out.extend(var(l)),
            Self::Node { parts, .. } => parts.iter().for_each(|(_, p)| p.collect(out)),
            Self::Routine(r) => {
                out.extend(var(&r.capture));
                out.extend(var(&r.leak));
                r.params.iter().for_each(|p| p.collect(out));
                r.ret.collect(out);
            }
            Self::Opaque(v) => out.extend([*v]),
        }
    }

    /// Each lifetime of it, bound ones too, in the order [`Self::map_lt`]
    /// meets them: the same place in two layouts of one type.
    pub fn lifetimes(&self) -> Vec<Lt> {
        let mut out = Vec::new();
        // Only the walk is wanted, not the copy it makes.
        let _ = self.map_lt(&mut |lt| {
            out.push(lt);
            lt
        });
        out
    }

    /// `Some(mutable)` if it is a reference.
    pub fn reference(&self) -> Option<bool> {
        match self {
            Self::Ref { mutable, .. } => Some(*mutable),
            _ => None,
        }
    }

    /// The same layout with each lifetime replaced by `f`'s.
    pub fn map_lt(&self, f: &mut impl FnMut(Lt) -> Lt) -> Self {
        match self {
            Self::None | Self::Hole(_) | Self::Opaque(_) => self.clone(),
            Self::Ref {
                region,
                mutable,
                inner,
            } => Self::Ref {
                region: f(*region),
                mutable: *mutable,
                inner: Box::new(inner.map_lt(f)),
            },
            Self::Lifetime(l) => Self::Lifetime(f(*l)),
            Self::Node { head, parts } => Self::Node {
                head: *head,
                parts: parts.iter().map(|(v, p)| (*v, p.map_lt(f))).collect(),
            },
            Self::Routine(r) => Self::Routine(Box::new(RoutineRTy {
                capture: f(r.capture),
                params: r.params.iter().map(|p| p.map_lt(f)).collect(),
                ret: r.ret.map_lt(f),
                loose: r.loose.clone(),
                leak: f(r.leak),
                written: r.written,
            })),
        }
    }

    /// The key of each hole, in order.
    pub fn holes(&self) -> Vec<Option<Key>> {
        let mut out = Vec::new();
        self.holes_into(&mut out);
        out
    }

    pub fn holes_into(&self, out: &mut impl Extend<Option<Key>>) {
        match self {
            Self::Hole(k) => out.extend([*k]),
            Self::None | Self::Opaque(_) | Self::Lifetime(_) => {}
            Self::Ref { inner, .. } => inner.holes_into(out),
            Self::Node { parts, .. } => parts.iter().for_each(|(_, p)| p.holes_into(out)),
            Self::Routine(r) => {
                r.params.iter().for_each(|p| p.holes_into(out));
                r.ret.holes_into(out);
            }
        }
    }

    /// The same layout with each hole replaced by `f`'s.
    pub fn fill(&self, f: &impl Fn(Option<Key>) -> RTy) -> Self {
        self.rewrite(&|r| match r {
            Self::Hole(k) => Some(f(*k)),
            _ => None,
        })
    }

    /// The same layout with each opaque part of the variable `var`
    /// replaced by `with`.
    pub fn put(&self, var: Var, with: &RTy) -> Self {
        self.rewrite(&|r| match r {
            Self::Opaque(v) if *v == var => Some(with.clone()),
            _ => None,
        })
    }

    /// The same layout with each part `f` gives a replacement for
    /// replaced, outermost first.
    fn rewrite(&self, f: &impl Fn(&RTy) -> Option<RTy>) -> Self {
        if let Some(r) = f(self) {
            return r;
        }
        match self {
            Self::Hole(_) | Self::None | Self::Opaque(_) | Self::Lifetime(_) => self.clone(),
            Self::Ref {
                region,
                mutable,
                inner,
            } => Self::Ref {
                region: *region,
                mutable: *mutable,
                inner: Box::new(inner.rewrite(f)),
            },
            Self::Node { head, parts } => Self::Node {
                head: *head,
                parts: parts.iter().map(|(v, p)| (*v, p.rewrite(f))).collect(),
            },
            Self::Routine(r) => Self::Routine(Box::new(RoutineRTy {
                capture: r.capture,
                params: r.params.iter().map(|p| p.rewrite(f)).collect(),
                ret: r.ret.rewrite(f),
                loose: r.loose.clone(),
                leak: r.leak,
                written: r.written,
            })),
        }
    }
}

/// A region the body doesn't choose (B4.1): it holds every point of the
/// body, and its own end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Universal {
    /// `'a`, from the brackets of the routine or its `impl`.
    Named(Symbol),
    /// An elided lifetime of a parameter, numbered from 1 as rustc does.
    Elided(u32),
    /// `'body` (B1.4).
    Body,
    /// What a `fn` or `proc` value bounded by no lifetime may borrow:
    /// nothing (Q45.5). Every region is known to be outlived by it.
    Owned,
    /// What a closure captured under one name, inside its body (B4.8).
    Captures(Symbol),
    /// What a type parameter or `Self` borrows, in a body, which can't see
    /// into it. It has only the facts the signature gives it (B4.3).
    Param(Key),
    /// What the associated types a body can't see into borrow. No fact is
    /// ever known of one, so they share a region.
    Associated,
    /// A bound lifetime of a routine type, while two are related.
    Placeholder,
}

/// The constraints of a body: its variables, which outlive which, and
/// which are universal.
#[derive(Debug)]
pub(super) struct Graph<A: MirAlloc> {
    pub vars: usize,
    /// `(sup, sub, span)`: `sup` outlives `sub`, required by the code at
    /// `span`, if any.
    pub edges: Vec<(Var, Var, Option<Span>)>,
    pub universals: Vec<(Var, Universal)>,
    /// The region of each type the body can't see into.
    params: Map<Key, Var, A>,
    /// The region of every associated type the body can't see into.
    associated: Option<Var>,
    /// The span of the code whose constraints are being added.
    pub span: Option<Span>,
    elided: u32,
    /// What the graph's maps are allocated with.
    pub alloc: A,
}

impl<A: MirAlloc> Graph<A> {
    pub fn new_in(alloc: A) -> Self {
        Self {
            vars: 0,
            edges: Vec::new(),
            universals: Vec::new(),
            params: map_in(alloc.clone()),
            associated: None,
            span: None,
            elided: 0,
            alloc,
        }
    }

    pub fn fresh(&mut self) -> Var {
        self.vars += 1;
        self.vars - 1
    }

    pub fn universal(&mut self, kind: Universal) -> Var {
        let kind = match kind {
            Universal::Elided(_) => {
                self.elided += 1;
                Universal::Elided(self.elided)
            }
            other => other,
        };
        let var = self.fresh();
        self.universals.push((var, kind));
        var
    }

    /// The universal region of the type `key`, which the body can't see
    /// into, the same wherever the body names it.
    pub fn param_region(&mut self, key: Key) -> Var {
        let found = match key {
            Key::Projection(_) => self.associated,
            _ => self.params.get(&key).copied(),
        };
        if let Some(var) = found {
            return var;
        }
        if let Key::Projection(_) = key {
            let var = self.universal(Universal::Associated);
            self.associated = Some(var);
            var
        } else {
            let var = self.universal(Universal::Param(key));
            self.params.insert(key, var);
            var
        }
    }

    /// The type parameter or `Self` whose own region `var` is, if any.
    pub fn param_of(&self, var: Var) -> Option<Key> {
        self.params
            .iter()
            .find(|&(_, &v)| v == var)
            .map(|(&key, _)| key)
    }

    /// True if `var` is the associated types' region.
    pub fn is_associated(&self, var: Var) -> bool {
        self.associated == Some(var)
    }

    /// True if `var` is what a type the body can't see into borrows.
    fn is_opaque_type(&self, var: Var) -> bool {
        self.associated == Some(var) || self.params.values().any(|&v| v == var)
    }

    /// Each of `held` may hold what any of `of` does, where the code that
    /// fills it isn't followed. What a type the body can't see into holds
    /// is fixed by the type, which checking has matched, so nothing is
    /// asked of its region; it flows into the others one way.
    pub fn may_hold(&mut self, held: &[Var], of: &[Var]) {
        for &a in held {
            if self.is_opaque_type(a) {
                continue;
            }
            for &b in of {
                self.outlives(b, a);
                if !self.is_opaque_type(b) {
                    self.outlives(a, b);
                }
            }
        }
    }

    /// Asks `from` to outlive `to`, as a value that may move from one into
    /// the other does, unless `to` is a type's own region (see
    /// [`Self::may_hold`]).
    pub fn may_flow(&mut self, from: Var, to: Var) {
        if !self.is_opaque_type(to) {
            self.outlives(from, to);
        }
    }

    /// `sup` outlives `sub`.
    pub fn outlives(&mut self, sup: Var, sub: Var) {
        if sup != sub {
            self.edges.push((sup, sub, self.span));
        }
    }

    pub fn equate(&mut self, a: Var, b: Var) {
        self.outlives(a, b);
        self.outlives(b, a);
    }

    /// Equates every variable of `a` with every one of `b`.
    pub fn equate_all(&mut self, a: &[Var], b: &[Var]) {
        for &x in a {
            for &y in b {
                self.equate(x, y);
            }
        }
    }

    fn relate_lt(&mut self, sub: Lt, sup: Lt, v: Variance) {
        let (Lt::Var(a), Lt::Var(b)) = (sub, sup) else {
            return;
        };
        match v {
            Variance::Co => self.outlives(a, b),
            Variance::Contra => self.outlives(b, a),
            Variance::Inv => self.equate(a, b),
        }
    }

    /// A copy of `rty`'s structure with fresh variables.
    pub fn fresh_copy(&mut self, rty: &RTy) -> RTy {
        let mut map: Map<Var, Var, A> = map_in(self.alloc.clone());
        let mut out = rty.map_lt(&mut |lt| match lt {
            Lt::Var(v) => Lt::Var(*map.entry(v).or_insert_with(|| self.fresh())),
            bound => bound,
        });
        rename_opaque(&mut out, self);
        out
    }

    /// B1.2: a value laid out as `sub` goes where `sup` is, at variance
    /// `v`: `Co` asks `sub` to be a subtype of `sup`.
    pub fn relate(&mut self, sub: &RTy, sup: &RTy, v: Variance) {
        match (sub, sup) {
            (RTy::None, _) | (_, RTy::None) | (RTy::Hole(_), _) | (_, RTy::Hole(_)) => {}
            (RTy::Opaque(a), other) | (other, RTy::Opaque(a)) => {
                let vars = other.vars();
                self.equate_all(&[*a], &vars);
            }
            (
                RTy::Ref {
                    region: a,
                    mutable: ma,
                    inner: ia,
                },
                RTy::Ref {
                    region: b,
                    mutable: mb,
                    inner: ib,
                },
            ) => {
                self.relate_lt(*a, *b, v);
                let inner = if *ma || *mb {
                    Variance::Inv
                } else {
                    Variance::Co
                };
                self.relate(ia, ib, v.then(inner));
            }
            (RTy::Lifetime(a), RTy::Lifetime(b)) => self.relate_lt(*a, *b, v),
            (
                RTy::Node {
                    head: ha,
                    parts: pa,
                },
                RTy::Node {
                    head: hb,
                    parts: pb,
                },
            ) if ha == hb && pa.len() == pb.len() => {
                for ((_, a), (pv, b)) in pa.iter().zip(pb) {
                    self.relate(a, b, v.then(*pv));
                }
            }
            (RTy::Routine(a), RTy::Routine(b)) if a.params.len() == b.params.len() => {
                self.relate_lt(a.capture, b.capture, v);
                match v {
                    Variance::Co => self.relate_routines(a, b),
                    Variance::Contra => self.relate_routines(b, a),
                    Variance::Inv => {
                        self.relate_routines(a, b);
                        self.relate_routines(b, a);
                    }
                }
            }
            _ => {
                let (a, b) = (sub.vars(), sup.vars());
                self.equate_all(&a, &b);
            }
        }
    }

    /// `sub` a subtype of `sup`, both routine types: `sup`'s bound
    /// lifetimes become placeholders, `sub`'s fresh variables (B4.5).
    fn relate_routines(&mut self, sub: &RoutineRTy, sup: &RoutineRTy) {
        // The placeholders before `sub`'s variables, which may hold them:
        // an older variable may not (`Universals::violations`).
        let sup = self.instantiate(sup, true);
        let sub = self.instantiate(sub, false);
        for (a, b) in sub.params.iter().zip(&sup.params) {
            self.relate(b, a, Variance::Co);
        }
        self.relate(&sub.ret, &sup.ret, Variance::Co);
        self.leak_into(&sub, &sup);
    }

    /// What `sub`'s body puts in its result of what it captured goes where
    /// `sup`'s result may hold it: each region of a declared type's result
    /// must be outlived by it, and another type carries it on.
    pub(super) fn leak_into(&mut self, sub: &RoutineRTy, sup: &RoutineRTy) {
        if sup.written {
            let Lt::Var(leak) = sub.leak else { return };
            for v in sup.ret.vars() {
                self.outlives(leak, v);
            }
        } else {
            self.relate_lt(sub.leak, sup.leak, Variance::Co);
        }
    }

    /// `r` with each bound lifetime given a variable: a placeholder, or a
    /// fresh one. A loose lifetime is outlived by every argument's.
    pub fn instantiate(&mut self, r: &RoutineRTy, placeholders: bool) -> RoutineRTy {
        let mut map: Map<u32, Var, A> = map_in(self.alloc.clone());
        let mut lt = |lt: Lt, g: &mut Self| match lt {
            Lt::Bound(k) => Lt::Var(*map.entry(k).or_insert_with(|| {
                if placeholders {
                    g.universal(Universal::Placeholder)
                } else {
                    g.fresh()
                }
            })),
            var => var,
        };
        let params: Vec<RTy> = r
            .params
            .iter()
            .map(|p| p.map_lt(&mut |l| lt(l, self)))
            .collect();
        let ret = r.ret.map_lt(&mut |l| lt(l, self));
        let inputs: Vec<Var> = params.iter().flat_map(RTy::vars).collect();
        for k in &r.loose {
            if let Lt::Var(out) = lt(Lt::Bound(*k), self) {
                for &i in &inputs {
                    self.outlives(i, out);
                }
            }
        }
        RoutineRTy {
            capture: r.capture,
            params,
            ret,
            loose: Vec::new(),
            leak: r.leak,
            written: r.written,
        }
    }
}

/// Gives each opaque variable in `rty` a fresh one.
fn rename_opaque<A: MirAlloc>(rty: &mut RTy, g: &mut Graph<A>) {
    match rty {
        // A type's own region is the same in every copy of it.
        RTy::Opaque(v) if !g.is_opaque_type(*v) => *v = g.fresh(),
        RTy::Opaque(_) => {}
        RTy::Ref { inner, .. } => rename_opaque(inner, g),
        RTy::Node { parts, .. } => parts.iter_mut().for_each(|(_, p)| rename_opaque(p, g)),
        RTy::Routine(r) => {
            r.params.iter_mut().for_each(|p| rename_opaque(p, g));
            rename_opaque(&mut r.ret, g);
        }
        RTy::None | RTy::Hole(_) | RTy::Lifetime(_) => {}
    }
}

/// Matches a value's layout against a callee's signature, which has
/// holes for its generic parameters (B4.4).
#[derive(Debug)]
pub(super) struct Unify<A: MirAlloc> {
    pub bindings: Map<Key, RTy, A>,
    /// The variables of what went where a hole only a later stage can
    /// tell, or where a value's structure wasn't known.
    pub deferred: Vec<Var>,
}

impl<A: MirAlloc> Unify<A> {
    pub fn new_in(alloc: A) -> Self {
        Self {
            bindings: map_in(alloc),
            deferred: Vec::new(),
        }
    }

    /// `concrete` against `template`, at variance `v` (`Co`: the
    /// concrete value is a subtype of the template).
    pub fn unify(&mut self, g: &mut Graph<A>, concrete: &RTy, template: &RTy, v: Variance) {
        match (concrete, template) {
            (_, RTy::Hole(Some(key))) => {
                let bound = match self.bindings.get(key) {
                    Some(b) => b.clone(),
                    None => {
                        let copy = g.fresh_copy(concrete);
                        self.bindings.insert(*key, copy.clone());
                        copy
                    }
                };
                g.relate(concrete, &bound, v);
            }
            (_, RTy::Hole(None)) => self.deferred.extend(concrete.vars()),
            (RTy::Opaque(o), _) => {
                let vars = template.vars();
                g.equate_all(&[*o], &vars);
                self.deferred.push(*o);
            }
            (
                RTy::Ref {
                    region: a,
                    mutable: ma,
                    inner: ia,
                },
                RTy::Ref {
                    region: b,
                    mutable: mb,
                    inner: ib,
                },
            ) => {
                g.relate_lt(*a, *b, v);
                let inner = if *ma || *mb {
                    Variance::Inv
                } else {
                    Variance::Co
                };
                self.unify(g, ia, ib, v.then(inner));
            }
            (
                RTy::Node {
                    head: ha,
                    parts: pa,
                },
                RTy::Node {
                    head: hb,
                    parts: pb,
                },
            ) if ha == hb && pa.len() == pb.len() => {
                for ((_, a), (pv, b)) in pa.iter().zip(pb) {
                    self.unify(g, a, b, v.then(*pv));
                }
            }
            (RTy::Routine(a), RTy::Routine(b)) if a.params.len() == b.params.len() => {
                g.relate_lt(a.capture, b.capture, v);
                let (a, b) = match v {
                    Variance::Co => {
                        let b = g.instantiate(b, true);
                        (g.instantiate(a, false), b)
                    }
                    Variance::Contra => (g.instantiate(a, true), g.instantiate(b, false)),
                    Variance::Inv => (g.instantiate(a, false), g.instantiate(b, false)),
                };
                for (pa, pb) in a.params.iter().zip(&b.params) {
                    self.unify(g, pa, pb, v.then(Variance::Contra));
                }
                self.unify(g, &a.ret, &b.ret, v);
                if v == Variance::Co {
                    g.leak_into(&a, &b);
                    // A generic result, as `U` in `f: proc() -> U`, takes
                    // the value's own result, leak and all.
                    if let Lt::Var(leak) = a.leak
                        && template_has_hole(&b.ret)
                    {
                        for r in a.ret.vars() {
                            g.outlives(leak, r);
                        }
                    }
                }
            }
            (RTy::None, _) => {}
            _ if !template_has_hole(template) => g.relate(concrete, template, v),
            _ => self.deferred.extend(concrete.vars()),
        }
    }
}

fn template_has_hole(rty: &RTy) -> bool {
    match rty {
        RTy::Hole(_) => true,
        RTy::Ref { inner, .. } => template_has_hole(inner),
        RTy::Node { parts, .. } => parts.iter().any(|(_, p)| template_has_hole(p)),
        RTy::Routine(r) => r.params.iter().any(template_has_hole) || template_has_hole(&r.ret),
        RTy::None | RTy::Lifetime(_) | RTy::Opaque(_) => false,
    }
}
