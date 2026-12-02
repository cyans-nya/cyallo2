//! Purity ("What a `fn` may not do" and "Purity follows the arguments" in
//! the design note; Q17, Q29, Q36).
//!
//! A `fn` body and a `const` value are pure contexts. There, reading or
//! writing through `gc`, `rc` or weak pointers, or into an object or view,
//! is reported (a `frozen gc` object may be read, Q36.5), as are allocating
//! on the collected heap, taking `&mut` to data that isn't plain, and
//! calling a `proc` the routine wasn't given.
//!
//! A call is impure when it runs a `proc` (Q36.4): the callee calls a
//! routine it was given, wherever it found it, and the caller gives a
//! `proc` there. Which parameters each `fn` calls something from is only
//! known once every body is checked, through the `fn`s it hands them to,
//! so calls are kept and decided at the end; a call that runs a `proc` the
//! caller was given is the caller's to answer for. A call that gives
//! `&mut` to data that isn't plain is impure too (Q29), given or not, so a
//! generic `fn` that mutates a `T` needs `T: Plain`.

use cyallo_hir::ExprId;
use cyallo_hir::hir::{ExprKind, ShapeKind};
use cyallo_lexer::Span;
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use super::{Checker, Context};
use crate::error::AirError;
use crate::program::FileId;
use crate::res::{DefId, Local, Res};
use crate::types::{Builder, Expansion, PointerKind, RoutineKind, TyId, TyKind};

/// What a pure context did that may be impure, decided once types are
/// inferred.
pub(super) enum Note {
    /// A field read or written, a dereference, or a method's receiver
    /// reached through `ty`.
    Through {
        span: Span,
        ty: TyId,
        until: Option<TyId>,
        context: &'static str,
    },
    /// `&mut` to a value of type `ty`.
    MutRef {
        span: Span,
        ty: TyId,
        context: &'static str,
    },
}

/// A call made in a pure context, to decide at the end.
pub(in crate::types) struct Site {
    file: FileId,
    span: Span,
    /// The routine or `const` the call is in.
    caller: DefId,
    /// `fn` or `const`.
    context: &'static str,
    /// The routine called.
    callee: DefId,
    /// Each argument's type, and the caller's parameter it comes from, if
    /// one: the receiver first for a method.
    args: Vec<(TyId, Option<u32>)>,
}

/// What the purity check keeps between bodies.
#[derive(Default)]
pub(in crate::types) struct Purity {
    /// The parameters (by position) each `fn` calls something from.
    calls_given: HashMap<DefId, HashSet<u32>>,
    /// The calls made in pure contexts.
    sites: Vec<Site>,
}

