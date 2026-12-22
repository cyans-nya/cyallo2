//! Signatures (B4): a routine's lifetimes as universal regions in its own
//! body (B4.1), elision (B4.2), the facts it knows (B4.3), and the same
//! signature instantiated where it is called (B4.4) or made a value
//! (B4.5).

use crate::map::{Map, map_in};
use crate::mir::MirAlloc;
use cyallo_air::DefId;
use cyallo_air::program::FileId;
use cyallo_air::types::{GenericSig, ParamSig, Region, RoutineSig, TyId, TyKind};
use cyallo_hir::ItemId;
use cyallo_hir::hir::{
    ExprId, ExprKind, GenericParamKind, ItemKind, PathRef, SegmentName, SelfMode, TypeKind,
};
use cyallo_lexer::Symbol;

use super::layout::{Cx, Layouts};
use super::rty::{Graph, Key, Lt, RTy, Universal, Var};
use crate::ty::Types;

/// What a signature's lifetimes become.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    /// Universal regions of the routine's own body (B4.1).
    Body,
    /// Fresh variables for one call, generic parameters left as holes
    /// (B4.4).
    Call,
    /// Fresh variables for a routine made a value; each generic
    /// parameter one opaque variable (B4.5).
    Value,
}

/// A signature, its lifetimes given variables.
pub(super) struct Instance<A: MirAlloc> {
    pub params: Vec<RTy>,
    pub ret: RTy,
    /// The variable of each lifetime by name.
    pub names: Map<Symbol, Var, A>,
    /// Written facts, `(sup, sub)`: the routine's own and its `impl`'s.
    pub written: Vec<(Var, Var)>,
    /// The facts written in the routine's own brackets.
    pub own_written: Vec<(Var, Var)>,
    /// The facts written in its `impl`'s brackets.
    pub header_written: Vec<(Var, Var)>,
    /// `Self`, for a member of an `impl`.
    pub self_rty: Option<RTy>,
    /// Each trait the routine's own parameters are bounded by.
    pub bounds: Vec<Bound>,
    /// In [`Mode::Value`], the opaque variable of each generic parameter.
    pub keyed: Map<Key, Var, A>,
    /// True if an elided lifetime of the result had no rule to give it
    /// one (B4.2).
    pub needs_name: bool,
}

/// Lays out a signature's types (B4.2).
struct SigCx<A: MirAlloc> {
    mode: Mode,
    names: Map<Symbol, Var, A>,
    /// The distinct lifetimes of the parameters.
    inputs: Vec<Var>,
    output: bool,
    /// What an elided lifetime of the result is.
    choice: Option<Var>,
    needs_name: bool,
    /// The result's lifetime when no rule gives one, in a call.
    loose: Option<Var>,
    /// Each generic parameter's opaque variable, for [`Mode::Value`].
    keyed: Map<Key, Var, A>,
    owned: Var,
    /// `Self`, in a method of an `impl`.
    self_rty: Option<RTy>,
}

impl<A: MirAlloc> SigCx<A> {
    fn new(mode: Mode, owned: Var, alloc: A) -> Self {
        Self {
            mode,
            names: map_in(alloc.clone()),
            inputs: Vec::new(),
            output: false,
            choice: None,
            needs_name: false,
            loose: None,
            keyed: map_in(alloc),
            owned,
            self_rty: None,
        }
    }

    fn new_var(&self, g: &mut Graph<A>, kind: Universal) -> Var {
        match self.mode {
            Mode::Body => g.universal(kind),
            Mode::Call | Mode::Value => g.fresh(),
        }
    }

    fn input(&mut self, v: Var) -> Var {
        if !self.output && !self.inputs.contains(&v) {
            self.inputs.push(v);
        }
        v
    }

    /// An elided lifetime of the result with no rule to give it one.
    fn unnamed(&mut self, g: &mut Graph<A>, report: bool) -> Var {
        match self.mode {
            Mode::Body => {
                self.needs_name |= report;
                self.owned
            }
            Mode::Call | Mode::Value => *self.loose.get_or_insert_with(|| g.fresh()),
        }
    }
}

