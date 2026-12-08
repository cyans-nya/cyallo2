//! The desugarings of `docs/design_note.md`, "HIR": `for`, `while`,
//! `while let`, range literals and `?`. Nothing else is desugared; in
//! particular `if let` and `let` chains stay an `if` with a `let`
//! condition.
//!
//! Every generated node is marked with its [`Desugaring`] and given the
//! span of the source it stands for. Which source part each node points
//! at follows rustc's lowering:
//!
//! - in a `for` loop, the outer block and the `loop` (with its body block)
//!   point at the whole loop; the `into_iter` and `next` calls, the
//!   iterator binding `<_1>` and the `match` point at the iterated
//!   expression; the user's `let pat` and the `Some` arm point at the
//!   pattern; the `None` arm and its `break` point at the whole loop;
//! - in a `while` loop, every generated node points at the whole loop;
//! - in a range literal, the literal points at the whole range, and each
//!   generated field at its operand;
//! - for `expr?`, the `match`, the `branch` call and the `Continue` arm
//!   point at the whole `expr?`; the `Break` arm, the `from_residual` call
//!   and the `return` point at the `?` token.

use cyallo_lexer::Span;
use cyallo_parser::ast::{self, BinaryOp, ExprKind as A};

use super::{JumpScope, Lowerer};
use crate::hir::{
    BindingMode, BindingName, ExprId, ExprKind, FieldInit, FieldName, GenLocal, IfArm, Label, List,
    MatchArm, PatId, PatKind, PathRef, RangeKind, Safety, StmtId, StmtKind, UnaryOp,
};
use crate::lang::{Desugaring, LangField, LangItem};

