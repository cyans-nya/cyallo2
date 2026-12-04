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
use cyallo_hir::hir::{ExprKind, FieldInit, ShapeKind};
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
    /// Each argument, the receiver first for a method, in parts: a literal,
    /// tuple or array by its pieces, anything else whole.
    args: Vec<Vec<Part>>,
}

/// A piece of an argument: its type, and, if what it holds was given to
/// the caller, the caller's parameters it comes from (none for a closure's
/// own parameter).
#[derive(Clone)]
pub(in crate::types) struct Part {
    ty: TyId,
    given: Option<Vec<u32>>,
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
            // Kept with the site until purity is checked, so one list per
            // argument is a result, not a temporary.
            let args = args
                .iter()
                .map(|&(arg, ty, _)| {
                    let mut parts = Vec::new();
                    self.parts(arg, ty, 0, &mut parts);
                    parts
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

    /// `arg`, of type `ty`, in parts: a literal, tuple or array by its
    /// pieces, so `Handler{ run: f }` with `f` given is given too. The
    /// parts go to `out`.
    fn parts(&self, arg: ExprId, ty: TyId, depth: u32, out: &mut impl Extend<Part>) {
        // The argument as one part.
        let whole = |c: &Self| {
            let given = match c.root_param(arg) {
                Some(index) => Some(vec![index]),
                // A closure's parameter is given too, but has no position
                // in the routine.
                None => c.given(arg).then(Vec::new),
            };
            Part { ty, given }
        };
        if depth > crate::types::MAX_NESTING {
            return out.extend([whole(self)]);
        }
        let hir = &self.b.program.file(self.file).hir;
        // The pieces are in at most one of these.
        let (inner, items, inits): (Option<ExprId>, &[ExprId], &[FieldInit]) =
            match hir.expr(arg).kind {
                ExprKind::Paren(inner) => (Some(inner), &[], &[]),
                ExprKind::Tuple(items) | ExprKind::Array(items) => (None, hir.list(items), &[]),
                ExprKind::TypedLiteral { fields, rest, .. }
                | ExprKind::AnonLiteral { fields, rest } => {
                    let inits = hir.list(fields);
                    // A shorthand field reads a local of its name; one that
                    // isn't a parameter is taken whole.
                    if inits.iter().any(|f| f.value.is_none())
                        || rest.is_some_and(|r| r.base.is_some())
                    {
                        return out.extend([whole(self)]);
                    }
                    (None, &[], inits)
                }
                _ => return out.extend([whole(self)]),
            };
        let pieces = inner
            .into_iter()
            .chain(items.iter().copied())
            .chain(inits.iter().filter_map(|f| f.value));
        // Checked first: a piece without a type makes the whole argument
        // one part, and parts already handed to `out` can't be taken back.
        if pieces
            .clone()
            .any(|piece| self.recorded_type(piece).is_none())
        {
            return out.extend([whole(self)]);
        }
        for piece in pieces {
            if let Some(piece_ty) = self.recorded_type(piece) {
                self.parts(piece, piece_ty, depth + 1, out);
            }
        }
    }

    /// Marks the binding `pat` of `let pat = init` as given when `init` is.
    pub(super) fn alias_given(&mut self, pat: cyallo_hir::PatId, init: ExprId) {
        let hir = &self.b.program.file(self.file).hir;
        if !matches!(
            hir.pat(pat).kind,
            cyallo_hir::hir::PatKind::Binding { sub: None, .. }
        ) {
            return;
        }
        match self.root_param(init) {
            Some(index) => {
                self.param_pats.insert(pat, index);
            }
            None if self.given(init) => {
                self.closure_pats.insert(pat);
            }
            None => {}
        }
    }

    /// Reports, in a pure context, an operator whose `impl` for `ty` is a
    /// `proc` (Q35.4), as `operator_output` found it.
    pub(super) fn note_operator(&mut self, span: Span, op: &str, ty: TyId) {
        if let Some(context) = self.pure
            && std::mem::take(&mut self.proc_operator)
        {
            let shown = self.resolve(ty);
            let shown = self.b.table.display(self.b.program, shown);
            self.impure(
                span,
                context,
                format!("use `{op}` on `{shown}`, whose `impl` is a `proc`"),
            );
        }
    }

    /// Reports a write into a `frozen gc` object, whose fields never change
    /// once it is made (Q34.2): `place` is what an assignment or `&mut`
    /// writes to, and any pointer it goes through may be frozen.
    pub(super) fn check_frozen_write(&mut self, place: ExprId) {
        let hir = &self.b.program.file(self.file).hir;
        let mut at = place;
        for _ in 0..crate::types::MAX_NESTING {
            let base = match hir.expr(at).kind {
                ExprKind::Paren(inner) => {
                    at = inner;
                    continue;
                }
                ExprKind::Field { base, .. }
                | ExprKind::TupleIndex { base, .. }
                | ExprKind::Index { base, .. } => base,
                ExprKind::Unary {
                    op: cyallo_hir::hir::UnaryOp::Deref,
                    operand,
                } => operand,
                _ => return,
            };
            if let Some(ty) = self.recorded_type(base)
                && self.goes_through_frozen(ty)
            {
                let shown = self.resolve(ty);
                let shown = self.b.table.display(self.b.program, shown);
                self.b.errors.push(AirError::FrozenWrite {
                    file: self.file,
                    span: self.span(place),
                    ty: shown,
                });
                return;
            }
            at = base;
        }
    }

    /// True if reaching a field of a `ty` goes through a `frozen gc`.
    fn goes_through_frozen(&mut self, ty: TyId) -> bool {
        let mut t = self.shallow(ty);
        for _ in 0..crate::types::MAX_NESTING {
            match self.kind(t) {
                TyKind::Pointer {
                    kind: PointerKind::FrozenGc,
                    ..
                } => return true,
                TyKind::Ref { inner, .. } | TyKind::Pointer { inner, .. } => {
                    t = self.shallow(inner);
                }
                _ => return false,
            }
        }
        false
    }

    /// The type checking gave `expr`, if it has been checked.
    fn recorded_type(&self, expr: ExprId) -> Option<TyId> {
        self.exprs
            .iter()
            .rev()
            .find(|&&(e, _)| e == expr)
            .map(|&(_, ty)| ty)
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
                    // A `?Plain` parameter is checked as plain; a call
                    // giving it data that isn't is impure (Q36.8).
                    if !self.has_marker(t, super::Marker::Plain) && !self.is_maybe_plain(t) {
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
            for part in site.args.iter_mut().flatten() {
                part.ty = self.resolve(part.ty);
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
            TyKind::Apply { args, .. } => match self.expansion(ty) {
                Some(Expansion::Nominal { body, .. }) => self.holds_proc(body, depth + 1),
                Some(Expansion::Alias(to)) => self.holds_proc(to, depth + 1),
                // A native type such as `Vec(proc(i32))` holds what it is
                // given; so may one not expanded.
                _ => args.into_iter().any(|a| match a {
                    crate::types::TyArg::Ty(t) => self.holds_proc(t, depth + 1),
                    _ => false,
                }),
            },
            _ => false,
        }
    }
}

impl Builder<'_> {
    /// The arguments (by position, of `count`) a call of `callee` may call
    /// something from, in order. A trait's member with no body may be any
    /// `impl`'s, which may call whatever it is given.
    fn called_by(&self, callee: DefId, count: usize) -> Vec<u32> {
        let mut called: Vec<u32> = match self.purity.calls_given.get(&callee) {
            Some(set) => set.iter().copied().collect(),
            None => Vec::new(),
        };
        if self.trait_declaration(callee) {
            called = (0..crate::program::to_index(count)).collect();
        }
        called.sort_unstable();
        called
    }

    /// True if `def` is a trait member written without a body: neither a
    /// native routine nor a default method.
    fn trait_declaration(&self, def: DefId) -> bool {
        let hir = self.hir(def.file);
        let item = hir.item(def.item);
        let cyallo_hir::hir::ItemKind::Routine(r) = item.kind else {
            return false;
        };
        r.body.is_none()
            && !hir.list(item.attrs).iter().any(|attr| {
                matches!(
                    hir.list(attr.path.segments),
                    [segment] if matches!(segment.name, cyallo_hir::hir::SegmentName::Ident(n)
                        if self.program.name(n) == "native")
                )
            })
    }

    /// Decides the calls made in pure contexts, once every body is
    /// checked: which parameters each `fn` calls something from, through
    /// the `fn`s it hands them to, then which calls run a `proc`.
    pub(in crate::types) fn check_impure_calls(&mut self, cx: &Context<'_>) {
        let sites = std::mem::take(&mut self.purity.sites);
        loop {
            let mut changed = false;
            for site in &sites {
                for index in self.called_by(site.callee, site.args.len()) {
                    let Some(parts) = site.args.get(index as usize) else {
                        continue;
                    };
                    for root in parts.iter().filter_map(|p| p.given.as_ref()).flatten() {
                        if self
                            .purity
                            .calls_given
                            .entry(site.caller)
                            .or_default()
                            .insert(*root)
                        {
                            changed = true;
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }
        for site in &sites {
            for index in self.called_by(site.callee, site.args.len()) {
                let Some(parts) = site.args.get(index as usize) else {
                    continue;
                };
                let mut checker = Checker::new(self, cx, site.caller, None);
                // A part the caller wasn't given that holds a `proc`.
                let runs = parts
                    .iter()
                    .any(|p| p.given.is_none() && checker.holds_proc(p.ty, 0));
                // Gives its buffers back to the builder, which is used next.
                drop(checker);
                if runs {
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