impl<A: MirAlloc> Cx<A> for SigCx<A> {
    fn region(&mut self, g: &mut Graph<A>, region: &Region) -> Var {
        match region {
            Region::Named(name) => {
                let v = match self.names.get(name) {
                    Some(&v) => v,
                    None => {
                        let v = self.new_var(g, Universal::Named(*name));
                        self.names.insert(*name, v);
                        v
                    }
                };
                self.input(v)
            }
            Region::Inferred => g.fresh(),
            Region::Elided | Region::Anonymous if !self.output => {
                let v = self.new_var(g, Universal::Elided(0));
                self.input(v)
            }
            Region::Elided | Region::Anonymous => match self.choice {
                Some(v) => v,
                None => self.unnamed(g, true),
            },
        }
    }

    fn param(&mut self, g: &mut Graph<A>, key: Key) -> RTy {
        if key == Key::SelfTy
            && let Some(rty) = self.self_rty.clone()
        {
            for v in rty.vars() {
                self.input(v);
            }
            return rty;
        }
        match self.mode {
            Mode::Body => RTy::Opaque(g.param_region(key)),
            Mode::Call => RTy::Hole(Some(key)),
            Mode::Value => RTy::Opaque(*self.keyed.entry(key).or_insert_with(|| g.fresh())),
        }
    }

    fn unknown(&mut self, g: &mut Graph<A>) -> RTy {
        match self.mode {
            Mode::Call => RTy::Hole(None),
            Mode::Body | Mode::Value if self.output => match self.choice {
                Some(v) => RTy::Opaque(v),
                None => RTy::Opaque(self.unnamed(g, false)),
            },
            Mode::Body | Mode::Value => {
                let v = self.new_var(g, Universal::Elided(0));
                RTy::Opaque(v)
            }
        }
    }

    fn capture(&mut self, g: &mut Graph<A>) -> Var {
        // Q45.5: a routine type's capture bound is an elided lifetime,
        // but where elision gives none it borrows nothing, unreported.
        if !self.output {
            return self.region(g, &Region::Elided);
        }
        match self.choice {
            Some(v) => v,
            None => match self.mode {
                Mode::Body => self.owned,
                Mode::Call | Mode::Value => g.fresh(),
            },
        }
    }
}

/// Instantiates `def`'s signature, or `None` if it has none, or its
/// parameters aren't `arity` arguments.
pub(super) fn instantiate<A: MirAlloc>(
    layouts: &mut Layouts<'_, A>,
    g: &mut Graph<A>,
    def: DefId,
    mode: Mode,
    arity: Option<usize>,
) -> Option<Instance<A>> {
    let types = layouts.types;
    let sig: &RoutineSig = types.table.routines.get(&def)?;
    let mut cx = SigCx::new(mode, layouts.owned, layouts.alloc.clone());
    // `Self` is the `impl`'s self type; AIR's `self_types` holds the type
    // of the `self` value, which may be `&Self`.
    if let Some((_, Some(ty))) = impl_of(layouts.types, def) {
        let rty = layouts.layout(g, ty, &mut cx);
        cx.self_rty = Some(rty);
    }
    let (own, header) = written_facts(layouts, def, sig);
    let mut facts = |list: Vec<(Symbol, Vec<Symbol>)>, cx: &mut SigCx<A>| {
        let mut out = Vec::new();
        for (name, outlives) in list {
            let sup = cx.region(g, &Region::Named(name));
            for o in outlives {
                let sub = cx.region(g, &Region::Named(o));
                out.push((sup, sub));
            }
        }
        out
    };
    let own_written = facts(own, &mut cx);
    let header_written = facts(header, &mut cx);
    let written = own_written.iter().chain(&header_written).copied().collect();
    // Lifetimes from the brackets aren't inputs for elision unless a
    // parameter names them.
    cx.inputs.clear();
    let mut params = Vec::new();
    let mut self_ref = None;
    for p in &sig.params {
        let rty = match p {
            ParamSig::Value(ty) | ParamSig::SelfTyped(ty) => layouts.layout(g, *ty, &mut cx),
            ParamSig::SelfShort(mode) => {
                let inner = cx.param(g, Key::SelfTy);
                match mode {
                    SelfMode::Value => inner,
                    SelfMode::Ref | SelfMode::RefMut => {
                        let region = cx.region(g, &Region::Elided);
                        self_ref = Some(region);
                        RTy::Ref {
                            region: Lt::Var(region),
                            mutable: *mode == SelfMode::RefMut,
                            inner: Box::new(inner),
                        }
                    }
                }
            }
            ParamSig::Const { .. } | ParamSig::Lifetime(_) => continue,
        };
        params.push(rty);
    }
    if arity.is_some_and(|n| n != params.len()) {
        return None;
    }
    cx.output = true;
    cx.choice = match cx.inputs[..] {
        [only] => Some(only),
        _ => self_ref,
    };
    let ret = layouts.layout(g, sig.ret, &mut cx);
    let mut bounds = Vec::new();
    for (index, generic) in sig.generics.iter().enumerate() {
        if let GenericSig::Type {
            bound: Some(bound), ..
        } = *generic
        {
            let key = Key::Param(def, index as u32);
            lay_bounds(layouts, g, &mut cx, key, bound, &mut bounds);
        }
    }
    Some(Instance {
        params,
        ret,
        names: cx.names,
        written,
        own_written,
        header_written,
        self_rty: cx.self_rty,
        keyed: cx.keyed,
        needs_name: cx.needs_name,
        bounds,
    })
}

