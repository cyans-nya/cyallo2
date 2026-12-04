//! Signatures (B4): a routine's lifetimes as universal regions in its own
//! body (B4.1), elision (B4.2), the facts it knows (B4.3), and the same
//! signature instantiated where it is called (B4.4) or made a value
//! (B4.5).

use std::collections::HashMap;

use cyallo_air::DefId;
use cyallo_air::types::{GenericSig, ParamSig, Region, RoutineSig, TyId};
use cyallo_hir::ItemId;
use cyallo_hir::hir::{GenericParamKind, ItemKind, SelfMode};
use cyallo_lexer::Symbol;

use super::layout::{Cx, Layouts};
use super::rty::{Graph, Key, Lt, RTy, Universal, Var};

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
pub(super) struct Instance {
    pub params: Vec<RTy>,
    pub ret: RTy,
    /// The variable of each lifetime by name.
    pub names: HashMap<Symbol, Var>,
    /// Written facts, `(sup, sub)`.
    pub written: Vec<(Var, Var)>,
    /// True if an elided lifetime of the result had no rule to give it
    /// one (B4.2).
    pub needs_name: bool,
}

/// Lays out a signature's types (B4.2).
struct SigCx {
    mode: Mode,
    names: HashMap<Symbol, Var>,
    /// The distinct lifetimes of the parameters.
    inputs: Vec<Var>,
    output: bool,
    /// What an elided lifetime of the result is.
    choice: Option<Var>,
    needs_name: bool,
    /// The result's lifetime when no rule gives one, in a call.
    loose: Option<Var>,
    /// Each generic parameter's opaque variable, for [`Mode::Value`].
    keyed: HashMap<Key, Var>,
    owned: Var,
    /// `Self`, in a method of an `impl`.
    self_rty: Option<RTy>,
}

impl SigCx {
    fn new_var(&self, g: &mut Graph, kind: Universal) -> Var {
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
    fn unnamed(&mut self, g: &mut Graph, report: bool) -> Var {
        match self.mode {
            Mode::Body => {
                self.needs_name |= report;
                self.owned
            }
            Mode::Call | Mode::Value => *self.loose.get_or_insert_with(|| g.fresh()),
        }
    }
}

impl Cx for SigCx {
    fn region(&mut self, g: &mut Graph, region: &Region) -> Var {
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

    fn param(&mut self, g: &mut Graph, key: Key) -> RTy {
        if key == Key::SelfTy
            && let Some(rty) = self.self_rty.clone()
        {
            for v in rty.vars() {
                self.input(v);
            }
            return rty;
        }
        match self.mode {
            Mode::Body => RTy::None,
            Mode::Call => RTy::Hole(Some(key)),
            Mode::Value => RTy::Opaque(*self.keyed.entry(key).or_insert_with(|| g.fresh())),
        }
    }

    fn unknown(&mut self, g: &mut Graph) -> RTy {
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

    fn capture(&mut self, g: &mut Graph) -> Var {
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
pub(super) fn instantiate(
    layouts: &mut Layouts<'_>,
    g: &mut Graph,
    def: DefId,
    mode: Mode,
    arity: Option<usize>,
) -> Option<Instance> {
    let types = layouts.types;
    let sig: &RoutineSig = types.table.routines.get(&def)?;
    let mut cx = SigCx {
        mode,
        names: HashMap::new(),
        inputs: Vec::new(),
        output: false,
        choice: None,
        needs_name: false,
        loose: None,
        keyed: HashMap::new(),
        owned: layouts.owned,
        self_rty: None,
    };
    let self_ty = types
        .table
        .self_types
        .get(&def)
        .copied()
        .or_else(|| impl_of(layouts, def).and_then(|(_, ty)| ty));
    if let Some(ty) = self_ty {
        let rty = layouts.layout(g, ty, &mut cx);
        cx.self_rty = Some(rty);
    }
    let mut written = Vec::new();
    for (name, outlives) in written_facts(layouts, def, sig) {
        let sup = cx.region(g, &Region::Named(name));
        for o in outlives {
            let sub = cx.region(g, &Region::Named(o));
            written.push((sup, sub));
        }
    }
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
    Some(Instance {
        params,
        ret,
        names: cx.names,
        written,
        needs_name: cx.needs_name,
    })
}

/// The lifetimes written in the brackets of `def` and of its `impl`,
/// each with the lifetimes it outlives.
fn written_facts(
    layouts: &Layouts<'_>,
    def: DefId,
    sig: &RoutineSig,
) -> Vec<(Symbol, Vec<Symbol>)> {
    let mut out: Vec<(Symbol, Vec<Symbol>)> = sig
        .generics
        .iter()
        .filter_map(|g| match g {
            GenericSig::Lifetime { name, outlives } => Some((*name, outlives.clone())),
            GenericSig::Type { .. } => None,
        })
        .collect();
    let Some((item, _)) = impl_of(layouts, def) else {
        return out;
    };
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
    let ItemKind::Impl { generics, .. } = hir.item(item).kind else {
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

/// The `impl` that `def` is an item of, with its self type.
fn impl_of(layouts: &Layouts<'_>, def: DefId) -> Option<(ItemId, Option<TyId>)> {
    let hir = &layouts.types.program.file(def.file).hir;
    hir.item_ids().find_map(|item| match hir.item(item).kind {
        ItemKind::Impl { items, self_ty, .. } if hir.list(items).contains(&def.item) => {
            Some((item, layouts.types.table.of(def.file, self_ty)))
        }
        _ => None,
    })
}

/// A body's parameters from their types alone, as universal regions
/// (B4.1): a closure's, or a routine's whose signature isn't known.
pub(super) fn from_types(layouts: &mut Layouts<'_>, g: &mut Graph, params: &[TyId]) -> Vec<RTy> {
    let mut cx = SigCx {
        mode: Mode::Body,
        names: HashMap::new(),
        inputs: Vec::new(),
        output: false,
        choice: None,
        needs_name: false,
        loose: None,
        keyed: HashMap::new(),
        owned: layouts.owned,
        self_rty: None,
    };
    params
        .iter()
        .map(|&ty| layouts.layout(g, ty, &mut cx))
        .collect()
}