impl Checker<'_, '_, '_> {
    /// The parameter of the routine being checked that `expr` reads from,
    /// through fields, indexing and dereferences: `f` in `f(..)`, `h.f` or
    /// `self.items[0]`. A closure's own parameters count as given too, as
    /// `None` here and true in [`Self::given`].
    pub(super) fn root_param(&self, expr: ExprId) -> Option<u32> {
        let hir = &self.b.program.file(self.file).hir;
        let mut at = expr;
        for _ in 0..crate::types::MAX_NESTING {
            match hir.expr(at).kind {
                ExprKind::Paren(inner) => at = inner,
                ExprKind::Field { base, .. }
                | ExprKind::TupleIndex { base, .. }
                | ExprKind::Index { base, .. } => at = base,
                ExprKind::Unary {
                    op: cyallo_hir::hir::UnaryOp::Deref,
                    operand,
                } => at = operand,
                ExprKind::Path(_) => {
                    return match self.b.resolution.exprs.get(&(self.file, at)) {
                        Some(&Res::Local(Local::Binding { pat, .. })) => {
                            self.param_pats.get(&pat).copied()
                        }
                        Some(Res::SelfValue) => self.has_self.then_some(0),
                        _ => None,
                    };
                }
                _ => return None,
            }
        }
        None
    }

    /// True if `expr` reads from something given: a parameter of the
    /// routine or of a closure around it.
    fn given(&self, expr: ExprId) -> bool {
        if self.root_param(expr).is_some() {
            return true;
        }
        let hir = &self.b.program.file(self.file).hir;
        let mut at = expr;
        for _ in 0..crate::types::MAX_NESTING {
            match hir.expr(at).kind {
                ExprKind::Paren(inner) => at = inner,
                ExprKind::Field { base, .. }
                | ExprKind::TupleIndex { base, .. }
                | ExprKind::Index { base, .. } => at = base,
                ExprKind::Path(_) => {
                    return matches!(
                        self.b.resolution.exprs.get(&(self.file, at)),
                        Some(&Res::Local(Local::Binding { pat, .. })) if self.closure_pats.contains(&pat)
                    );
                }
                _ => return false,
            }
        }
        false
    }

    /// Notes a read or write through `ty`, up to the type `until` where a
    /// method was found.
    pub(super) fn note_through(&mut self, expr: ExprId, ty: TyId, until: Option<TyId>) {
        if let Some(context) = self.pure {
            let span = self.span(expr);
            self.purity_notes.push(Note::Through {
                span,
                ty,
                until,
                context,
            });
        }
    }

    /// Notes `&mut operand`, of type `ty`, which must be plain (Q17.2),
    /// even where it was given: a generic `fn` that mutates a `T` needs
    /// `T: Plain` (Q29).
    pub(super) fn note_mut_ref(&mut self, expr: ExprId, _operand: ExprId, ty: TyId) {
        if let Some(context) = self.pure {
            let span = self.span(expr);
            self.purity_notes.push(Note::MutRef { span, ty, context });
        }
    }

    /// Reports allocation on the collected heap in a pure context.
    pub(super) fn note_alloc(&mut self, expr: ExprId) {
        if let Some(context) = self.pure {
            self.impure(
                self.span(expr),
                context,
                "allocate on the collected heap: a new object's identity can be observed"
                    .to_owned(),
            );
        }
    }

    /// Notes a call: `callee` is the routine's path, `kind` the kind of
    /// routine called, `def` the routine when known, and `args` each
    /// argument with its type, the receiver first for a method.
    pub(super) fn note_call(
        &mut self,
        expr: ExprId,
        callee: Option<ExprId>,
        kind: RoutineKind,
        def: Option<DefId>,
        args: &[(ExprId, TyId, TyId)],
    ) {
        let Some(context) = self.pure else {
            return;
        };
        let span = self.span(expr);
        if kind != RoutineKind::Fn {
            match callee {
                // What it was given: the caller calls from that parameter.
                Some(c) if self.given(c) => {
                    if let Some(index) = self.root_param(c) {
                        self.b
                            .purity
                            .calls_given
                            .entry(self.def)
                            .or_default()
                            .insert(index);
                    }
                }
                _ => {
                    let name = def.and_then(|d| {
                        crate::resolve::item_name(&self.b.program.file(d.file).hir, d.item)
                            .map(|(n, _)| self.b.program.name(n))
                    });
                    let why = match name {
                        Some(n) => format!("call the `proc` `{n}`"),
                        None => "call a `proc` it wasn't given".to_owned(),
                    };
                    self.impure(span, context, why);
                }
            }
            return;
        }
        // `&mut` to data that isn't plain (Q29), decided once inferred.
        for &(arg, _, param) in args {
            let param = self.shallow(param);
            if let TyKind::Ref {
                mutable: true,
                inner,
                ..
            } = self.kind(param)
            {
                self.purity_notes.push(Note::MutRef {
                    span: self.span(arg),
                    ty: inner,
                    context,
                });
            }
        }
        if let Some(callee) = def {
            let args = args
                .iter()
                .map(|&(arg, ty, _)| {
                    let root = self.root_param(arg).or_else(|| {
                        // A closure's parameter is given too, but has no
                        // position in the routine.
                        self.given(arg).then_some(u32::MAX)
                    });
                    (ty, root)
                })
                .collect();
            self.pending_sites.push(Site {
                file: self.file,
                span,
                caller: self.def,
                context,
                callee,
                args,
            });
        }
    }

    fn impure(&mut self, span: Span, context: &'static str, why: String) {
        self.b.errors.push(AirError::Impure {
            file: self.file,
            span,
            context,
            why,
        });
    }

    /// Decides the notes now that types are inferred, and hands the calls
    /// on with their types resolved.
    pub(super) fn finish_purity(&mut self) {
        for note in std::mem::take(&mut self.purity_notes) {
            match note {
                Note::Through {
                    span,
                    ty,
                    until,
                    context,
                } => {
                    if let Some(shown) = self.impure_path(ty, until) {
                        self.impure(
                            span,
                            context,
                            format!(
                                "read or write through `{shown}`: another pointer may change it"
                            ),
                        );
                    }
                }
                Note::MutRef { span, ty, context } => {
                    let t = self.shallow(ty);
                    if matches!(
                        self.kind(t),
                        TyKind::Var(_) | TyKind::Unknown | TyKind::Error
                    ) {
                        continue;
                    }
                    if !self.has_marker(t, super::Marker::Plain) {
                        let shown = self.resolve(t);
                        let shown = self.b.table.display(self.b.program, shown);
                        self.impure(
                            span,
                            context,
                            format!("take `&mut` to `{shown}`, which isn't plain data"),
                        );
                    }
                }
            }
        }
        for mut site in std::mem::take(&mut self.pending_sites) {
            for arg in &mut site.args {
                arg.0 = self.resolve(arg.0);
            }
            self.b.purity.sites.push(site);
        }
    }

    /// The pointer or view in `ty`, followed as a method or field lookup
    /// does up to `until`, that a pure context can't go through.
    fn impure_path(&mut self, ty: TyId, until: Option<TyId>) -> Option<String> {
        let mut t = self.shallow(ty);
        for _ in 0..crate::types::MAX_NESTING {
            if until == Some(t) {
                return None;
            }
            let bad = match self.kind(t) {
                TyKind::Pointer { kind, .. } => kind != PointerKind::FrozenGc,
                _ => matches!(
                    self.shape_of(t),
                    Some((ShapeKind::Object | ShapeKind::Dynamic, ..))
                ),
            };
            if bad {
                let shown = self.resolve(t);
                return Some(self.b.table.display(self.b.program, shown));
            }
            match self.kind(t) {
                TyKind::Ref { inner, .. } | TyKind::Pointer { inner, .. } => {
                    t = self.shallow(inner);
                }
                _ => {
                    let next = until.and_then(|_| self.deref_step_pure(t))?;
                    t = self.shallow(next);
                }
            }
        }
        None
    }

    fn deref_step_pure(&mut self, ty: TyId) -> Option<TyId> {
        match self.kind(ty) {
            TyKind::Array { elem, .. } => Some(self.intern(TyKind::Slice(elem))),
            _ => None,
        }
    }

    /// True if a value of type `ty` holds a `proc` anywhere.
    fn holds_proc(&mut self, ty: TyId, depth: u32) -> bool {
        if depth > crate::types::MAX_NESTING {
            return false;
        }
        let ty = self.shallow(ty);
        match self.kind(ty) {
            TyKind::Routine { kind, .. } => kind != RoutineKind::Fn,
            TyKind::Tuple(items) => items.into_iter().any(|t| self.holds_proc(t, depth + 1)),
            TyKind::Array { elem, .. } | TyKind::Slice(elem) => self.holds_proc(elem, depth + 1),
            TyKind::Ref { inner, .. } | TyKind::Pointer { inner, .. } => {
                self.holds_proc(inner, depth + 1)
            }
            TyKind::Enum(variants) => variants
                .into_iter()
                .filter_map(|(_, p)| p)
                .any(|p| self.holds_proc(p, depth + 1)),
            TyKind::Shape { fields, .. } => {
                fields.into_iter().any(|f| self.holds_proc(f.ty, depth + 1))
            }
            TyKind::Named(_) => match self.shape_of(ty) {
                Some((_, fields, _)) => {
                    fields.into_iter().any(|f| self.holds_proc(f.ty, depth + 1))
                }
                None => self
                    .variants_of(ty)
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|(_, p)| p)
                    .any(|p| self.holds_proc(p, depth + 1)),
            },
            TyKind::Apply { .. } => match self.expansion(ty) {
                Some(Expansion::Nominal { body, .. }) => self.holds_proc(body, depth + 1),
                Some(Expansion::Alias(to)) => self.holds_proc(to, depth + 1),
                _ => false,
            },
            _ => false,
        }
    }
}