impl Lowerer<'_> {
    /// Lowers `'label: for pat in iter body` to
    ///
    /// ```text
    /// {
    ///     let mut <_1> = <lang IntoIterator::into_iter>(iter);
    ///     'label: loop {
    ///         let pat = match <lang Iterator::next>(&mut <_1>) {
    ///             <lang Some>(<_2>) => <_2>,
    ///             <lang None> => break,
    ///         };
    ///         body
    ///     }
    /// }
    /// ```
    ///
    /// This is the `let` form. The note's `match` form, which keeps the
    /// temporaries of `iter` alive for the whole loop, waits on the open
    /// question of temporary lifetimes.
    pub(super) fn for_loop(
        &mut self,
        span: Span,
        label: Option<Label>,
        pat: ast::PatId,
        iter: ast::ExprId,
        body: ast::ExprId,
    ) -> ExprId {
        const MARK: Desugaring = Desugaring::ForLoop;
        let iter_span = self.ast.expr(iter).span;
        let pat_span = self.ast.pat(pat).span;

        // The iterated value is evaluated once, outside the loop, so a
        // `break` inside it does not leave this loop.
        let iter = self.expr(iter);
        let iterator = self.gen_local();
        let item = self.gen_local();

        // let mut <_1> = <lang IntoIterator::into_iter>(iter);
        let into_iter = self.lang_call(LangItem::IntoIter, iter, iter_span, MARK);
        let iterator_pat = self.gen_pat(
            PatKind::Binding {
                mode: BindingMode::ValueMut,
                name: BindingName::Generated(iterator),
                sub: None,
            },
            iter_span,
            MARK,
        );
        let iterator_let = self.gen_stmt(
            StmtKind::Let {
                pat: iterator_pat,
                ty: None,
                init: Some(into_iter),
                otherwise: None,
            },
            iter_span,
            MARK,
        );

        // <lang Iterator::next>(&mut <_1>)
        let iterator_read = self.gen_expr(ExprKind::Generated(iterator), iter_span, MARK);
        let iterator_ref = self.gen_expr(
            ExprKind::Unary {
                op: UnaryOp::RefMut,
                operand: iterator_read,
            },
            iter_span,
            MARK,
        );
        let next = self.lang_call(LangItem::Next, iterator_ref, iter_span, MARK);

        // <lang Some>(<_2>) => <_2>
        let item_pat = self.gen_binding(item, pat_span, MARK);
        let some_pat = self.gen_variant(LangItem::Some, item_pat, pat_span, MARK);
        let item_read = self.gen_expr(ExprKind::Generated(item), pat_span, MARK);
        let some_arm = MatchArm {
            pat: some_pat,
            guard: None,
            body: item_read,
            span: pat_span,
            desugaring: Some(MARK),
        };

        // <lang None> => break
        let none_pat = self.gen_pat(PatKind::Path(PathRef::Lang(LangItem::None)), span, MARK);
        let stop = self.gen_expr(
            ExprKind::Break {
                label: None,
                value: None,
            },
            span,
            MARK,
        );
        let none_arm = MatchArm {
            pat: none_pat,
            guard: None,
            body: stop,
            span,
            desugaring: Some(MARK),
        };

        // let pat = match .. { .. };
        let arms = self.list([some_arm, none_arm]);
        let next_match = self.gen_expr(
            ExprKind::Match {
                scrutinee: next,
                arms,
            },
            iter_span,
            MARK,
        );
        let pat = self.pat(pat);
        let item_let = self.gen_stmt(
            StmtKind::Let {
                pat,
                ty: None,
                init: Some(next_match),
                otherwise: None,
            },
            pat_span,
            MARK,
        );

        // 'label: loop { let pat = ..; body }
        let body = self.with_scope(JumpScope::For { span }, |l| l.expr(body));
        let loop_stmts = self.list([item_let]);
        let loop_body = self.gen_block(loop_stmts, body, span, MARK);
        let generated_loop = self.gen_expr(
            ExprKind::Loop {
                label,
                body: loop_body,
            },
            span,
            MARK,
        );

        // { let mut <_1> = ..; 'label: loop { .. } }
        let outer_stmts = self.list([iterator_let]);
        self.gen_block(outer_stmts, generated_loop, span, MARK)
    }

    /// Lowers `'label: while cond body` to
    /// `'label: loop { if cond body else { break } }`.
    ///
    /// A `let` in the condition stays in the `if`, so `while let` takes the
    /// same path and differs only in its marker.
    pub(super) fn while_loop(
        &mut self,
        span: Span,
        label: Option<Label>,
        cond: ast::ExprId,
        body: ast::ExprId,
    ) -> ExprId {
        let mark = if self.has_let(cond) {
            Desugaring::WhileLet
        } else {
            Desugaring::WhileLoop
        };
        let (cond, body) = self.with_scope(JumpScope::Loop, |l| (l.expr(cond), l.expr(body)));
        let stop = self.gen_expr(
            ExprKind::Break {
                label: None,
                value: None,
            },
            span,
            mark,
        );
        let otherwise = self.gen_block(List::EMPTY, stop, span, mark);
        let arms = self.list([IfArm {
            cond,
            then: body,
            span,
        }]);
        let test = self.gen_expr(
            ExprKind::If {
                arms,
                otherwise: Some(otherwise),
            },
            span,
            mark,
        );
        let loop_body = self.gen_block(List::EMPTY, test, span, mark);
        self.gen_expr(
            ExprKind::Loop {
                label,
                body: loop_body,
            },
            span,
            mark,
        )
    }

    /// Lowers a range literal to a literal of a lang range type:
    ///
    /// | Literal | Lowered |
    /// | --- | --- |
    /// | `a..b` | `<lang Range>{ start: a, end: b }` |
    /// | `a..=b` | `<lang RangeInclusive>{ start: a, last: b }` |
    /// | `a..` | `<lang RangeFrom>{ start: a }` |
    /// | `..b` | `<lang RangeTo>{ end: b }` |
    /// | `..=b` | `<lang RangeToInclusive>{ last: b }` |
    /// | `..` | `<lang RangeFull>{}` |
    ///
    /// `a..=` and `..=` without an end are parse errors, already reported;
    /// they lower to an `Error` node.
    pub(super) fn range(
        &mut self,
        span: Span,
        kind: RangeKind,
        start: Option<ast::ExprId>,
        end: Option<ast::ExprId>,
    ) -> ExprId {
        const MARK: Desugaring = Desugaring::RangeLiteral;
        let (item, end_field) = match (kind, start, end) {
            (RangeKind::Inclusive, _, None) => return self.user_expr(ExprKind::Error, span),
            // A literal like the others: the bare name would be the type.
            (RangeKind::HalfOpen, None, None) => (LangItem::RangeFull, LangField::End),
            (RangeKind::HalfOpen, Some(_), Some(_)) => (LangItem::Range, LangField::End),
            (RangeKind::HalfOpen, Some(_), None) => (LangItem::RangeFrom, LangField::End),
            (RangeKind::HalfOpen, None, Some(_)) => (LangItem::RangeTo, LangField::End),
            (RangeKind::Inclusive, Some(_), Some(_)) => (LangItem::RangeInclusive, LangField::Last),
            (RangeKind::Inclusive, None, Some(_)) => (LangItem::RangeToInclusive, LangField::Last),
        };
        // An operand may itself hold a literal, so the fields go on the
        // scratch stack.
        let fields = self.hir.list_mark();
        for (name, operand) in [(LangField::Start, start), (end_field, end)] {
            if let Some(operand) = operand {
                let operand_span = self.ast.expr(operand).span;
                let value = Some(self.expr(operand));
                self.hir.list_push(FieldInit {
                    name: FieldName::Lang(name),
                    value,
                    span: operand_span,
                    desugaring: Some(MARK),
                });
            }
        }
        let fields = self.hir.list_finish(fields);
        self.gen_expr(
            ExprKind::TypedLiteral {
                path: PathRef::Lang(item),
                fields,
                rest: None,
            },
            span,
            MARK,
        )
    }

    /// Lowers `operand?` to
    ///
    /// ```text
    /// match <lang Try::branch>(operand) {
    ///     <lang ControlFlow::Continue>(<_1>) => <_1>,
    ///     <lang ControlFlow::Break>(<_2>) =>
    ///         return <lang FromResidual::from_residual>(<_2>),
    /// }
    /// ```
    ///
    /// The `return` leaves the innermost routine or closure, as any
    /// `return` does.
    pub(super) fn question_mark(&mut self, span: Span, operand: ast::ExprId) -> ExprId {
        const MARK: Desugaring = Desugaring::QuestionMark;
        let question = question_token(span);
        let operand = self.expr(operand);
        let value = self.gen_local();
        let residual = self.gen_local();

        // <lang Try::branch>(operand)
        let branch = self.lang_call(LangItem::TryBranch, operand, span, MARK);

        // <lang ControlFlow::Continue>(<_1>) => <_1>
        let value_pat = self.gen_binding(value, span, MARK);
        let continue_pat = self.gen_variant(LangItem::ControlFlowContinue, value_pat, span, MARK);
        let value_read = self.gen_expr(ExprKind::Generated(value), span, MARK);
        let continue_arm = MatchArm {
            pat: continue_pat,
            guard: None,
            body: value_read,
            span,
            desugaring: Some(MARK),
        };

        // <lang ControlFlow::Break>(<_2>) => return <lang FromResidual::from_residual>(<_2>)
        let residual_pat = self.gen_binding(residual, question, MARK);
        let break_pat = self.gen_variant(LangItem::ControlFlowBreak, residual_pat, question, MARK);
        let residual_read = self.gen_expr(ExprKind::Generated(residual), question, MARK);
        let converted = self.lang_call(LangItem::FromResidual, residual_read, question, MARK);
        let early_return = self.gen_expr(ExprKind::Return(Some(converted)), question, MARK);
        let break_arm = MatchArm {
            pat: break_pat,
            guard: None,
            body: early_return,
            span: question,
            desugaring: Some(MARK),
        };

        let arms = self.list([continue_arm, break_arm]);
        self.gen_expr(
            ExprKind::Match {
                scrutinee: branch,
                arms,
            },
            span,
            MARK,
        )
    }

    /// Lowers `first |> stage1 |> .. |> stageN` to
    ///
    /// ```text
    /// {
    ///     let <_1> = first;
    ///     let <_2> = stage1;  // its `$` is <_1>
    ///     ..
    ///     stageN              // its `$` is <_N>
    /// }
    /// ```
    ///
    /// A bare stage, one with no `$`, is a callee: `f` becomes `f(<_n>)`.
    pub(super) fn pipe(
        &mut self,
        span: Span,
        first: ast::ExprId,
        stages: ast::List<ast::PipeStage>,
    ) -> ExprId {
        const MARK: Desugaring = Desugaring::Pipe;
        // `$` in the first operand names an outer pipe's value.
        let mut value = self.expr(first);
        // A stage may hold a block, so the `let`s go on the scratch stack.
        let stmts = self.hir.list_mark();
        let ast = self.ast;
        for &stage in ast.list(stages) {
            // let <_n> = value;
            let local = self.gen_local();
            self.hir.record_piped(local, value);
            let pat = self.gen_binding(local, span, MARK);
            let stmt = self.gen_stmt(
                StmtKind::Let {
                    pat,
                    ty: None,
                    init: Some(value),
                    otherwise: None,
                },
                span,
                MARK,
            );
            self.hir.list_push(stmt);
            self.topics.push(local);
            let rhs = self.expr(stage.rhs);
            self.topics.pop();
            value = if stage.bare {
                // f(<_n>)
                let arg = self.gen_expr(ExprKind::Generated(local), stage.span, MARK);
                let args = self.list([arg]);
                self.gen_expr(ExprKind::Call { callee: rhs, args }, stage.span, MARK)
            } else {
                rhs
            };
        }
        let stmts = self.hir.list_finish(stmts);
        self.gen_block(stmts, value, span, MARK)
    }

    /// Lowers `$` to the binding of the value piped into the innermost
    /// `|>` stage. The parser reports a `$` outside one.
    pub(super) fn topic(&mut self, span: Span) -> ExprId {
        let kind = match self.topics[self.outer_topics..].last() {
            Some(&local) => ExprKind::Generated(local),
            None => ExprKind::Error,
        };
        self.gen_expr(kind, span, Desugaring::Pipe)
    }

    /// A generated by-value binding `<_n>`.
    fn gen_binding(&mut self, local: GenLocal, span: Span, mark: Desugaring) -> PatId {
        self.gen_pat(
            PatKind::Binding {
                mode: BindingMode::Value,
                name: BindingName::Generated(local),
                sub: None,
            },
            span,
            mark,
        )
    }

    /// A generated pattern `<lang Variant>(inner)`.
    fn gen_variant(&mut self, item: LangItem, inner: PatId, span: Span, mark: Desugaring) -> PatId {
        let elems = self.list([inner]);
        self.gen_pat(
            PatKind::TupleStruct {
                path: PathRef::Lang(item),
                elems,
            },
            span,
            mark,
        )
    }

    /// True if the condition `id` has a `let`, alone or in a `&&` chain.
    fn has_let(&self, id: ast::ExprId) -> bool {
        match self.ast.expr(id).kind {
            A::Let { .. } => true,
            A::Binary { first, rest } => {
                let terms = self.ast.list(rest);
                // A run's operators share a level, so the first one tells.
                terms.first().is_some_and(|term| term.op == BinaryOp::And)
                    && (self.has_let(first) || terms.iter().any(|term| self.has_let(term.operand)))
            }
            _ => false,
        }
    }

    /// A generated call of a lang routine with one argument.
    fn lang_call(&mut self, item: LangItem, arg: ExprId, span: Span, mark: Desugaring) -> ExprId {
        let callee = self.gen_expr(ExprKind::Path(PathRef::Lang(item)), span, mark);
        let args = self.list([arg]);
        self.gen_expr(ExprKind::Call { callee, args }, span, mark)
    }

    /// A generated plain block `{ stmts tail }`.
    fn gen_block(
        &mut self,
        stmts: List<StmtId>,
        tail: ExprId,
        span: Span,
        mark: Desugaring,
    ) -> ExprId {
        self.gen_expr(
            ExprKind::Block {
                label: None,
                safety: Safety::Safe,
                stmts,
                tail: Some(tail),
            },
            span,
            mark,
        )
    }
}

/// Length of the `?` token.
const QUESTION_MARK_LEN: u32 = 1;

/// The `?` token of `expr?`: the last byte of its span, since the parser
/// ends a `Try` node at the `?`.
fn question_token(span: Span) -> Span {
    let start = span.end.saturating_sub(QUESTION_MARK_LEN).max(span.start);
    Span {
        start,
        end: span.end,
    }
}
