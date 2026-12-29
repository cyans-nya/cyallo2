//! Labels, `break` and `continue`: which loop or block each one leaves,
//! and the rules Rust checks for them. Also that a `return` has a routine
//! or closure to leave.
//!
//! *Assumed (follows Rust):*
//!
//! - `break` and `continue` must be inside a loop (E0268), and a label must
//!   name an enclosing loop or labeled block (E0426). `continue` can't go
//!   to a block (E0696).
//! - `break value` can't leave a `while` or `for` loop (E0571): their value
//!   is always `()`. An unlabeled `break value` in a `for` is already
//!   reported by HIR lowering, so it isn't reported again here.
//! - An unlabeled `break` or `continue` directly inside a labeled block is
//!   an error (E0695), and so is one in a `while` condition (E0590).
//! - Labels don't reach into closures, items or the expressions inside
//!   types.
//! - `return`, and so `?`, must be in the body of a routine or closure
//!   (E0572), not in a `const`'s value or an expression inside a type.
//!
//! The loops are found in HIR's desugared form: a `while` is a `loop` whose
//! body is an `if` marked with the `while` desugaring, and a `for` is a
//! `loop` marked with the `for` desugaring. A `break` that a desugaring
//! generated is not checked.

use hashbrown::HashMap;

use cyallo_hir::hir::{
    ConstArg, ExprKind, ItemKind, Label, List, StmtKind, TypeKind, WorldEntryKind,
};
use cyallo_hir::{Desugaring, ExprId, Hir, ItemId, TypeId};
use cyallo_lexer::Span;

use crate::error::{AirError, LoopKind};
use crate::program::{FileId, Program, to_index};
use crate::res::DefId;

/// Where each `break` and `continue` goes.
#[derive(Debug, Default)]
pub struct Jumps {
    /// The `break` or `continue` expression, and the loop or labeled block
    /// it leaves, in the same file.
    pub targets: HashMap<(FileId, ExprId), ExprId>,
}

/// One enclosing construct a jump can see.
#[derive(Clone, Copy)]
enum Frame {
    /// A loop, written or generated.
    Loop {
        id: ExprId,
        label: Option<Span>,
        kind: Option<LoopKind>,
    },
    /// A labeled block.
    Block { id: ExprId, label: Span },
    /// The condition of a `while`: an unlabeled jump can't come from here.
    WhileCondition,
    /// An item or a type: nothing outside is visible, and there is nothing
    /// to `return` from.
    Barrier,
    /// The body of a routine or closure: nothing outside is visible, and a
    /// `return` leaves it.
    Body,
}

/// Checks every jump in every file.
pub fn check(program: &Program, errors: &mut impl Extend<AirError>) -> Jumps {
    let mut jumps = Jumps::default();
    for (index, file) in program.files.iter().enumerate() {
        let id = FileId(to_index(index));
        Walker::new(program, id, &mut jumps, errors).items(file.root.items);
    }
    jumps
}

/// Checks every jump and `return` in one item written in a module. A `mod`
/// is left out: its items are the child module's.
pub(crate) fn check_item(
    program: &Program,
    def: DefId,
    jumps: &mut Jumps,
    errors: &mut impl Extend<AirError>,
) {
    let kind = program.file(def.file).hir.item(def.item).kind;
    if !matches!(kind, ItemKind::Mod { .. }) {
        Walker::new(program, def.file, jumps, errors).item(def.item);
    }
}

struct Walker<'a, E: Extend<AirError>> {
    hir: &'a Hir,
    source: &'a [u8],
    file: FileId,
    frames: Vec<Frame>,
    jumps: &'a mut Jumps,
    errors: &'a mut E,
}

impl<'a, E: Extend<AirError>> Walker<'a, E> {
    fn new(program: &'a Program, file: FileId, jumps: &'a mut Jumps, errors: &'a mut E) -> Self {
        let source = program.file(file);
        Self {
            hir: &source.hir,
            source: source.source.bytes(),
            file,
            frames: Vec::new(),
            jumps,
            errors,
        }
    }

    /// Runs `f` with `frame` on top.
    fn with(&mut self, frame: Frame, f: impl FnOnce(&mut Self)) {
        self.frames.push(frame);
        f(self);
        self.frames.pop();
    }