impl Builder<'_> {
    /// Decides the calls made in pure contexts, once every body is
    /// checked: which parameters each `fn` calls something from, through
    /// the `fn`s it hands them to, then which calls run a `proc`.
    pub(in crate::types) fn check_impure_calls(&mut self, cx: &Context<'_>) {
        let sites = std::mem::take(&mut self.purity.sites);
        loop {
            let mut changed = false;
            for site in &sites {
                let Some(called) = self.purity.calls_given.get(&site.callee).cloned() else {
                    continue;
                };
                for index in called {
                    if let Some(&(_, Some(root))) = site.args.get(index as usize)
                        && root != u32::MAX
                        && self
                            .purity
                            .calls_given
                            .entry(site.caller)
                            .or_default()
                            .insert(root)
                    {
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
        for site in &sites {
            let Some(called) = self.purity.calls_given.get(&site.callee).cloned() else {
                continue;
            };
            let mut called: Vec<u32> = called.into_iter().collect();
            called.sort_unstable();
            for index in called {
                let Some(&(ty, root)) = site.args.get(index as usize) else {
                    continue;
                };
                if root.is_some() {
                    continue;
                }
                let mut checker = Checker::new(self, cx, site.caller, None);
                if checker.holds_proc(ty, 0) {
                    self.errors.push(AirError::Impure {
                        file: site.file,
                        span: site.span,
                        context: site.context,
                        why: format!(
                            "make this call, which runs the `proc` given as its argument {}",
                            index + 1
                        ),
                    });
                }
            }
        }
    }
}