/// One trait a type parameter is bounded by, its arguments laid out: `T`
/// in `U: From(T)`.
pub(super) struct Bound {
    /// The parameter bounded.
    pub key: Key,
    pub trait_def: DefId,
    pub args: Vec<RTy>,
    /// The associated `const`s the bound fixes through this trait.
    pub consts: Vec<(Symbol, RTy)>,
}

impl Bound {
    /// This bound with each parameter in `known` put in its arguments.
    pub fn filled<A: MirAlloc>(&self, known: &Map<Key, RTy, A>) -> Self {
        let fill = |k: Option<Key>| k.and_then(|k| known.get(&k).cloned()).unwrap_or(RTy::None);
        Self {
            key: self.key,
            trait_def: self.trait_def,
            args: self.args.iter().map(|a| a.fill(&fill)).collect(),
            consts: self
                .consts
                .iter()
                .map(|(name, value)| (*name, value.fill(&fill)))
                .collect(),
        }
    }
}

/// Each trait `bound`, on the parameter `key`, names.
fn lay_bounds<A: MirAlloc>(
    layouts: &mut Layouts<'_, A>,
    g: &mut Graph<A>,
    cx: &mut SigCx<A>,
    key: Key,
    bound: TyId,
    out: &mut Vec<Bound>,
) {
    let mut traits = Vec::new();
    layouts.bound_traits(g, bound, cx, &mut traits);
    for (trait_def, args) in traits {
        let mut consts = Vec::new();
        let through = (bound, Some(trait_def));
        layouts.constants(g, through, cx, |name, value| (name, value), &mut consts);
        out.extend([Bound {
            key,
            trait_def,
            args,
            consts,
        }]);
    }
}

/// The bounds a body of the routine `def`, or of a closure in it, is
/// checked under: its own type parameters' and its `impl`'s, their
/// lifetimes the body's, by name.
pub(super) fn body_bounds<A: MirAlloc>(
    layouts: &mut Layouts<'_, A>,
    g: &mut Graph<A>,
    def: DefId,
    names: &mut Map<Symbol, Var, A>,
) -> Vec<Bound> {
    let types = layouts.types;
    let mut cx = SigCx::new(Mode::Body, layouts.owned, layouts.alloc.clone());
    cx.names = std::mem::replace(names, map_in(layouts.alloc.clone()));
    let mut out = Vec::new();
    if let Some(sig) = types.table.routines.get(&def) {
        for (index, generic) in sig.generics.iter().enumerate() {
            if let GenericSig::Type {
                bound: Some(bound), ..
            } = *generic
            {
                let key = Key::Param(def, index as u32);
                lay_bounds(layouts, g, &mut cx, key, bound, &mut out);
            }
        }
    }
    if let Some(item) = impl_item(layouts, def) {
        let hir = &types.program.file(item.file).hir;
        if let ItemKind::Impl { generics, .. } = hir.item(item.item).kind {
            for (index, param) in hir.list(generics).iter().enumerate() {
                if let GenericParamKind::Type {
                    bound: Some(bound), ..
                } = param.kind
                    && let Some(bound) = types.table.of(item.file, bound)
                {
                    let key = Key::Param(item, index as u32);
                    lay_bounds(layouts, g, &mut cx, key, bound, &mut out);
                }
            }
        }
    }
    *names = cx.names;
    out
}

/// Lifetimes written in brackets, each with the lifetimes it outlives.
type Written = Vec<(Symbol, Vec<Symbol>)>;