    fn label_text(&self, span: Span) -> &'a [u8] {
        self.source
            .get(span.start as usize..span.end as usize)
            .unwrap_or_default()
    }

    fn error(&mut self, error: AirError) {
        self.errors.extend([error]);
    }

    // ---- Items and types: each is a barrier ----

    fn items(&mut self, list: List<ItemId>) {
        for &item in self.hir.list(list).iter() {
            self.item(item);
        }
    }

    fn item(&mut self, id: ItemId) {
        let kind = self.hir.item(id).kind;
        self.with(Frame::Barrier, |w| match kind {
            ItemKind::Const { ty, value, .. } => {
                w.opt_ty(ty);
                if let Some(value) = value {
                    w.expr(value);
                }
            }
            ItemKind::Routine(routine) => {
                for param in w.hir.list(routine.params).iter().copied() {
                    match param.kind {
                        cyallo_hir::hir::ParamKind::Value { ty, .. }
                        | cyallo_hir::hir::ParamKind::Const { ty, .. }
                        | cyallo_hir::hir::ParamKind::SelfTyped(ty) => w.ty(ty),
                        cyallo_hir::hir::ParamKind::SelfShort(_)
                        | cyallo_hir::hir::ParamKind::Lifetime(_) => {}
                    }
                }
                w.opt_ty(routine.ret);
                if let Some(body) = routine.body {
                    w.with(Frame::Body, |w| w.expr(body));
                }
            }
            ItemKind::Impl {
                trait_ref,
                self_ty,
                items,
                ..
            } => {
                w.opt_ty(trait_ref);
                w.ty(self_ty);
                w.items(items);
            }
            ItemKind::Mod {
                items: Some(items), ..
            } => w.items(items),
            ItemKind::Mod { items: None, .. } | ItemKind::Use(_) | ItemKind::Error => {}
        });
    }

    fn opt_ty(&mut self, ty: Option<TypeId>) {
        if let Some(ty) = ty {
            self.ty(ty);
        }
    }

    fn ty(&mut self, id: TypeId) {
        let kind = self.hir.ty(id).kind;
        self.with(Frame::Barrier, |w| match kind {
            TypeKind::Error => {}
            TypeKind::Path {
                args, constraints, ..
            } => {
                if let Some(args) = args {
                    w.const_args(args);
                }
                for constraint in w.hir.list(constraints).iter().copied() {
                    w.ty(constraint.ty);
                }
            }
            TypeKind::Qualified {
                self_ty, trait_ref, ..
            } => {
                w.ty(self_ty);
                w.ty(trait_ref);
            }
            TypeKind::Slice(inner)
            | TypeKind::Dyn { traits: inner, .. }
            | TypeKind::Maybe(inner)
            | TypeKind::Ref { inner, .. }
            | TypeKind::Pointer { inner, .. } => w.ty(inner),
            TypeKind::Tuple(list) | TypeKind::Bounds(list) => {
                for ty in w.hir.list(list).iter().copied() {
                    w.ty(ty);
                }
            }
            TypeKind::Array { elem, len } => {
                w.ty(elem);
                w.expr(len);
            }
            TypeKind::Ranged { base, start, end } => {
                w.ty(base);
                for end in [start, end].into_iter().flatten() {
                    w.expr(end);
                }
            }
            TypeKind::Shape { fields, .. } => {
                for field in w.hir.list(fields).iter().copied() {
                    w.ty(field.ty);
                }
            }
            TypeKind::Enum { variants, .. } => {
                for variant in w.hir.list(variants).iter().copied() {
                    w.opt_ty(variant.payload);
                }
            }
            TypeKind::Trait { items, .. } => w.items(items),
            TypeKind::World(entries) => {
                for entry in w.hir.list(entries).iter().copied() {
                    match entry.kind {
                        WorldEntryKind::Import {
                            members: Some(members),
                            ..
                        } => w.items(members),
                        WorldEntryKind::Export(item) => w.item(item),
                        _ => {}
                    }
                }
            }
            TypeKind::Routine { params, ret, .. } => {
                for ty in w.hir.list(params).iter().copied() {
                    w.ty(ty);
                }
                w.opt_ty(ret);
            }
        });
    }

    fn const_args(&mut self, args: List<ConstArg>) {
        for arg in self.hir.list(args).iter().copied() {
            match arg {
                ConstArg::Type(ty) => self.ty(ty),
                ConstArg::Expr(expr) => self.with(Frame::Barrier, |w| w.expr(expr)),
                ConstArg::Lifetime(_) => {}
            }
        }
    }

    // ---- Expressions ----

    fn exprs(&mut self, list: List<ExprId>) {
        for expr in self.hir.list(list).iter().copied() {
            self.expr(expr);
        }
    }

    fn expr(&mut self, id: ExprId) {
        let expr = *self.hir.expr(id);
        match expr.kind {
            ExprKind::Error
            | ExprKind::Lit(_)
            | ExprKind::Path(_)
            | ExprKind::Generated(_)
            | ExprKind::Underscore => {}
            ExprKind::GcRef { place, .. } => self.expr(place),
            ExprKind::Delete(inner) => self.expr(inner),
            ExprKind::Unary { operand, .. } => self.expr(operand),
            ExprKind::Alloc { value, .. } => self.expr(value),
            ExprKind::Tuple(list) | ExprKind::Array(list) => self.exprs(list),
            ExprKind::Repeat { value, count } => {
                self.expr(value);
                self.expr(count);
            }
            // An initializer's target is a path: no jumps in it.
            ExprKind::AnonLiteral { fields, rest }
            | ExprKind::TypedLiteral { fields, rest, .. }
            | ExprKind::ObjectInit { fields, rest, .. } => {
                for field in self.hir.list(fields).iter().copied() {
                    if let Some(value) = field.value {
                        self.expr(value);
                    }
                }
                if let Some(base) = rest.and_then(|r| r.base) {
                    self.expr(base);
                }
            }
            ExprKind::Binary { first, rest } => {
                self.expr(first);
                for term in self.hir.list(rest).iter().copied() {
                    self.expr(term.operand);
                }
            }
            ExprKind::Assign { place, value, .. } => {
                self.expr(place);
                self.expr(value);
            }
            ExprKind::Cast { value, ty, .. } => {
                self.expr(value);
                self.ty(ty);
            }
            ExprKind::Call { callee, args } => {
                self.expr(callee);
                self.exprs(args);
            }
            ExprKind::MethodCall {
                receiver,
                generics,
                args,
                ..
            } => {
                self.expr(receiver);
                if let Some(generics) = generics {
                    self.const_args(generics);
                }
                self.exprs(args);
            }
            ExprKind::Instantiate { target, args } => {
                self.expr(target);
                self.const_args(args);
            }
            ExprKind::ListInit {
                target,
                elements,
                count,
            } => {
                self.expr(target);
                self.exprs(elements);
                if let Some(count) = count {
                    self.expr(count);
                }
            }
            ExprKind::Specialize { base, args } => {
                self.expr(base);
                self.const_args(args);
            }
            ExprKind::Field { base, .. } | ExprKind::TupleIndex { base, .. } => self.expr(base),
            ExprKind::Index { base, index } => {
                self.expr(base);
                self.expr(index);
            }
            ExprKind::Closure(closure) => self.with(Frame::Body, |w| {
                for param in w.hir.list(closure.params).iter().copied() {
                    w.opt_ty(param.ty);
                }
                w.opt_ty(closure.ret);
                w.expr(closure.body);
            }),
            ExprKind::If { arms, otherwise } => {
                let while_condition = matches!(
                    expr.desugaring,
                    Some(Desugaring::WhileLoop | Desugaring::WhileLet)
                );
                for arm in self.hir.list(arms).iter().copied() {
                    if while_condition {
                        self.with(Frame::WhileCondition, |w| w.expr(arm.cond));
                    } else {
                        self.expr(arm.cond);
                    }
                    self.expr(arm.then);
                }
                if let Some(otherwise) = otherwise {
                    self.expr(otherwise);
                }
            }
            ExprKind::Let { scrutinee, .. } => self.expr(scrutinee),
            ExprKind::Match { scrutinee, arms } => {
                self.expr(scrutinee);
                for arm in self.hir.list(arms).iter().copied() {
                    if let Some(guard) = arm.guard {
                        self.expr(guard);
                    }
                    self.expr(arm.body);
                }
            }
            ExprKind::Block {
                label, stmts, tail, ..
            } => {
                let walk = |w: &mut Self| {
                    for stmt in w.hir.list(stmts).iter().copied() {
                        match w.hir.stmt(stmt).kind {
                            StmtKind::Let {
                                ty,
                                init,
                                otherwise,
                                ..
                            } => {
                                w.opt_ty(ty);
                                if let Some(init) = init {
                                    w.expr(init);
                                }
                                if let Some(otherwise) = otherwise {
                                    w.expr(otherwise);
                                }
                            }
                            StmtKind::Expr { expr, .. } => w.expr(expr),
                            StmtKind::Item(item) => w.item(item),
                            StmtKind::Empty | StmtKind::Error => {}
                        }
                    }
                    if let Some(tail) = tail {
                        w.expr(tail);
                    }
                };
                match label {
                    Some(Label { span }) => self.with(Frame::Block { id, label: span }, walk),
                    None => walk(self),
                }
            }
            ExprKind::Loop { label, body } => {
                let kind = match expr.desugaring {
                    Some(Desugaring::ForLoop) => Some(LoopKind::For),
                    Some(Desugaring::WhileLoop | Desugaring::WhileLet) => Some(LoopKind::While),
                    _ => None,
                };
                let frame = Frame::Loop {
                    id,
                    label: label.map(|l| l.span),
                    kind,
                };
                self.with(frame, |w| w.expr(body));
            }
            ExprKind::Break { label, value } => {
                if let Some(value) = value {
                    self.expr(value);
                }
                if expr.desugaring.is_none() {
                    self.jump(
                        id,
                        expr.span,
                        label,
                        Jump::Break {
                            value: value.is_some(),
                        },
                    );
                }
            }
            ExprKind::Continue { label } => {
                if expr.desugaring.is_none() {
                    self.jump(id, expr.span, label, Jump::Continue);
                }
            }
            ExprKind::Return(value) => {
                if let Some(value) = value {
                    self.expr(value);
                }
                if !self.in_body() {
                    let (file, span) = (self.file, expr.span);
                    // The `return` of a `?` is not in the source.
                    self.error(match expr.desugaring {
                        Some(Desugaring::QuestionMark) => {
                            AirError::QuestionOutsideRoutine { file, span }
                        }
                        _ => AirError::ReturnOutsideRoutine { file, span },
                    });
                }
            }
            ExprKind::Type(ty) => self.ty(ty),
        }
    }

    /// True if a `return` here has a routine or closure to leave.
    fn in_body(&self) -> bool {
        let barrier = self
            .frames
            .iter()
            .rev()
            .find(|frame| matches!(frame, Frame::Barrier | Frame::Body));
        matches!(barrier, Some(Frame::Body))
    }

    /// Finds where a jump goes, and checks it.
    fn jump(&mut self, id: ExprId, span: Span, label: Option<Label>, jump: Jump) {
        let file = self.file;
        let target = match label {
            Some(label) => self.labeled_target(label, span, jump),
            None => self.unlabeled_target(span, jump),
        };
        if let Some((target, kind)) = target {
            self.jumps.targets.insert((file, id), target);
            if let (Jump::Break { value: true }, Some(kind)) = (jump, kind) {
                // An unlabeled one in a `for` was reported by HIR lowering.
                if label.is_some() || kind == LoopKind::While {
                    self.error(AirError::BreakWithValueInLoop { file, span, kind });
                }
            }
        }
    }

    /// The loop or block named by `label`, and the loop's kind.
    fn labeled_target(
        &mut self,
        label: Label,
        span: Span,
        jump: Jump,
    ) -> Option<(ExprId, Option<LoopKind>)> {
        let file = self.file;
        let name = self.label_text(label.span);
        for frame in self.frames.iter().rev() {
            match *frame {
                Frame::Barrier | Frame::Body => break,
                Frame::Loop {
                    id,
                    label: Some(l),
                    kind,
                } if self.label_text(l) == name => return Some((id, kind)),
                Frame::Block { id, label: l } if self.label_text(l) == name => {
                    if jump == Jump::Continue {
                        self.error(AirError::ContinueToBlock { file, span });
                        return None;
                    }
                    return Some((id, None));
                }
                _ => {}
            }
        }
        self.error(AirError::UndeclaredLabel {
            file,
            span: label.span,
        });
        None
    }

    /// The innermost enclosing construct, which must be a loop: an
    /// unlabeled jump may not cross a labeled block or leave a `while`
    /// condition.
    fn unlabeled_target(&mut self, span: Span, jump: Jump) -> Option<(ExprId, Option<LoopKind>)> {
        let file = self.file;
        let found = self.frames.last().map(|frame| match *frame {
            Frame::Loop { id, kind, .. } => Ok((id, kind)),
            Frame::Block { .. } => Err(AirError::UnlabeledJumpInLabeledBlock { file, span }),
            Frame::WhileCondition => Err(AirError::JumpInWhileCondition { file, span }),
            Frame::Barrier | Frame::Body => Err(match jump {
                Jump::Break { .. } => AirError::BreakOutsideLoop { file, span },
                Jump::Continue => AirError::ContinueOutsideLoop { file, span },
            }),
        });
        match found {
            Some(Ok(target)) => Some(target),
            Some(Err(error)) => {
                self.error(error);
                None
            }
            None => {
                self.error(match jump {
                    Jump::Break { .. } => AirError::BreakOutsideLoop { file, span },
                    Jump::Continue => AirError::ContinueOutsideLoop { file, span },
                });
                None
            }
        }
    }
}

/// A `break` (with or without a value) or a `continue`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Jump {
    Break { value: bool },
    Continue,
}
