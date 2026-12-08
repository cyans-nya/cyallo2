//! Lowering expressions: into a place, as an operand, as a place.

use cyallo_air::LangTarget;
use cyallo_air::prim::Prim;
use cyallo_air::res::{Local, Res};
use cyallo_air::types::{Chosen, DynCoercion, ParamSig, TyId, TyKind};
use cyallo_hir::ExprId;
use cyallo_hir::hir::ExprKind;
use cyallo_hir::hir::{
    AssignOp, BinaryOp, FieldInit, FieldName, IfArm, ItemKind, List, LitKind, PathRef, SegmentName,
    SelfMode, UnaryOp,
};
use cyallo_lexer::value::text_value;
use cyallo_lexer::{Span, Symbol};

use super::Builder;
use crate::mir::{
    Aggregate, Callee, Constant, FeedbackSlot, LocalId, LocalKind, LocalName, Operand, Place,
    Projection, Rvalue, StatementKind, TerminatorKind,
};
use crate::ty::FieldAccess;

/// Where an expression's value is: a place, or a property read at
/// runtime.
pub(crate) enum Access {
    /// A place.
    Place(Place),
    /// A property of an `object` or `dynamic` value.
    Prop {
        /// The object, or a view of it.
        object: Operand,
        /// The property.
        name: Symbol,
    },
}

/// What a path names, as a value.
enum PathValue {
    Place(Place),
    Constant(Constant),
    /// A variant: built at once if it has no payload, or a constructor.
    Variant {
        ty: TyId,
        index: u32,
        name: Option<Symbol>,
        payload: bool,
    },
}

/// How a method takes its receiver.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Receiver {
    Value,
    Ref,
    RefMut,
}

