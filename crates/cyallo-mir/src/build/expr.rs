//! Lowering expressions: into a place, as an operand, as a place.

mod call;
mod path;
mod place;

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
        if let Some(record) = self.record_at(expr) {
            return self.record_into(dest, expr, record);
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
                    // `-128i8` is one literal: negating `128`, which an
                    // `i8` can't hold, would overflow.
                    if op == UnaryOp::Neg
                        && let Operand::Constant(Constant::Lit {
                            kind: kind @ (LitKind::Int | LitKind::Float),
                            text,
                            ty,
                        }) = &value
                        && !text.starts_with('-')
                    {
                        let negated = Constant::Lit {
                            kind: *kind,
                            text: format!("-{text}").into(),
                            ty: *ty,
                        };
                        self.assign(dest, Rvalue::Use(Operand::Constant(negated)), span);
                        return;
                    }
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
                ty: TyId::NONE,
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
            // A generic routine specialized, `id.[i32]`: checking gave the
            // base its instance, as for `id::[i32]` (Q21.2).
            ExprKind::Specialize { base, .. } => Rvalue::Use(self.as_operand(base)),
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
            ty: self.cx.ty(expr),
        }
    }

    /// The value of `expr` as an operand.
    pub(crate) fn as_operand(&mut self, expr: ExprId) -> Operand {
        if let Some(coercion) = self.dyn_at(expr) {
            let temp = self.temp(coercion.target, self.span(expr));
            self.dyn_into(Place::local(temp), expr, coercion);
            return Operand::Move(Place::local(temp));
        }
        if let Some(record) = self.record_at(expr) {
            let temp = self.temp(record, self.span(expr));
            self.record_into(Place::local(temp), expr, record);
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

    // ---- Paths ----

    // ---- Calls ----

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
        if op == AssignOp::Assign {
            if self.destructures(place) {
                // `(a, b) = (b, a)`: the value first, then each part.
                let temp = self.temp(self.cx.ty(value), span);
                self.into(Place::local(temp), value);
                self.destructure(place, Place::local(temp), span);
            } else {
                let operand = self.as_operand(value);
                self.store(place, operand, span);
            }
            return;
        }
        let ty = self.cx.ty(place);
        let binary = binary_of(op);
        match self.target_of(place, false) {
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

    /// True if `=` takes the value apart to write `target`'s parts.
    fn destructures(&self, target: ExprId) -> bool {
        match self.cx.hir.expr(target).kind {
            ExprKind::Paren(inner) => self.destructures(inner),
            ExprKind::Underscore
            | ExprKind::Tuple(_)
            | ExprKind::Array(_)
            | ExprKind::AnonLiteral { .. }
            | ExprKind::TypedLiteral { .. } => true,
            _ => false,
        }
    }

    /// Writes the parts of the value at `from` into the places the
    /// destructuring `target` names.
    fn destructure(&mut self, target: ExprId, from: Place, span: Span) {
        match self.cx.hir.expr(target).kind {
            ExprKind::Paren(inner) => self.destructure(inner, from, span),
            ExprKind::Underscore => {}
            ExprKind::Tuple(items) => {
                for (i, &item) in self.list(items).iter().enumerate() {
                    let part = from.project(Projection::TupleField(i as u32));
                    self.destructure(item, part, span);
                }
            }
            ExprKind::Array(items) => {
                for (i, &item) in self.list(items).iter().enumerate() {
                    let part = from.project(Projection::Index(self.element(i, span)));
                    self.destructure(item, part, span);
                }
            }
            ExprKind::AnonLiteral { fields, .. } | ExprKind::TypedLiteral { fields, .. } => {
                self.destructure_fields(target, fields, &from, span);
            }
            _ => {
                let ty = self.place_ty(&from);
                let operand = self.read(from, ty);
                self.store(target, operand, span);
            }
        }
    }

    /// [`Self::destructure`] for the record literal `literal`.
    fn destructure_fields(
        &mut self,
        literal: ExprId,
        fields: List<FieldInit>,
        from: &Place,
        span: Span,
    ) {
        for (i, field) in self.cx.hir.list(fields).iter().enumerate() {
            let Some(name) = self.field_name(field.name) else {
                continue;
            };
            let part = from.project(Projection::Field(name));
            let Some(value) = field.value else {
                // The shorthand `x`: the variable of that name.
                if let Some(place) = self.shorthand_place(literal, i as u32) {
                    let ty = self.place_ty(&part);
                    let operand = self.read(part, ty);
                    self.overwrite(place, ty, operand, span);
                }
                continue;
            };
            self.destructure(value, part, span);
        }
    }

    /// A local holding the index of an array's `i`th element.
    fn element(&mut self, i: usize, span: Span) -> LocalId {
        let local = self.temp(self.cx.types.usize_ty(), span);
        let index = Constant::Lit {
            kind: LitKind::Int,
            text: i.to_string().into(),
            ty: self.cx.types.usize_ty(),
        };
        self.assign(
            Place::local(local),
            Rvalue::Use(Operand::Constant(index)),
            span,
        );
        local
    }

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

    /// What an assignment to `expr` writes: never a temporary made to
    /// hold the expression's value, where the write would be lost. AIR
    /// has reported an `expr` that names no place.
    fn target_of(&mut self, expr: ExprId, at_once: bool) -> Access {
        if self.names_place(expr) {
            self.place_of(expr, at_once)
        } else {
            Access::Place(self.error_place(self.cx.hir.expr(expr).span))
        }
    }

    /// True if `expr` is written as a place is.
    fn names_place(&self, expr: ExprId) -> bool {
        match self.cx.hir.expr(expr).kind {
            ExprKind::Paren(inner) => self.names_place(inner),
            ExprKind::Path(_)
            | ExprKind::Generated(_)
            | ExprKind::Field { .. }
            | ExprKind::TupleIndex { .. }
            | ExprKind::Index { .. }
            | ExprKind::Unary {
                op: UnaryOp::Deref, ..
            } => true,
            _ => false,
        }
    }

    /// Sets `place`, of type `ty`, to `value`, dropping what was there.
    fn overwrite(&mut self, place: Place, ty: TyId, value: Operand, span: Span) {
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

    /// Stores `value` into the place `expr` names, dropping what was there.
    fn store(&mut self, expr: ExprId, value: Operand, span: Span) {
        match self.target_of(expr, true) {
            Access::Place(place) => {
                let ty = self.place_ty(&place);
                let ty = if ty == TyId::NONE {
                    self.cx.ty(expr)
                } else {
                    ty
                };
                self.overwrite(place, ty, value, span);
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
