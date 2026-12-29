//! Calls and method calls: the callee, its receiver and arguments.

use crate::mir::MirAlloc;
use crate::mir::collect_in;
use std::sync::Arc;

use cyallo_air::DefId;
use cyallo_hir::hir::RoutineKind;

use crate::mir::Borrow;

use super::{
    Access, Aggregate, Builder, Callee, Chosen, Constant, DynCoercion, ExprId, ExprKind, List,
    Operand, ParamSig, PathRef, PathValue, Place, Projection, Receiver, Res, Rvalue, SelfMode,
    Span, Symbol, TerminatorKind, TyId, TyKind,
};

/// What checking decided about a call, for the stages after.
pub(crate) struct Decided<A: MirAlloc> {
    /// The `impl`s chosen at it (B4.6).
    pub chosen: Vec<Chosen, A>,
    /// The generic parameter whose bound gave a trait's member.
    pub via: Option<(DefId, u32)>,
    /// What the callee's generic parameters were taken to be.
    pub generics: Arc<[TyId]>,
}

impl<'a, A: MirAlloc> Builder<'a, '_, A> {
    /// Calls `callee` with `args` into `dest`, and goes on after it.
    pub(crate) fn call(
        &mut self,
        dest: Place<A>,
        callee: Callee<A>,
        args: Vec<Operand<A>, A>,
        span: Span,
    ) {
        self.call_chosen(dest, callee, args, Vec::new_in(self.alloc.clone()), span);
    }

    /// The `impl`s AIR recorded as chosen at `expr` (B4.6).
    /// The coercion to a trait object of the value of `expr`, unless it
    /// is the one being built.
    pub(crate) fn dyn_at(&self, expr: ExprId) -> Option<DynCoercion> {
        if self.to_dyn == Some(expr) {
            return None;
        }
        self.cx
            .analysis
            .types
            .dyn_coercions
            .get(&(self.cx.file, expr))
            .cloned()
    }

    /// The record type the anonymous record `expr` gives becomes, unless
    /// it is the one being built.
    pub(crate) fn record_at(&self, expr: ExprId) -> Option<TyId> {
        if self.to_record == Some(expr) {
            return None;
        }
        self.cx
            .analysis
            .types
            .record_conversions
            .get(&(self.cx.file, expr))
            .copied()
    }

    /// Writes the anonymous record `expr` gives to `dest` as the record
    /// type `record`, field by field by name: the two may list their
    /// fields in another order.
    pub(super) fn record_into(&mut self, dest: Place<A>, expr: ExprId, record: TyId) {
        let span = self.span(expr);
        let source = self.temp(self.cx.ty(expr), span);
        let outer = self.to_record.replace(expr);
        self.into(self.place(source), expr);
        self.to_record = outer;
        let types = self.cx.types;
        let fields = types.fields(record).unwrap_or_default();
        let mut names = Vec::with_capacity_in(fields.len(), self.alloc.clone());
        let mut operands = Vec::with_capacity_in(fields.len(), self.alloc.clone());
        for field in fields {
            let place = self.place(source).project(Projection::Field(field.name));
            names.push(field.name);
            operands.push(self.read(place, field.ty));
        }
        let value = Rvalue::Aggregate(
            Aggregate::Record {
                ty: record,
                fields: names,
                rest: false,
            },
            operands,
        );
        self.assign(dest, value, span);
    }

    /// Writes the value of `expr`, seen as a trait object, to `dest`.
    pub(super) fn dyn_into(&mut self, dest: Place<A>, expr: ExprId, coercion: DynCoercion) {
        let span = self.span(expr);
        let ty = self.cx.ty(expr);
        let source = self.temp(ty, span);
        let outer = self.to_dyn.replace(expr);
        self.into(self.place(source), expr);
        self.to_dyn = outer;
        let value = Rvalue::ToDyn {
            operand: Operand::Move(self.place(source)),
            ty: coercion.target,
            chosen: collect_in(coercion.chosen, self.alloc.clone()),
        };
        self.assign(dest, value, span);
    }

    pub(crate) fn chosen_at(&self, expr: ExprId) -> Vec<Chosen, A> {
        let chosen = self.cx.analysis.types.chosen.get(&(self.cx.file, expr));
        collect_in(chosen.into_iter().flatten().cloned(), self.alloc.clone())
    }

    /// A call whose generic callee's bounds were met by the `impl`s
    /// `chosen`.
    pub(crate) fn call_chosen(
        &mut self,
        dest: Place<A>,
        callee: Callee<A>,
        args: Vec<Operand<A>, A>,
        chosen: Vec<Chosen, A>,
        span: Span,
    ) {
        let decided = Decided {
            chosen,
            via: None,
            generics: Arc::default(),
        };
        self.call_via(dest, callee, args, decided, span);
    }

    /// [`Self::call_chosen`], for a trait's member that a generic
    /// parameter's bound `via` gave.
    pub(crate) fn call_via(
        &mut self,
        dest: Place<A>,
        callee: Callee<A>,
        args: Vec<Operand<A>, A>,
        decided: Decided<A>,
        span: Span,
    ) {
        let Decided {
            chosen,
            via,
            generics,
        } = decided;
        let next = self.new_block();
        self.terminate(
            TerminatorKind::Call {
                callee,
                args,
                dest,
                target: Some(next),
                chosen,
                via,
                generics,
            },
            span,
        );
        self.enter(next);
    }

    /// An argument: a `&mut` place is reborrowed rather than moved, as
    /// Rust does where a `&mut` is expected.
    pub(super) fn argument(&mut self, arg: ExprId) -> Operand<A> {
        let ty = self.cx.ty(arg);
        let is_place = matches!(
            self.cx.hir.expr(arg).kind,
            ExprKind::Path(_) | ExprKind::Generated(_) | ExprKind::Field { .. }
        );
        if !is_place || !matches!(self.cx.types.kind(ty), TyKind::Ref { mutable: true, .. }) {
            return self.as_operand(arg);
        }
        let span = self.span(arg);
        let value = match self.as_place(arg) {
            Access::Place(place) => Rvalue::Ref {
                mutable: true,
                place: place.project(Projection::Deref),
                two_phase: false,
            },
            Access::Prop { object, name } => Rvalue::GetProp {
                object,
                name,
                feedback: self.feedback(),
            },
        };
        let temp = self.temp(ty, span);
        self.assign(self.place(temp), value, span);
        Operand::Move(self.place(temp))
    }

    pub(super) fn arguments(&mut self, args: List<ExprId>) -> Vec<Operand<A>, A> {
        let mut operands = Vec::new_in(self.alloc.clone());
        for &a in self.list(args) {
            // What checking evaluated isn't computed again.
            let key = (self.cx.file, a);
            operands.push(if self.cx.analysis.types.const_args.contains_key(&key) {
                Operand::Constant(Constant::ConstArg(key.0, key.1))
            } else {
                self.argument(a)
            });
        }
        operands
    }

    pub(super) fn call_into(
        &mut self,
        dest: Place<A>,
        expr: ExprId,
        callee: ExprId,
        args: List<ExprId>,
    ) {
        let span = self.span(expr);
        let target = match self.cx.hir.expr(callee).kind {
            ExprKind::Instantiate { target, .. } | ExprKind::Specialize { base: target, .. } => {
                target
            }
            _ => callee,
        };
        let node = *self.cx.hir.expr(target);
        if let ExprKind::Path(path) = node.kind {
            // A type-building call is a type.
            if let Some(Res::Def(def)) = self
                .cx
                .analysis
                .resolution
                .exprs
                .get(&(self.cx.file, target))
                && self
                    .cx
                    .analysis
                    .types
                    .routines
                    .get(def)
                    .is_some_and(|s| s.builds_type)
            {
                let ty = self.denoted(expr, self.cx.ty(expr));
                self.assign(
                    dest,
                    Rvalue::Use(Operand::Constant(Constant::Type(ty))),
                    span,
                );
                return;
            }
            match self.path_value(target, path) {
                PathValue::Variant {
                    ty, index, name, ..
                } => {
                    let items = self.operands(args);
                    let payload = if items.len() == 1 {
                        items
                    } else {
                        let payload_ty = self.cx.types.payload(ty, index).unwrap_or(TyId::NONE);
                        let temp = self.temp(payload_ty, span);
                        self.assign(
                            self.place(temp),
                            Rvalue::Aggregate(Aggregate::Tuple, items),
                            span,
                        );
                        collect_in(
                            [self.read(self.place(temp), payload_ty)],
                            self.alloc.clone(),
                        )
                    };
                    self.assign(
                        dest,
                        Rvalue::Aggregate(Aggregate::Variant { ty, index, name }, payload),
                        span,
                    );
                    return;
                }
                PathValue::Constant(Constant::Routine(def, mut chosen)) => {
                    // What the call chose, for a trait's member (B4.6).
                    chosen.extend(self.chosen_at(expr));
                    let args = self.arguments(args);
                    let decided = self.decided(expr, target, chosen);
                    self.call_via(dest, Callee::Routine(def), args, decided, span);
                    return;
                }
                PathValue::Constant(Constant::Error) if self.is_written_path(path) => {
                    // AIR chose the `impl` for `Self` at the call (B4.6).
                    let chosen = self.chosen_at(expr);
                    let args = self.arguments(args);
                    let callee = Callee::Path(self.cx.file, target);
                    let decided = self.decided(expr, target, chosen);
                    self.call_via(dest, callee, args, decided, span);
                    return;
                }
                _ => {}
            }
        }
        let callee = self.callee_value(target);
        let args = self.arguments(args);
        self.call(dest, Callee::Value(callee), args, span);
    }

    /// The routine value `target` calls. A `proc` value is consumed by its
    /// call, which frees what it captured; a `fn` value is only used by
    /// one, so it stays.
    fn callee_value(&mut self, target: ExprId) -> Operand<A> {
        let ty = self.cx.ty(target);
        let operand = self.as_operand(target);
        let borrowed = matches!(
            self.cx.types.kind(ty),
            TyKind::Routine {
                kind: RoutineKind::Fn,
                ..
            }
        );
        match operand {
            Operand::Move(place) if borrowed => Operand::Copy(place),
            other => other,
        }
    }

    /// The bound a member called at `expr`, or named at `path`, came from.
    fn bound_at(&self, expr: ExprId, path: ExprId) -> Option<(DefId, u32)> {
        let bound_calls = &self.cx.analysis.types.bound_calls;
        bound_calls
            .get(&(self.cx.file, expr))
            .or_else(|| bound_calls.get(&(self.cx.file, path)))
            .copied()
    }

    /// What checking decided about the call at `expr` of the routine named
    /// at `path`, whose `impl`s are `chosen`.
    fn decided(&self, expr: ExprId, path: ExprId, chosen: Vec<Chosen, A>) -> Decided<A> {
        Decided {
            chosen,
            via: self.bound_at(expr, path),
            generics: self.generics_at(expr, path),
        }
    }

    /// What checking took the generic parameters of the routine called at
    /// `expr`, or named at `path`, to be.
    fn generics_at(&self, expr: ExprId, path: ExprId) -> Arc<[TyId]> {
        let generic_args = &self.cx.analysis.types.generic_args;
        generic_args
            .get(&(self.cx.file, expr))
            .or_else(|| generic_args.get(&(self.cx.file, path)))
            .cloned()
            .unwrap_or_default()
    }

    pub(super) fn is_written_path(&self, path: PathRef) -> bool {
        match path {
            PathRef::Written(p) => self.cx.hir.list(p.segments).len() > 1,
            PathRef::Lang(_) => false,
        }
    }

    pub(super) fn method_into(
        &mut self,
        dest: Place<A>,
        expr: ExprId,
        receiver: ExprId,
        method: Symbol,
        args: List<ExprId>,
    ) {
        let span = self.span(expr);
        let Some(resolved) = self
            .cx
            .analysis
            .types
            .resolved
            .get(&(self.cx.file, expr))
            .copied()
        else {
            // A method of an object or view, or one AIR couldn't find.
            let object = self.argument(receiver);
            let feedback = self.feedback();
            let args = self.arguments(args);
            self.call(
                dest,
                Callee::Prop {
                    object,
                    name: method,
                    feedback,
                },
                args,
                span,
            );
            return;
        };
        let mode = self
            .cx
            .analysis
            .types
            .routines
            .get(&resolved.def)
            .and_then(|s| s.params.first())
            .and_then(|p| match p {
                ParamSig::SelfShort(SelfMode::Value) => Some(Receiver::Value),
                ParamSig::SelfShort(SelfMode::Ref) => Some(Receiver::Ref),
                ParamSig::SelfShort(SelfMode::RefMut) => Some(Receiver::RefMut),
                ParamSig::SelfTyped(ty) => Some(match self.cx.types.kind(*ty) {
                    TyKind::Ref { mutable: true, .. } => Receiver::RefMut,
                    TyKind::Ref { .. } => Receiver::Ref,
                    TyKind::Pointer { kind, .. } if kind.is_gc_ref() => Receiver::GcRef,
                    _ => Receiver::Value,
                }),
                _ => None,
            });
        let mut operands = Vec::new_in(self.alloc.clone());
        // A receiver borrowed once the arguments are evaluated.
        let mut late = None;
        if let Some(mode) = mode {
            let mut place = self.as_place_value(receiver);
            let mut ty = self.cx.ty(receiver);
            // Set when the receiver is an array seen as a slice.
            let mut slice = false;
            // A `gc ref` receiver is itself what is passed, so the last
            // step, to what it refers to, isn't taken.
            let derefs = match mode {
                Receiver::GcRef => resolved.derefs.saturating_sub(1),
                Receiver::Value | Receiver::Ref | Receiver::RefMut => resolved.derefs,
            };
            for _ in 0..derefs {
                // An array seen as a slice is the same place: only its
                // reference differs.
                if let Some(elem) = self.cx.types.elem(ty) {
                    (ty, slice) = (elem, true);
                    break;
                }
                place = place.project(Projection::Deref);
                ty = self.cx.types.deref(ty).unwrap_or(TyId::NONE);
            }
            operands.push(match mode {
                Receiver::Value | Receiver::GcRef => self.read(place, ty),
                Receiver::Ref | Receiver::RefMut => {
                    let mutable = mode == Receiver::RefMut;
                    let borrow = Borrow { mutable, slice };
                    let temp = self.reference_temp(borrow, ty, span);
                    // The automatic `&mut self` is two-phase (B2.6).
                    let two_phase = mutable;
                    let borrowed = |place| Rvalue::Ref {
                        mutable,
                        place,
                        two_phase,
                    };
                    match self.held_first(place, span) {
                        Ok(held) => late = Some((temp, borrowed(held))),
                        Err(place) => self.assign(self.place(temp), borrowed(place), span),
                    }
                    Operand::Move(self.place(temp))
                }
            });
        }
        operands.extend(self.arguments(args));
        if let Some((temp, borrowed)) = late {
            self.assign(self.place(temp), borrowed, span);
        }
        let chosen = self.chosen_at(expr);
        let via = self.bound_at(expr, expr);
        let callee = Callee::Routine(resolved.def);
        let decided = Decided {
            chosen,
            via,
            generics: self.generics_at(expr, expr),
        };
        self.call_via(dest, callee, operands, decided, span);
    }
}
