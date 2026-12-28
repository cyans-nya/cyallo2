//! Questions that wait for an inference variable.
//!
//! A question about a type that is still an unbound variable, such as the
//! fields of `T` in `pick(.{ zz: true }, p)` before `p` fixes `T`, isn't
//! answered "anything goes". It is kept, the expression gets a fresh
//! variable, and the question is asked again once the rest of the body is
//! checked. What still waits at the end is reported as needing its type
//! (Rust's E0282), except a `.{ .. }` literal, which then is the record of
//! what is written.

use super::known::Known;
use super::{AirError, BinaryOp, Checker, ExprId, PatId, Span, Symbol, TyId, UnaryOp, VarKind};
use crate::types::TyKind;
use cyallo_hir::LangDecl;

/// A question waiting for the variable in [`Obligation::waits`].
pub(super) struct Obligation {
    /// The expression or pattern the question is about, for reports.
    pub span: Span,
    /// The variable that was unbound.
    pub waits: TyId,
    /// The type the expression was given, which the answer must fit.
    pub result: TyId,
    /// The question.
    pub what: Wait,
}

/// What an [`Obligation`] asks.
pub(super) enum Wait {
    /// `base.name`.
    Field {
        expr: ExprId,
        base: TyId,
        name: Symbol,
        writing: bool,
    },
    /// `base.0`.
    TupleIndex {
        expr: ExprId,
        base: TyId,
        index: u32,
    },
    /// `operand.*`.
    Deref { expr: ExprId, operand: TyId },
    /// `-operand` or `!operand`.
    Unary {
        expr: ExprId,
        op: UnaryOp,
        operand: TyId,
    },
    /// `base[index]`.
    Index {
        expr: ExprId,
        index: ExprId,
        base: TyId,
        index_ty: TyId,
    },
    /// `callee(args)`, with each argument's type.
    Call {
        expr: ExprId,
        callee: ExprId,
        callee_ty: TyId,
        args: Box<[(ExprId, TyId)]>,
    },
    /// `receiver.name(args)`, with each argument's type.
    Method {
        expr: ExprId,
        receiver: ExprId,
        recv: TyId,
        name: Symbol,
        args: Box<[(ExprId, TyId)]>,
    },
    /// `base::name`, an associated type.
    Projection {
        base: TyId,
        name: Symbol,
        via: Option<TyId>,
    },
    /// The operand `ty` of the built-in operator `op`; `rhs` is the right
    /// side where `ty` is the left.
    Operand {
        op: BinaryOp,
        ty: TyId,
        rhs: Option<TyId>,
    },
    /// `value as to`.
    Cast { expr: ExprId, from: TyId, to: TyId },
    /// `left op right` through the operator's trait.
    Operator {
        lang_trait: LangDecl,
        text: &'static str,
        left: TyId,
        right: TyId,
    },
    /// `left == right` or an ordering, through `PartialEq` or `PartialOrd`.
    Compare {
        op: BinaryOp,
        ty: TyId,
        lang_trait: LangDecl,
    },
    /// `.{ .. }` where the variable `result` is expected: `record` is
    /// the record of what is written.
    Literal { expr: ExprId, record: TyId },
    /// A tuple or record pattern, whose parts were given these types.
    Pattern { pat: PatId, parts: Box<[TyId]> },
}

impl Checker<'_, '_, '_> {
    /// Keeps the question `what` about the unbound variable `waits`, and
    /// gives the type the expression has until it is answered.
    pub(super) fn wait(&mut self, span: Span, waits: TyId, what: Wait) -> TyId {
        let result = self.fresh(VarKind::Any);
        self.wait_as(span, waits, result, what);
        result
    }

    /// Keeps the question `what`, whose answer must fit `result`.
    pub(super) fn wait_as(&mut self, span: Span, waits: TyId, result: TyId, what: Wait) {
        self.obligations.push(Obligation {
            span,
            waits,
            result,
            what,
        });
    }

    /// Asks the waiting questions again until none can be answered, then
    /// reports those still waiting. Called first when a body is finished.
    /// Gives the variables reported, so each is reported once.
    pub(super) fn settle_waiting(&mut self) -> Vec<TyId> {
        let mut waiting = std::mem::take(&mut self.obligations);
        loop {
            let mut progress = false;
            for o in std::mem::take(&mut waiting) {
                if matches!(self.known(o.waits), Known::Unbound(_)) {
                    waiting.push(o);
                } else {
                    progress = true;
                    self.answer(o);
                }
            }
            // An answer may ask a new question.
            waiting.append(&mut self.obligations);
            if progress {
                continue;
            }
            // Nothing else fixes a literal's type: it is the record of
            // what is written, which may answer other questions.
            let mut defaulted = false;
            for o in &waiting {
                if let Wait::Literal { record, .. } = o.what
                    && matches!(self.known(o.waits), Known::Unbound(_))
                {
                    self.unify(o.waits, record);
                    defaulted = true;
                }
            }
            if !defaulted {
                break;
            }
        }
        let mut reported = Vec::new();
        for o in waiting {
            if let Wait::Literal { .. } = o.what {
                // Answered by being its own record.
                continue;
            }
            let var = self.shallow(o.waits);
            if reported.contains(&var) {
                continue;
            }
            reported.push(var);
            self.b.errors.push(AirError::TypeNeeded {
                file: self.file,
                span: o.span,
            });
        }
        reported
    }

    /// Asks `o` again, now that its variable is bound.
    fn answer(&mut self, o: Obligation) {
        let found = match o.what {
            Wait::Field {
                expr,
                base,
                name,
                writing,
            } => self.field(expr, base, name, writing),
            Wait::TupleIndex { expr, base, index } => self.tuple_index(expr, base, index),
            Wait::Deref { expr, operand } => self.deref_of(expr, operand),
            Wait::Unary { expr, op, operand } => self.unary_on(expr, op, operand),
            Wait::Index {
                expr,
                index,
                base,
                index_ty,
            } => self.index_on(expr, index, base, index_ty),
            Wait::Call {
                expr,
                callee,
                callee_ty,
                args,
            } => self.call_typed(expr, callee, callee_ty, &args, Some(o.result)),
            Wait::Method {
                expr,
                receiver,
                recv,
                name,
                args,
            } => self.method_typed(expr, receiver, recv, name, &args, Some(o.result)),
            Wait::Projection { base, name, via } => match match via {
                Some(via) => self.project_as(base, name, via),
                None => self.project(base, name, None),
            } {
                Some(found) => found,
                None => {
                    let base = self.shallow(base);
                    self.intern(TyKind::Projection { base, name })
                }
            },
            Wait::Operand { op, ty, rhs } => {
                self.operand_of(o.span, op, ty, rhs);
                return;
            }
            Wait::Cast { expr, from, to } => {
                self.cast(expr, from, to);
                return;
            }
            Wait::Operator {
                lang_trait,
                text,
                left,
                right,
            } => self.trait_operator(o.span, (lang_trait, text), left, right),
            Wait::Compare { op, ty, lang_trait } => {
                self.comparable(o.span, op, ty, lang_trait);
                return;
            }
            Wait::Literal { expr, record } => {
                self.literal_against(expr, record, o.result);
                return;
            }
            Wait::Pattern { pat, parts } => {
                self.pattern_parts(pat, o.result, &parts);
                return;
            }
        };
        self.coerce(found, o.result, o.span);
    }
}