/// The lifetimes written in the brackets of `def`, and in those of its
/// `impl`.
fn written_facts<A: MirAlloc>(
    layouts: &Layouts<'_, A>,
    def: DefId,
    sig: &RoutineSig,
) -> (Written, Written) {
    let own: Written = sig
        .generics
        .iter()
        .filter_map(|g| match g {
            GenericSig::Lifetime { name, outlives } => Some((*name, outlives.clone())),
            GenericSig::Type { .. } => None,
        })
        .collect();
    let header = match impl_of(layouts.types, def) {
        Some((item, _)) => impl_written(
            layouts,
            DefId {
                file: def.file,
                item,
            },
        ),
        None => Vec::new(),
    };
    (own, header)
}

/// Every lifetime the routine `def` and its `impl` declare.
pub(super) fn declared_lifetimes<A: MirAlloc>(layouts: &Layouts<'_, A>, def: DefId) -> Vec<Symbol> {
    let Some(sig) = layouts.types.table.routines.get(&def) else {
        return Vec::new();
    };
    let (own, header) = written_facts(layouts, def, sig);
    own.into_iter()
        .chain(header)
        .map(|(name, _)| name)
        .collect()
}

/// The lifetimes written in the brackets of the `impl` item `def`.
fn impl_written<A: MirAlloc>(layouts: &Layouts<'_, A>, def: DefId) -> Written {
    let mut out = Vec::new();
    let program = layouts.types.program;
    let file = program.file(def.file);
    let hir = &file.hir;
    let name_of = |span: cyallo_lexer::Span| {
        let bytes = file
            .source
            .bytes()
            .get(span.start as usize..span.end as usize)
            .unwrap_or_default();
        program.intern(&String::from_utf8_lossy(bytes))
    };
    let ItemKind::Impl { generics, .. } = hir.item(def.item).kind else {
        return out;
    };
    for g in hir.list(generics) {
        if let GenericParamKind::Lifetime { lifetime, outlives } = g.kind
            && let Some(name) = name_of(lifetime.span)
        {
            let outlives = hir
                .list(outlives)
                .iter()
                .filter_map(|l| name_of(l.span))
                .collect();
            out.push((name, outlives));
        }
    }
    out
}

/// The name a call's callee goes by: the last segment of the path `path`.
pub(super) fn path_name(types: Types<'_>, (file, path): (FileId, ExprId)) -> Option<Symbol> {
    let at = &types.program.file(file).hir;
    let ExprKind::Path(PathRef::Written(p)) = at.expr(path).kind else {
        return None;
    };
    match at.list(p.segments).last()?.name {
        SegmentName::Ident(name) => Some(name),
        _ => None,
    }
}

/// The name of `def`, if it is a member of a trait, not of an `impl`.
pub(super) fn trait_member_name(types: Types<'_>, def: DefId) -> Option<Symbol> {
    if impl_of(types, def).is_some() {
        return None;
    }
    match types.program.file(def.file).hir.item(def.item).kind {
        ItemKind::Routine(r) => Some(r.name.name),
        _ => None,
    }
}

/// The routine named `name` among the members of the `impl` item `def`.
pub(super) fn impl_member(types: Types<'_>, def: DefId, name: Symbol) -> Option<DefId> {
    let hir = &types.program.file(def.file).hir;
    let ItemKind::Impl { items, .. } = hir.item(def.item).kind else {
        return None;
    };
    hir.list(items)
        .iter()
        .find_map(|&item| match hir.item(item).kind {
            ItemKind::Routine(r) if r.name.name == name => Some(DefId {
                file: def.file,
                item,
            }),
            _ => None,
        })
}

/// An `impl` item's header, where it is chosen.
pub(super) struct ImplHeader {
    pub self_rty: RTy,
    /// The trait it implements, with its arguments.
    pub trait_of: Option<(DefId, Vec<RTy>)>,
    /// Each trait its own type parameters are bounded by.
    pub bounds: Vec<Bound>,
    /// Each associated `const` it gives, as its value is laid out.
    pub consts: Vec<(Symbol, RTy)>,
    /// The facts its brackets write.
    pub facts: Vec<(Var, Var)>,
}