impl<'a> Builder<'a, '_> {
    pub(crate) fn feedback(&mut self) -> FeedbackSlot {
        let slot = FeedbackSlot(self.body.feedback_slots);
        self.body.feedback_slots += 1;
        slot
    }

    fn span(&self, expr: ExprId) -> Span {
        self.cx.hir.expr(expr).span
    }

    /// Writes the value of `expr` to `dest`.
    pub(crate) fn into(&mut self, dest: Place, expr: ExprId) {
        if let Some(coercion) = self.dyn_at(expr) {
            return self.dyn_into(dest, expr, coercion);
        }
        let node = *self.cx.hir.expr(expr);
        let span = node.span;
        match node.kind {
            ExprKind::Paren(inner) => self.into(dest, inner),
            ExprKind::Block {
                label, stmts, tail, ..
            } => self.block_into(dest, expr, label, stmts, tail),
            ExprKind::If { arms, otherwise } => self.if_into(dest, arms, otherwise, span),
            ExprKind::Match { scrutinee, arms } => self.match_into(dest, scrutinee, arms, span),
            ExprKind::Loop { body, .. } => self.loop_into(dest, expr, body),
            ExprKind::Break { value, .. } => self.break_expr(expr, value, false),
            ExprKind::Continue { .. } => self.break_expr(expr, None, true),
            ExprKind::Return(value) => self.return_expr(expr, value),
            ExprKind::Call { callee, args } => self.call_into(dest, expr, callee, args),
            ExprKind::MethodCall {
                receiver,
                method,
                args,
                ..
            } => self.method_into(dest, expr, receiver, method.name, args),
            ExprKind::ListInit {
                elements, count, ..
            } => {
                let array = match count {
                    Some(count) => {
                        let value = self.list(elements).first().copied();
                        let value = match value {
                            Some(v) => self.as_operand(v),
                            None => Operand::Constant(Constant::Error),
                        };
                        let count = self.as_operand(count);
                        Rvalue::Repeat(value, count)
                    }
                    None => {
                        let items = self.operands(elements);
                        Rvalue::Aggregate(Aggregate::Array, items)
                    }
                };
                let arg_ty = self.cx.init_arg(expr);
                let arg = self.temp(arg_ty, span);
                self.assign(Place::local(arg), array, span);
                let callee = Callee::Init {
                    list: true,
                    ty: self.cx.ty(expr),
                };
                self.call(dest, callee, vec![Operand::Move(Place::local(arg))], span);
            }
            ExprKind::ObjectInit { fields, rest, .. } => {
                let record = self.record(
                    expr,
                    TyId::NONE,
                    fields,
                    rest.and_then(|r| r.base),
                    rest.is_some_and(|r| r.base.is_none()),
                );
                let arg = self.temp(TyId::NONE, span);
                self.assign(Place::local(arg), record, span);
                let callee = Callee::Init {
                    list: false,
                    ty: self.cx.ty(expr),
                };
                self.call(dest, callee, vec![Operand::Move(Place::local(arg))], span);
            }
            ExprKind::Assign { op, place, value } => {
                self.assign_expr(expr, (op, place, value), span);
                self.assign(dest, Rvalue::Use(Operand::Constant(Constant::Unit)), span);
            }
            ExprKind::Binary { rest, .. }
                if self
                    .cx
                    .hir
                    .list(rest)
                    .first()
                    .is_some_and(|t| matches!(t.op, BinaryOp::And | BinaryOp::Or)) =>
            {
                self.bool_into(dest, expr, span)
            }
            ExprKind::Let { .. } => self.bool_into(dest, expr, span),
            ExprKind::Binary { first, rest } => self.binary_into(dest, expr, first, rest),
            ExprKind::Unary { op, operand } if matches!(op, UnaryOp::Neg | UnaryOp::Not) => {
                let ty = self.cx.ty(operand);
                if self.cx.types.is_primitive(ty) {
                    let value = self.as_operand(operand);
                    self.assign(dest, Rvalue::Unary(op, value), span);
                } else {
                    let value = self.as_operand(operand);
                    let (trait_name, method) = match op {
                        UnaryOp::Neg => ("Neg", "neg"),
                        _ => ("Not", "not"),
                    };
                    let chosen = self.chosen_at(expr);
                    self.call_chosen(
                        dest,
                        Callee::Operator { trait_name, method },
                        vec![value],
                        chosen,
                        span,
                    );
                }
            }
            _ => {
                let value = self.rvalue(expr);
                self.assign(dest, value, span);
            }
        }
    }

    /// `a && b`, `a || b` or a `let` as a `bool` value.
    fn bool_into(&mut self, dest: Place, expr: ExprId, span: Span) {
        let yes = self.new_block();
        let no = self.new_block();
        let join = self.new_block();
        self.push_scope(true);
        self.cond(expr, yes, no);
        let depth = self.scopes.len() - 1;
        for (block, value) in [(yes, "true"), (no, "false")] {
            self.enter(block);
            self.exit_scope(depth, span);
            let lit = Constant::Lit {
                kind: LitKind::Bool(value == "true"),
                text: value.into(),
            };
            self.assign(dest.clone(), Rvalue::Use(Operand::Constant(lit)), span);
            self.goto(join, span);
        }
        if let Some(scope) = self.scopes.pop() {
            self.names.truncate(scope.names);
        }
        self.enter(join);
    }

    /// The value of `expr` as something to compute.
    fn rvalue(&mut self, expr: ExprId) -> Rvalue {
        let node = *self.cx.hir.expr(expr);
        let span = node.span;
        match node.kind {
            ExprKind::Lit(kind) => Rvalue::Use(Operand::Constant(self.lit_constant(expr, kind))),
            ExprKind::Tuple(items) if items.is_empty() => {
                Rvalue::Use(Operand::Constant(Constant::Unit))
            }
            ExprKind::Tuple(items) => Rvalue::Aggregate(Aggregate::Tuple, self.operands(items)),
            ExprKind::Array(items) => Rvalue::Aggregate(Aggregate::Array, self.operands(items)),
            ExprKind::Repeat { value, count } => {
                let value = self.as_operand(value);
                let count = self.as_operand(count);
                Rvalue::Repeat(value, count)
            }
            ExprKind::AnonLiteral { fields, rest } => self.record(
                expr,
                self.cx.ty(expr),
                fields,
                rest.and_then(|r| r.base),
                rest.is_some_and(|r| r.base.is_none()),
            ),
            ExprKind::TypedLiteral { path, fields, rest } => {
                let ty = self.cx.ty(expr);
                let base = rest.and_then(|r| r.base);
                let bare = rest.is_some_and(|r| r.base.is_none());
                match self.literal_variant(expr, path, ty) {
                    Some((index, name, payload)) => {
                        let record = self.record(expr, payload, fields, base, bare);
                        let temp = self.temp(payload, span);
                        self.assign(Place::local(temp), record, span);
                        let operand = self.read(Place::local(temp), payload);
                        Rvalue::Aggregate(Aggregate::Variant { ty, index, name }, vec![operand])
                    }
                    None => self.record(expr, ty, fields, base, bare),
                }
            }
            ExprKind::Unary {
                op: UnaryOp::Ref | UnaryOp::RefMut,
                operand,
            } => {
                let mutable = matches!(
                    node.kind,
                    ExprKind::Unary {
                        op: UnaryOp::RefMut,
                        ..
                    }
                );
                let place = self.as_place_value(operand);
                Rvalue::Ref {
                    mutable,
                    place,
                    two_phase: false,
                }
            }
            ExprKind::Alloc { kind, value } => Rvalue::Alloc(kind, self.as_operand(value)),
            ExprKind::Delete(target) => match self.cx.hir.expr(target).kind {
                ExprKind::Field { base, name } => {
                    let object = self.as_operand(base);
                    let feedback = self.feedback();
                    Rvalue::DeleteProp {
                        object,
                        name: name.name,
                        feedback,
                    }
                }
                _ => Rvalue::Use(Operand::Constant(Constant::Error)),
            },
            ExprKind::Cast { kind, value, ty } => Rvalue::Cast {
                kind,
                operand: self.as_operand(value),
                ty: self
                    .cx
                    .analysis
                    .types
                    .of(self.cx.file, ty)
                    .unwrap_or(TyId::NONE),
            },
            ExprKind::Closure(closure) => self.closure(expr, closure),
            ExprKind::Specialize { base, .. } => Rvalue::Specialize(self.as_operand(base)),
            ExprKind::Type(t) => Rvalue::Use(Operand::Constant(Constant::Type(
                self.cx
                    .analysis
                    .types
                    .of(self.cx.file, t)
                    .unwrap_or(TyId::NONE),
            ))),
            ExprKind::Path(path) => match self.path_value(expr, path) {
                PathValue::Place(place) => Rvalue::Use(self.read(place, self.cx.ty(expr))),
                PathValue::Constant(c) => Rvalue::Use(Operand::Constant(c)),
                PathValue::Variant {
                    ty,
                    index,
                    name,
                    payload: false,
                } => Rvalue::Aggregate(Aggregate::Variant { ty, index, name }, Vec::new()),
                PathValue::Variant {
                    ty, index, name, ..
                } => Rvalue::Use(Operand::Constant(Constant::Variant { ty, index, name })),
            },
            ExprKind::Generated(_)
            | ExprKind::Field { .. }
            | ExprKind::TupleIndex { .. }
            | ExprKind::Index { .. }
            | ExprKind::Unary {
                op: UnaryOp::Deref, ..
            } => match self.as_place(expr) {
                Access::Place(place) => Rvalue::Use(self.read(place, self.cx.ty(expr))),
                Access::Prop { object, name } => {
                    let feedback = self.feedback();
                    Rvalue::GetProp {
                        object,
                        name,
                        feedback,
                    }
                }
            },
            ExprKind::Error | ExprKind::Underscore => {
                Rvalue::Use(Operand::Constant(Constant::Error))
            }
            // Everything else branches or calls: into a temporary.
            _ => {
                let temp = self.temp(self.cx.ty(expr), span);
                self.into(Place::local(temp), expr);
                Rvalue::Use(self.read(Place::local(temp), self.cx.ty(expr)))
            }
        }
    }

    /// The literal `expr`, of kind `kind`. A text literal is decoded here,
    /// where its type, `&utf8` or `&utf16`, is known.
    fn lit_constant(&self, expr: ExprId, kind: LitKind) -> Constant {
        let text = self.cx.text(self.cx.hir.expr(expr).span);
        if kind == LitKind::Str
            && let Some(value) = text_value(text)
        {
            let utf16 = match self.cx.types.kind(self.cx.ty(expr)) {
                TyKind::Ref { inner, .. } => {
                    matches!(self.cx.types.kind(*inner), TyKind::Prim(Prim::Utf16))
                }
                _ => false,
            };
            return Constant::Text {
                value: value.into(),
                utf16,
            };
        }
        Constant::Lit {
            kind,
            text: text.into(),
        }
    }

    /// The value of `expr` as an operand.
    pub(crate) fn as_operand(&mut self, expr: ExprId) -> Operand {
        if let Some(coercion) = self.dyn_at(expr) {
            let temp = self.temp(coercion.target, self.span(expr));
            self.dyn_into(Place::local(temp), expr, coercion);
            return Operand::Move(Place::local(temp));
        }
        let node = *self.cx.hir.expr(expr);
        match node.kind {
            ExprKind::Paren(inner) => self.as_operand(inner),
            ExprKind::Lit(kind) => Operand::Constant(self.lit_constant(expr, kind)),
            ExprKind::Tuple(items) if items.is_empty() => Operand::Constant(Constant::Unit),
            ExprKind::Path(path) => match self.path_value(expr, path) {
                PathValue::Place(place) => self.read(place, self.cx.ty(expr)),
                PathValue::Constant(c) => Operand::Constant(c),
                v @ PathValue::Variant { .. } => self.materialize(expr, v),
            },
            ExprKind::Generated(_)
            | ExprKind::Field { .. }
            | ExprKind::TupleIndex { .. }
            | ExprKind::Index { .. }
            | ExprKind::Unary {
                op: UnaryOp::Deref, ..
            } => match self.as_place(expr) {
                Access::Place(place) => self.read(place, self.cx.ty(expr)),
                Access::Prop { .. } => self.temp_operand(expr),
            },
            _ => self.temp_operand(expr),
        }
    }

    fn materialize(&mut self, expr: ExprId, value: PathValue) -> Operand {
        let ty = self.cx.ty(expr);
        let span = self.span(expr);
        let rvalue = match value {
            PathValue::Variant {
                ty,
                index,
                name,
                payload: false,
            } => Rvalue::Aggregate(Aggregate::Variant { ty, index, name }, Vec::new()),
            PathValue::Variant {
                ty, index, name, ..
            } => Rvalue::Use(Operand::Constant(Constant::Variant { ty, index, name })),
            PathValue::Place(place) => Rvalue::Use(self.read(place, ty)),
            PathValue::Constant(c) => Rvalue::Use(Operand::Constant(c)),
        };
        let temp = self.temp(ty, span);
        self.assign(Place::local(temp), rvalue, span);
        self.read(Place::local(temp), ty)
    }

    /// `expr` evaluated into a new temporary, read once.
    fn temp_operand(&mut self, expr: ExprId) -> Operand {
        let ty = self.cx.ty(expr);
        let temp = self.temp(ty, self.span(expr));
        self.into(Place::local(temp), expr);
        self.read(Place::local(temp), ty)
    }

    /// The expressions of `items`, for the HIR's lifetime, so they can be
    /// walked while the builder changes.
    fn list(&self, items: List<ExprId>) -> &'a [ExprId] {
        self.cx.hir.list(items)
    }

    fn operands(&mut self, items: List<ExprId>) -> Vec<Operand> {
        self.list(items)
            .iter()
            .map(|&e| self.as_operand(e))
            .collect()
    }

    /// The place `expr` is, as a value to match or borrow: a property is
    /// read into a temporary, and so is anything that isn't a place.
    pub(crate) fn as_place_value(&mut self, expr: ExprId) -> Place {
        match self.as_place(expr) {
            Access::Place(place) => place,
            Access::Prop { object, name } => {
                let span = self.span(expr);
                let feedback = self.feedback();
                let temp = self.temp(self.cx.ty(expr), span);
                self.assign(
                    Place::local(temp),
                    Rvalue::GetProp {
                        object,
                        name,
                        feedback,
                    },
                    span,
                );
                Place::local(temp)
            }
        }
    }

    /// Where the value of `expr` is.
    pub(crate) fn as_place(&mut self, expr: ExprId) -> Access {
        self.place_of(expr, false)
    }

    /// [`Self::as_place`], where `written` says the place is written at
    /// once: `a[i] = v` indexes by `i` itself even if `i` is `mut`, as
    /// nothing runs in between. Not where the old value is dropped first,
    /// which runs code.
    fn place_of(&mut self, expr: ExprId, written: bool) -> Access {
        let node = *self.cx.hir.expr(expr);
        let span = node.span;
        match node.kind {
            ExprKind::Paren(inner) => self.place_of(inner, written),
            ExprKind::Path(path) => match self.path_value(expr, path) {
                PathValue::Place(place) => Access::Place(place),
                other => {
                    let operand = self.materialize(expr, other);
                    Access::Place(match operand {
                        Operand::Copy(p) | Operand::Move(p) => p,
                        Operand::Constant(_) => self.error_place(span),
                    })
                }
            },
            ExprKind::Generated(local) => match self.generated.get(&local.number()) {
                Some(&local) => Access::Place(Place::local(local)),
                // A `$` read in a closure inside the `|>` stage: a capture.
                // In an expression built on its own, as a `const` argument
                // is, whose `let` isn't part of it: the value piped in.
                None => {
                    let ty = self.cx.ty(expr);
                    match self.capture(LocalName::Generated(local.number()), ty) {
                        Some(place) => Access::Place(place),
                        None => match self.cx.hir.piped_value(local) {
                            Some(piped) => Access::Place(self.as_place_value(piped)),
                            None => Access::Place(self.error_place(span)),
                        },
                    }
                }
            },
            ExprKind::Field { base, name } => {
                let (place, ty) = self.through_pointers(base);
                match self.cx.types.field_access(ty, name.name) {
                    FieldAccess::Fixed => {
                        Access::Place(place.project(Projection::Field(name.name)))
                    }
                    FieldAccess::Dynamic => Access::Prop {
                        object: self.object_operand(place),
                        name: name.name,
                    },
                }
            }
            ExprKind::TupleIndex { base, index, .. } => {
                let (place, _) = self.through_pointers(base);
                Access::Place(place.project(Projection::TupleField(index)))
            }
            ExprKind::Index { base, index } => {
                let (place, ty) = self.through_pointers(base);
                if self.cx.types.elem(ty).is_some()
                    && !self.cx.types.is_record_index(self.cx.ty(index))
                {
                    // Whatever runs before the place is used can't change
                    // an immutable variable, so it needs no copy.
                    let at_once = written
                        && matches!(self.cx.hir.expr(index).kind, ExprKind::Path(_))
                        && self.cx.types.is_copy(self.cx.ty(expr));
                    let at = self.as_operand(index);
                    let local = match self.variable(&at) {
                        Some(local) if at_once || !self.body.locals[local.index()].mutable => local,
                        _ => self.index_copy(at, index, span),
                    };
                    Access::Place(place.project(Projection::Index(local)))
                } else {
                    // `Index::index(&base, i)`, then what it refers to.
                    let borrowed = self.temp(TyId::NONE, span);
                    self.assign(
                        Place::local(borrowed),
                        Rvalue::Ref {
                            mutable: false,
                            place,
                            two_phase: false,
                        },
                        span,
                    );
                    let at = self.as_operand(index);
                    let result = self.temp(TyId::NONE, span);
                    let chosen = self.chosen_at(expr);
                    self.call_chosen(
                        Place::local(result),
                        Callee::Operator {
                            trait_name: "Index",
                            method: "index",
                        },
                        vec![Operand::Move(Place::local(borrowed)), at],
                        chosen,
                        span,
                    );
                    Access::Place(Place::local(result).project(Projection::Deref))
                }
            }
            ExprKind::Unary {
                op: UnaryOp::Deref,
                operand,
            } => {
                let place = self.as_place_value(operand);
                Access::Place(place.project(Projection::Deref))
            }
            _ => {
                let ty = self.cx.ty(expr);
                let temp = self.temp(ty, span);
                self.into(Place::local(temp), expr);
                Access::Place(Place::local(temp))
            }
        }
    }

    /// The object operand for a property of the value at `place`: the
    /// pointer or reference it was reached through.
    fn object_operand(&self, place: Place) -> Operand {
        let mut pointer = place;
        if pointer.projection.last() == Some(&Projection::Deref) {
            pointer.projection.pop();
        }
        Operand::Copy(pointer)
    }

    /// The place of `expr`, looking through references and pointers as
    /// field access does, and the type found there.
    fn through_pointers(&mut self, expr: ExprId) -> (Place, TyId) {
        let mut place = self.as_place_value(expr);
        let mut ty = self.cx.ty(expr);
        for _ in 0..cyallo_air::types::MAX_NESTING {
            match self.cx.types.deref(ty) {
                Some(inner) => {
                    place = place.project(Projection::Deref);
                    ty = inner;
                }
                None => break,
            }
        }
        (place, ty)
    }

    /// A place for an expression AIR gave no meaning: never read, since
    /// the problem is already reported.
    fn error_place(&mut self, span: Span) -> Place {
        let temp = self.temp(TyId::NONE, span);
        self.assign(
            Place::local(temp),
            Rvalue::Use(Operand::Constant(Constant::Error)),
            span,
        );
        Place::local(temp)
    }

    // ---- Paths ----

    fn path_value(&mut self, expr: ExprId, path: PathRef) -> PathValue {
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
                            Vec::new(),
                        ))
                    }
                    Some(LangTarget::Item(def)) => {
                        PathValue::Constant(Constant::Routine(def, Vec::new()))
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
    fn denoted(&self, expr: ExprId, ty: TyId) -> TyId {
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
    fn enum_of(&self, ty: TyId) -> TyId {
        match self.cx.types.kind(ty) {
            TyKind::Routine { ret, .. } => *ret,
            _ => ty,
        }
    }

    fn variant_value(&self, ty: TyId, index: u32) -> PathValue {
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
    pub(crate) fn binding_place(&mut self, pat: cyallo_hir::PatId) -> Option<Place> {
        let pat = self.cx.representative(pat);
        if let Some(place) = self.guard_places.get(&pat) {
            return Some(place.clone());
        }
        if let Some(&local) = self.bindings.get(&pat) {
            return Some(Place::local(local));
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
    fn self_value(&mut self) -> Option<Place> {
        if let Some(place) = &self.self_place {
            return Some(place.clone());
        }
        self.capture(crate::mir::LocalName::SelfValue, TyId::NONE)
    }

    /// A typed literal's variant, with its payload type, when the path
    /// names one: `Shape::Rect{ w: 1, h: 2 }`.
    fn literal_variant(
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
    fn record(
        &mut self,
        expr: ExprId,
        ty: TyId,
        fields: List<FieldInit>,
        base: Option<ExprId>,
        bare_rest: bool,
    ) -> Rvalue {
        let mut names = Vec::new();
        let mut operands = Vec::new();
        for (i, field) in self.cx.hir.list(fields).iter().copied().enumerate() {
            let Some(name) = self.field_name(field.name) else {
                continue;
            };
            let operand = match field.value {
                Some(value) => self.as_operand(value),
                None => {
                    let res = self
                        .cx
                        .analysis
                        .resolution
                        .shorthands
                        .get(&(self.cx.file, expr, i as u32))
                        .copied();
                    let place = match res {
                        Some(Res::Local(Local::Binding { pat, .. })) => self.binding_place(pat),
                        _ => None,
                    };
                    match place {
                        Some(place) => {
                            let ty = self.place_ty(&place);
                            self.read(place, ty)
                        }
                        None => Operand::Constant(Constant::Error),
                    }
                }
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
    fn field_name(&self, name: FieldName) -> Option<Symbol> {
        match name {
            FieldName::Ident(ident) => Some(ident.name),
            FieldName::Lang(field) => self.cx.symbol(field.name()),
        }
    }

    // ---- Calls ----

    /// Calls `callee` with `args` into `dest`, and goes on after it.
    pub(crate) fn call(&mut self, dest: Place, callee: Callee, args: Vec<Operand>, span: Span) {
        self.call_chosen(dest, callee, args, Vec::new(), span);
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

    /// Writes the value of `expr`, seen as a trait object, to `dest`.
    fn dyn_into(&mut self, dest: Place, expr: ExprId, coercion: DynCoercion) {
        let span = self.span(expr);
        let ty = self.cx.ty(expr);
        let source = self.temp(ty, span);
        let outer = self.to_dyn.replace(expr);
        self.into(Place::local(source), expr);
        self.to_dyn = outer;
        let value = Rvalue::ToDyn {
            operand: Operand::Move(Place::local(source)),
            ty: coercion.target,
            chosen: coercion.chosen,
        };
        self.assign(dest, value, span);
    }

    pub(crate) fn chosen_at(&self, expr: ExprId) -> Vec<Chosen> {
        self.cx
            .analysis
            .types
            .chosen
            .get(&(self.cx.file, expr))
            .cloned()
            .unwrap_or_default()
    }

    /// A call whose generic callee's bounds were met by the `impl`s
    /// `chosen`.
    pub(crate) fn call_chosen(
        &mut self,
        dest: Place,
        callee: Callee,
        args: Vec<Operand>,
        chosen: Vec<Chosen>,
        span: Span,
    ) {
        let next = self.new_block();
        self.terminate(
            TerminatorKind::Call {
                callee,
                args,
                dest,
                target: Some(next),
                chosen,
            },
            span,
        );
        self.enter(next);
    }

    /// An argument: a `&mut` place is reborrowed rather than moved, as
    /// Rust does where a `&mut` is expected.
    fn argument(&mut self, arg: ExprId) -> Operand {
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
        self.assign(Place::local(temp), value, span);
        Operand::Move(Place::local(temp))
    }

    fn arguments(&mut self, args: List<ExprId>) -> Vec<Operand> {
        self.list(args)
            .iter()
            .map(|&a| {
                // What checking evaluated isn't computed again.
                let key = (self.cx.file, a);
                if self.cx.analysis.types.const_args.contains_key(&key) {
                    Operand::Constant(Constant::ConstArg(key.0, key.1))
                } else {
                    self.argument(a)
                }
            })
            .collect()
    }

    fn call_into(&mut self, dest: Place, expr: ExprId, callee: ExprId, args: List<ExprId>) {
        let span = self.span(expr);
        let target = match self.cx.hir.expr(callee).kind {
            ExprKind::Instantiate { target, .. } => target,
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
                            Place::local(temp),
                            Rvalue::Aggregate(Aggregate::Tuple, items),
                            span,
                        );
                        vec![self.read(Place::local(temp), payload_ty)]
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
                    self.call_chosen(dest, Callee::Routine(def), args, chosen, span);
                    return;
                }
                PathValue::Constant(Constant::Error) if self.is_written_path(path) => {
                    // AIR chose the `impl` for `Self` at the call (B4.6).
                    let chosen = self.chosen_at(expr);
                    let args = self.arguments(args);
                    self.call_chosen(dest, Callee::Path(self.cx.file, target), args, chosen, span);
                    return;
                }
                _ => {}
            }
        }
        let callee = self.as_operand(target);
        let args = self.arguments(args);
        self.call(dest, Callee::Value(callee), args, span);
    }

    fn is_written_path(&self, path: PathRef) -> bool {
        match path {
            PathRef::Written(p) => self.cx.hir.list(p.segments).len() > 1,
            PathRef::Lang(_) => false,
        }
    }

    fn method_into(
        &mut self,
        dest: Place,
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
                    _ => Receiver::Value,
                }),
                _ => None,
            });
        let mut operands = Vec::new();
        if let Some(mode) = mode {
            let mut place = self.as_place_value(receiver);
            let mut ty = self.cx.ty(receiver);
            for _ in 0..resolved.derefs {
                place = place.project(Projection::Deref);
                ty = self.cx.types.deref(ty).unwrap_or(TyId::NONE);
            }
            operands.push(match mode {
                Receiver::Value => self.read(place, ty),
                Receiver::Ref | Receiver::RefMut => {
                    let mutable = mode == Receiver::RefMut;
                    let temp = self.temp(TyId::NONE, span);
                    // The automatic `&mut self` is two-phase (B2.6).
                    let two_phase = mutable;
                    self.assign(
                        Place::local(temp),
                        Rvalue::Ref {
                            mutable,
                            place,
                            two_phase,
                        },
                        span,
                    );
                    Operand::Move(Place::local(temp))
                }
            });
        }
        operands.extend(self.arguments(args));
        let chosen = self.chosen_at(expr);
        self.call_chosen(dest, Callee::Routine(resolved.def), operands, chosen, span);
    }

    // ---- Operators and assignment ----

    fn binary_into(
        &mut self,
        dest: Place,
        expr: ExprId,
        first: ExprId,
        rest: List<cyallo_hir::hir::BinaryTerm>,
    ) {
        let ty = self.cx.ty(expr);
        let terms = self.cx.hir.list(rest);
        let mut left = first;
        let mut left_value: Option<Operand> = None;
        let mut left_ty = self.cx.ty(first);
        for (i, term) in terms.iter().enumerate() {
            let last = i + 1 == terms.len();
            let target = if last {
                dest.clone()
            } else {
                Place::local(self.temp(ty, term.span))
            };
            let right_ty = self.cx.ty(term.operand);
            // From the chain's start, so a step that panics points at
            // `a + b`, not `+ b`.
            let span = Span {
                start: self.cx.hir.expr(first).span.start,
                end: term.span.end,
            };
            if self.cx.types.is_primitive(left_ty) && self.cx.types.is_primitive(right_ty) {
                let a = match left_value.take() {
                    Some(v) => v,
                    None => self.as_operand(left),
                };
                let b = self.as_operand(term.operand);
                self.assign(target.clone(), Rvalue::Binary(term.op, a, b), span);
            } else if term.op.is_comparison() {
                let a = match left_value.take() {
                    Some(v) => self.operand_place(v, left_ty, span),
                    None => self.as_place_value(left),
                };
                let b = self.as_place_value(term.operand);
                let (trait_name, method) = comparison(term.op);
                let ra = self.borrow(a, span);
                let rb = self.borrow(b, span);
                let chosen = self.chosen_at(term.operand);
                self.call_chosen(
                    target.clone(),
                    Callee::Operator { trait_name, method },
                    vec![ra, rb],
                    chosen,
                    span,
                );
            } else {
                let a = match left_value.take() {
                    Some(v) => v,
                    None => self.as_operand(left),
                };
                let b = self.as_operand(term.operand);
                let (trait_name, method) = arithmetic(term.op);
                let chosen = self.chosen_at(term.operand);
                self.call_chosen(
                    target.clone(),
                    Callee::Operator { trait_name, method },
                    vec![a, b],
                    chosen,
                    span,
                );
            }
            left = term.operand;
            left_ty = ty;
            left_value = Some(self.read(target, ty));
        }
    }

    /// An operand as a place, in a temporary if it is a constant.
    fn operand_place(&mut self, operand: Operand, ty: TyId, span: Span) -> Place {
        match operand {
            Operand::Copy(p) | Operand::Move(p) => p,
            constant => {
                let temp = self.temp(ty, span);
                self.assign(Place::local(temp), Rvalue::Use(constant), span);
                Place::local(temp)
            }
        }
    }

    /// `&place`, in a temporary.
    fn borrow(&mut self, place: Place, span: Span) -> Operand {
        let temp = self.temp(TyId::NONE, span);
        self.assign(
            Place::local(temp),
            Rvalue::Ref {
                mutable: false,
                place,
                two_phase: false,
            },
            span,
        );
        Operand::Move(Place::local(temp))
    }

    /// `place = value` or `place op= value`.
    /// The assignment `expr`, `place op value`.
    pub(crate) fn assign_expr(
        &mut self,
        expr: ExprId,
        (op, place, value): (AssignOp, ExprId, ExprId),
        span: Span,
    ) {
        let target = *self.cx.hir.expr(place);
        if op == AssignOp::Assign {
            match target.kind {
                ExprKind::Underscore => {
                    let temp = self.temp(self.cx.ty(value), span);
                    self.into(Place::local(temp), value);
                    return;
                }
                ExprKind::Tuple(items) => {
                    // `(a, b) = (b, a)`: the value first, then each part.
                    let ty = self.cx.ty(value);
                    let temp = self.temp(ty, span);
                    self.into(Place::local(temp), value);
                    for (i, &item) in self.list(items).iter().enumerate() {
                        let part = Place::local(temp).project(Projection::TupleField(i as u32));
                        let part_ty = self.place_ty(&part);
                        let operand = self.read(part, part_ty);
                        self.store(item, operand, span);
                    }
                    return;
                }
                _ => {}
            }
            let operand = self.as_operand(value);
            self.store(place, operand, span);
            return;
        }
        let ty = self.cx.ty(place);
        let binary = binary_of(op);
        match self.as_place(place) {
            Access::Place(target) if self.cx.types.is_primitive(ty) => {
                let b = self.as_operand(value);
                let a = Operand::Copy(target.clone());
                self.assign(target, Rvalue::Binary(binary, a, b), span);
            }
            Access::Place(target) => {
                let temp = self.temp(TyId::NONE, span);
                self.assign(
                    Place::local(temp),
                    Rvalue::Ref {
                        mutable: true,
                        place: target,
                        // A compound assignment's `&mut` is two-phase (B2.6).
                        two_phase: true,
                    },
                    span,
                );
                let b = self.as_operand(value);
                let (trait_name, method) = compound(op);
                let unit = self.temp(TyId::NONE, span);
                let chosen = self.chosen_at(expr);
                self.call_chosen(
                    Place::local(unit),
                    Callee::Operator { trait_name, method },
                    vec![Operand::Move(Place::local(temp)), b],
                    chosen,
                    span,
                );
            }
            Access::Prop { object, name } => {
                let feedback = self.feedback();
                let current = self.temp(ty, span);
                self.assign(
                    Place::local(current),
                    Rvalue::GetProp {
                        object: object.clone(),
                        name,
                        feedback,
                    },
                    span,
                );
                let b = self.as_operand(value);
                let a = Operand::Copy(Place::local(current));
                let result = self.temp(ty, span);
                self.assign(Place::local(result), Rvalue::Binary(binary, a, b), span);
                let feedback = self.feedback();
                self.push(
                    StatementKind::SetProp {
                        object,
                        name,
                        value: Operand::Move(Place::local(result)),
                        feedback,
                    },
                    span,
                );
            }
        }
    }

    /// Stores `value` into the place `expr` names, dropping what was there.
    /// The variable or argument `operand` reads whole, if it does.
    fn variable(&self, operand: &Operand) -> Option<LocalId> {
        let (Operand::Copy(place) | Operand::Move(place)) = operand else {
            return None;
        };
        let kind = self.body.locals[place.local.index()].kind;
        (place.projection.is_empty() && matches!(kind, LocalKind::User | LocalKind::Arg))
            .then_some(place.local)
    }

    /// A temporary holding the index `at`.
    fn index_copy(&mut self, at: Operand, index: ExprId, span: Span) -> LocalId {
        let local = self.temp(self.cx.ty(index), span);
        self.assign(Place::local(local), Rvalue::Use(at), span);
        local
    }

    fn store(&mut self, expr: ExprId, value: Operand, span: Span) {
        match self.place_of(expr, true) {
            Access::Place(place) => {
                let ty = self.place_ty(&place);
                let ty = if ty == TyId::NONE {
                    self.cx.ty(expr)
                } else {
                    ty
                };
                if !self.cx.types.is_copy(ty) {
                    let next = self.new_block();
                    self.terminate(
                        TerminatorKind::Drop {
                            place: place.clone(),
                            target: next,
                        },
                        span,
                    );
                    self.enter(next);
                }
                self.assign(place, Rvalue::Use(value), span);
            }
            Access::Prop { object, name } => {
                let feedback = self.feedback();
                self.push(
                    StatementKind::SetProp {
                        object,
                        name,
                        value,
                        feedback,
                    },
                    span,
                );
            }
        }
    }

    // ---- `if` ----

    fn if_into(&mut self, dest: Place, arms: List<IfArm>, otherwise: Option<ExprId>, span: Span) {
        let join = self.new_block();
        for arm in self.cx.hir.list(arms).iter().copied() {
            self.push_scope(true);
            let then = self.new_block();
            let other = self.new_block();
            self.cond(arm.cond, then, other);
            let depth = self.scopes.len() - 1;
            self.enter(then);
            self.into(dest.clone(), arm.then);
            self.exit_scope(depth, arm.span);
            self.goto(join, arm.span);
            self.enter(other);
            self.exit_scope(depth, arm.span);
            if let Some(scope) = self.scopes.pop() {
                self.names.truncate(scope.names);
            }
        }
        match otherwise {
            Some(block) => self.into(dest, block),
            None => self.assign(dest, Rvalue::Use(Operand::Constant(Constant::Unit)), span),
        }
        self.goto(join, span);
        self.enter(join);
    }

    /// Branches to `yes` if the condition `expr` holds and to `no` if not,
    /// binding what its `let`s bind on the way to `yes`.
    pub(crate) fn cond(&mut self, expr: ExprId, yes: crate::mir::BlockId, no: crate::mir::BlockId) {
        let node = *self.cx.hir.expr(expr);
        match node.kind {
            ExprKind::Paren(inner) => self.cond(inner, yes, no),
            // `!x` on a `bool` is `x` with the branches swapped; a user's
            // `Not` is still a call.
            ExprKind::Unary {
                op: UnaryOp::Not,
                operand,
            } if self.cx.types.is_primitive(self.cx.ty(operand))
                && !matches!(self.cx.hir.expr(operand).kind, ExprKind::Let { .. }) =>
            {
                self.cond(operand, no, yes);
            }
            ExprKind::Let { pat, scrutinee } => {
                self.declare_bindings(pat);
                let ty = self.cx.ty(scrutinee);
                let place = self.as_place_value(scrutinee);
                self.match_pattern(pat, place, ty, yes, no);
            }
            ExprKind::Binary { first, rest }
                if self
                    .cx
                    .hir
                    .list(rest)
                    .first()
                    .is_some_and(|t| matches!(t.op, BinaryOp::And | BinaryOp::Or)) =>
            {
                let terms: Vec<ExprId> = std::iter::once(first)
                    .chain(self.cx.hir.list(rest).iter().map(|t| t.operand))
                    .collect();
                let and = self.cx.hir.list(rest)[0].op == BinaryOp::And;
                let (last, init) = terms.split_last().expect("a chain has two operands");
                for &term in init {
                    let next = self.new_block();
                    if and {
                        self.cond(term, next, no);
                    } else {
                        self.cond(term, yes, next);
                    }
                    self.enter(next);
                }
                self.cond(*last, yes, no);
            }
            _ => {
                let value = self.as_operand(expr);
                self.terminate(
                    TerminatorKind::Switch {
                        discr: value,
                        targets: vec![(0, no)],
                        otherwise: yes,
                    },
                    node.span,
                );
            }
        }
    }
}

fn binary_of(op: AssignOp) -> BinaryOp {
    match op {
        AssignOp::Assign | AssignOp::Add => BinaryOp::Add,
        AssignOp::Sub => BinaryOp::Sub,
        AssignOp::Mul => BinaryOp::Mul,
        AssignOp::Div => BinaryOp::Div,
        AssignOp::Rem => BinaryOp::Rem,
        AssignOp::BitXor => BinaryOp::BitXor,
        AssignOp::BitAnd => BinaryOp::BitAnd,
        AssignOp::BitOr => BinaryOp::BitOr,
        AssignOp::Shl => BinaryOp::Shl,
        AssignOp::Shr => BinaryOp::Shr,
    }
}

/// The trait and method of an arithmetic or bit operator.
fn arithmetic(op: BinaryOp) -> (&'static str, &'static str) {
    match op {
        BinaryOp::Add => ("Add", "add"),
        BinaryOp::Sub => ("Sub", "sub"),
        BinaryOp::Mul => ("Mul", "mul"),
        BinaryOp::Div => ("Div", "div"),
        BinaryOp::Rem => ("Rem", "rem"),
        BinaryOp::BitAnd => ("BitAnd", "bitand"),
        BinaryOp::BitOr => ("BitOr", "bitor"),
        BinaryOp::BitXor => ("BitXor", "bitxor"),
        BinaryOp::Shl => ("Shl", "shl"),
        _ => ("Shr", "shr"),
    }
}

/// The trait and method of a comparison.
fn comparison(op: BinaryOp) -> (&'static str, &'static str) {
    match op {
        BinaryOp::Eq => ("PartialEq", "eq"),
        BinaryOp::Ne => ("PartialEq", "ne"),
        BinaryOp::Lt => ("PartialOrd", "lt"),
        BinaryOp::Le => ("PartialOrd", "le"),
        BinaryOp::Gt => ("PartialOrd", "gt"),
        _ => ("PartialOrd", "ge"),
    }
}

/// The trait and method of a compound assignment.
fn compound(op: AssignOp) -> (&'static str, &'static str) {
    match op {
        AssignOp::Sub => ("SubAssign", "sub_assign"),
        AssignOp::Mul => ("MulAssign", "mul_assign"),
        AssignOp::Div => ("DivAssign", "div_assign"),
        AssignOp::Rem => ("RemAssign", "rem_assign"),
        AssignOp::BitXor => ("BitXorAssign", "bitxor_assign"),
        AssignOp::BitAnd => ("BitAndAssign", "bitand_assign"),
        AssignOp::BitOr => ("BitOrAssign", "bitor_assign"),
        AssignOp::Shl => ("ShlAssign", "shl_assign"),
        AssignOp::Shr => ("ShrAssign", "shr_assign"),
        _ => ("AddAssign", "add_assign"),
    }
}