/// B4.6: the `impl` item `def` where it is chosen: its lifetimes fresh
/// variables and its type parameters holes.
pub(super) fn impl_header<A: MirAlloc>(
    layouts: &mut Layouts<'_, A>,
    g: &mut Graph<A>,
    def: DefId,
) -> Option<ImplHeader> {
    let types = layouts.types;
    let hir = &types.program.file(def.file).hir;
    let ItemKind::Impl {
        generics,
        trait_ref,
        self_ty,
        items,
    } = hir.item(def.item).kind
    else {
        return None;
    };
    let mut cx = SigCx::new(Mode::Call, layouts.owned, layouts.alloc.clone());
    let self_rty = layouts.layout(g, types.table.of(def.file, self_ty)?, &mut cx);
    let trait_of = trait_ref
        .and_then(|t| types.table.of(def.file, t))
        .and_then(|t| {
            let mut traits = Vec::new();
            layouts.bound_traits(g, t, &mut cx, &mut traits);
            traits.into_iter().next()
        });
    let mut bounds = Vec::new();
    for (index, param) in hir.list(generics).iter().enumerate() {
        if let GenericParamKind::Type {
            bound: Some(bound), ..
        } = param.kind
            && let Some(bound) = types.table.of(def.file, bound)
        {
            let key = Key::Param(def, index as u32);
            lay_bounds(layouts, g, &mut cx, key, bound, &mut bounds);
        }
    }
    let mut consts = Vec::new();
    for &item in hir.list(items) {
        if let ItemKind::Const {
            name,
            value: Some(value),
            ..
        } = hir.item(item).kind
        {
            let ty = match hir.expr(value).kind {
                ExprKind::Type(t) => types.table.of(def.file, t),
                _ => types.table.expr_type(def.file, value),
            };
            if let Some(ty) = ty {
                consts.push((name.name, layouts.layout(g, ty, &mut cx)));
            }
        }
    }
    let mut facts = Vec::new();
    for (name, outlives) in impl_written(layouts, def) {
        let sup = cx.region(g, &Region::Named(name));
        for o in outlives {
            let sub = cx.region(g, &Region::Named(o));
            facts.push((sup, sub));
        }
    }
    Some(ImplHeader {
        self_rty,
        trait_of,
        bounds,
        consts,
        facts,
    })
}

/// The `impl` that `def` is an item of, with its self type.
/// The `impl` item `def` is a member of.
pub(super) fn impl_item<A: MirAlloc>(layouts: &Layouts<'_, A>, def: DefId) -> Option<DefId> {
    impl_of(layouts.types, def).map(|(item, _)| DefId {
        file: def.file,
        item,
    })
}

/// True if `def` is a member of an `impl`.
pub(super) fn is_impl_member(types: Types<'_>, def: DefId) -> bool {
    impl_of(types, def).is_some()
}

fn impl_of(types: Types<'_>, def: DefId) -> Option<(ItemId, Option<TyId>)> {
    let hir = &types.program.file(def.file).hir;
    hir.item_ids().find_map(|item| match hir.item(item).kind {
        ItemKind::Impl { items, self_ty, .. } if hir.list(items).contains(&def.item) => {
            Some((item, types.table.of(def.file, self_ty)))
        }
        _ => None,
    })
}

/// A body's parameters from their types alone, as universal regions
/// (B4.1): a closure's, or a routine's whose signature isn't known.
pub(super) fn from_types<A: MirAlloc>(
    layouts: &mut Layouts<'_, A>,
    g: &mut Graph<A>,
    params: &[TyId],
    names: &mut Map<Symbol, Var, A>,
) -> Vec<RTy> {
    let mut cx = SigCx::new(Mode::Body, layouts.owned, layouts.alloc.clone());
    cx.names = std::mem::replace(names, map_in(layouts.alloc.clone()));
    let layouts = params
        .iter()
        .map(|&ty| layouts.layout(g, ty, &mut cx))
        .collect();
    *names = cx.names;
    layouts
}

/// For a member of a trait `impl`, the trait's member it implements:
/// `Some(None)` if that can't be found.
pub(super) fn trait_member<A: MirAlloc>(
    layouts: &Layouts<'_, A>,
    def: DefId,
) -> Option<Option<DefId>> {
    let program = layouts.types.program;
    let hir = &program.file(def.file).hir;
    let (item, _) = impl_of(layouts.types, def)?;
    let ItemKind::Impl {
        trait_ref: Some(trait_ref),
        ..
    } = hir.item(item).kind
    else {
        return None;
    };
    let ItemKind::Routine(routine) = hir.item(def.item).kind else {
        return Some(None);
    };
    let name = routine.name.name;
    let table = layouts.types.table;
    let found = table.of(def.file, trait_ref).and_then(|t| {
        let TyKind::Named(trait_def) = table.kind(t) else {
            return None;
        };
        let trait_hir = &program.file(trait_def.file).hir;
        let ItemKind::Const {
            value: Some(value), ..
        } = trait_hir.item(trait_def.item).kind
        else {
            return None;
        };
        let ExprKind::Type(ty) = trait_hir.expr(value).kind else {
            return None;
        };
        let TypeKind::Trait { items, .. } = trait_hir.ty(ty).kind else {
            return None;
        };
        trait_hir
            .list(items)
            .iter()
            .find_map(|&member| match trait_hir.item(member).kind {
                ItemKind::Routine(r) if r.name.name == name => Some(DefId {
                    file: trait_def.file,
                    item: member,
                }),
                _ => None,
            })
    });
    Some(found)
}

/// B4.6: the facts the trait's member `trait_def` gives an `impl`'s
/// member whose own layouts are `params` and `ret`, as `(sup, sub)` among
/// the `impl` member's regions. A fact about a region the two signatures
/// don't line up is left out, which only gives the member less.
pub(super) fn trait_facts<A: MirAlloc>(
    layouts: &mut Layouts<'_, A>,
    g: &mut Graph<A>,
    trait_def: DefId,
    params: &[RTy],
    ret: &RTy,
) -> Vec<(Var, Var)> {
    let Some(inst) = instantiate(layouts, g, trait_def, Mode::Call, Some(params.len())) else {
        return Vec::new();
    };
    let mut pairing = Pairing::new_in(layouts.alloc.clone());
    for (concrete, template) in params.iter().zip(&inst.params).chain([(ret, &inst.ret)]) {
        pairing.pair(concrete, template);
    }
    let fill = |k: Option<Key>| {
        k.and_then(|k| pairing.bindings.get(&k).cloned())
            .unwrap_or(RTy::None)
    };
    let mut facts = inst.written.clone();
    for template in inst.params.iter().chain([&inst.ret]) {
        layouts.implied(g, &template.fill(&fill), &mut facts);
    }
    let theirs: Vec<Var> = inst.names.values().copied().collect();
    let map = |v: Var| match pairing.map.get(&v) {
        Some(&mine) => Some(mine),
        None if theirs.contains(&v) => None,
        None => Some(v),
    };
    facts
        .into_iter()
        .filter_map(|(a, b)| Some((map(a)?, map(b)?)))
        .collect()
}

/// Lines up an `impl` member's layouts with its trait member's.
struct Pairing<A: MirAlloc> {
    /// Each of the trait's variables, by the `impl`'s it stands for.
    map: Map<Var, Var, A>,
    /// What each generic parameter of the trait, and `Self`, is.
    bindings: Map<Key, RTy, A>,
}

impl<A: MirAlloc> Pairing<A> {
    fn new_in(alloc: A) -> Self {
        Self {
            map: map_in(alloc.clone()),
            bindings: map_in(alloc),
        }
    }

    fn lt(&mut self, mine: Lt, theirs: Lt) {
        if let (Lt::Var(m), Lt::Var(t)) = (mine, theirs) {
            self.map.entry(t).or_insert(m);
        }
    }

    fn pair(&mut self, mine: &RTy, theirs: &RTy) {
        match (mine, theirs) {
            (_, RTy::Hole(Some(key))) => {
                self.bindings.entry(*key).or_insert_with(|| mine.clone());
            }
            (
                RTy::Ref {
                    region: a,
                    inner: ia,
                    ..
                },
                RTy::Ref {
                    region: b,
                    inner: ib,
                    ..
                },
            ) => {
                self.lt(*a, *b);
                self.pair(ia, ib);
            }
            (RTy::Lifetime(a), RTy::Lifetime(b)) => self.lt(*a, *b),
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
                for ((_, a), (_, b)) in pa.iter().zip(pb) {
                    self.pair(a, b);
                }
            }
            (RTy::Routine(a), RTy::Routine(b)) if a.params.len() == b.params.len() => {
                self.lt(a.capture, b.capture);
                for (pa, pb) in a.params.iter().zip(&b.params) {
                    self.pair(pa, pb);
                }
                self.pair(&a.ret, &b.ret);
            }
            _ => {}
        }
    }
}
