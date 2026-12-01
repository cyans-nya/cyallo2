//! Expressions, lowered one to one except for the desugared kinds.

use cyallo_lexer::Span;
use cyallo_parser::ast::{self, ExprKind as A};

use super::{JumpScope, Lowerer};
use crate::error::LowerError;
use crate::hir::{
    BinaryTerm, Closure, ClosureParam, ExprId, ExprKind, FieldInit, FieldName, IfArm, Label, List,
    LiteralRest, MatchArm, PathRef,
};

impl Lowerer<'_> {
    /// Lowers the expression `id`.
    pub(crate) fn expr(&mut self, id: ast::ExprId) -> ExprId {
        let expr = *self.ast.expr(id);
        let span = expr.span;
        let kind = match expr.kind {
            A::Error => ExprKind::Error,
            A::Lit(kind) => ExprKind::Lit(kind),
            A::Path(path) => ExprKind::Path(PathRef::Written(self.path(path))),
            A::Underscore => ExprKind::Underscore,
            A::Paren(inner) => ExprKind::Paren(self.expr(inner)),
            A::Tuple(elems) => ExprKind::Tuple(self.exprs(elems)),
            A::Array(elems) => ExprKind::Array(self.exprs(elems)),
            A::Repeat { value, count } => ExprKind::Repeat {
                value: self.expr(value),
                count: self.expr(count),
            },
            A::AnonLiteral { fields, rest } => ExprKind::AnonLiteral {
                fields: self.field_inits(fields),
                rest: self.literal_rest(rest),
            },
            A::TypedLiteral { path, fields, rest } => ExprKind::TypedLiteral {
                path: PathRef::Written(self.path(path)),
                fields: self.field_inits(fields),
                rest: self.literal_rest(rest),
            },
            A::Unary { op, operand } => ExprKind::Unary {
                op,
                operand: self.expr(operand),
            },
            A::Alloc { kind, value } => ExprKind::Alloc {
                kind,
                value: self.expr(value),
            },
            A::Delete(place) => ExprKind::Delete(self.expr(place)),
            A::Binary { first, rest } => ExprKind::Binary {
                first: self.expr(first),
                rest: self.binary_terms(rest),
            },
            A::Assign { op, place, value } => ExprKind::Assign {
                op,
                place: self.expr(place),
                value: self.expr(value),
            },
            A::Cast { kind, value, ty } => ExprKind::Cast {
                kind,
                value: self.expr(value),
                ty: self.ty(ty),
            },
            A::Try(operand) => return self.question_mark(span, operand),
            A::Call { callee, args } => ExprKind::Call {
                callee: self.expr(callee),
                args: self.exprs(args),
            },
            A::MethodCall {
                receiver,
                method,
                generics,
                args,
            } => ExprKind::MethodCall {
                receiver: self.expr(receiver),
                method,
                generics: generics.map(|generics| self.const_args(generics)),
                args: self.exprs(args),
            },
            A::Instantiate { target, args } => ExprKind::Instantiate {
                target: self.expr(target),
                args: self.const_args(args),
            },
            A::ListInit {
                target,
                elements,
                count,
            } => ExprKind::ListInit {
                target: self.expr(target),
                elements: self.exprs(elements),
                count: count.map(|count| self.expr(count)),
            },
            A::ObjectInit {
                target,
                fields,
                rest,
            } => ExprKind::ObjectInit {
                target: self.expr(target),
                fields: self.field_inits(fields),
                rest: self.literal_rest(rest),
            },
            A::Specialize { base, args } => ExprKind::Specialize {
                base: self.expr(base),
                args: self.const_args(args),
            },
            A::Field { base, name } => ExprKind::Field {
                base: self.expr(base),
                name,
            },
            A::TupleIndex {
                base,
                index,
                index_span,
            } => ExprKind::TupleIndex {
                base: self.expr(base),
                index,
                index_span,
            },
            A::Index { base, index } => ExprKind::Index {
                base: self.expr(base),
                index: self.expr(index),
            },
            A::Range { kind, start, end } => return self.range(span, kind, start, end),
            A::Closure(closure) => {
                ExprKind::Closure(self.with_scope(JumpScope::Barrier, |l| l.closure(closure)))
            }
            A::If { arms, otherwise } => ExprKind::If {
                arms: self.if_arms(arms),
                otherwise: self.opt_expr(otherwise),
            },
            A::Let { pat, scrutinee } => ExprKind::Let {
                pat: self.pat(pat),
                scrutinee: self.expr(scrutinee),
            },
            A::Match { scrutinee, arms } => ExprKind::Match {
                scrutinee: self.expr(scrutinee),
                arms: self.arms(arms),
            },
            A::Block {
                label,
                safety,
                stmts,
                tail,
            } => ExprKind::Block {
                label,
                safety,
                stmts: self.stmts(stmts),
                tail: self.opt_expr(tail),
            },
            A::Loop { label, body } => ExprKind::Loop {
                label,
                body: self.with_scope(JumpScope::Loop, |l| l.expr(body)),
            },
            A::While { label, cond, body } => return self.while_loop(span, label, cond, body),
            A::For {
                label,
                pat,
                iter,
                body,
            } => return self.for_loop(span, label, pat, iter, body),
            A::Break { label, value } => {
                self.check_break(span, label, value);
                ExprKind::Break {
                    label,
                    value: self.opt_expr(value),
                }
            }
            A::Continue { label } => ExprKind::Continue { label },
            A::Return(value) => ExprKind::Return(self.opt_expr(value)),
            A::Type(ty) => ExprKind::Type(self.ty(ty)),
        };
        self.user_expr(kind, span)
    }

    /// Reports `break value` that leaves a `for` loop. Only an unlabeled
    /// `break` is checked: the loop a label names is found by label
    /// resolution, which is not done in HIR.
    fn check_break(&mut self, span: Span, label: Option<Label>, value: Option<ast::ExprId>) {
        if label.is_some() || value.is_none() {
            return;
        }
        if let Some(JumpScope::For { span: for_span }) = self.innermost_jump() {
            self.diagnostics.push(LowerError::BreakWithValueInFor {
                break_span: span,
                for_span,
            });
        }
    }

    /// Lowers the fields of a literal the user wrote. Shorthand fields stay
    /// shorthand.
    fn field_inits(&mut self, list: ast::List<ast::FieldInit>) -> List<FieldInit> {
        let ast = self.ast;
        let fields = ast
            .list(list)
            .iter()
            .map(|field| FieldInit {
                name: FieldName::Ident(field.name),
                value: self.opt_expr(field.value),
                span: field.span,
                desugaring: None,
            })
            .collect();
        self.list(fields)
    }

    /// Lowers a trailing `..` or `..base`.
    fn literal_rest(&mut self, rest: Option<ast::LiteralRest>) -> Option<LiteralRest> {
        rest.map(|rest| LiteralRest {
            base: self.opt_expr(rest.base),
            span: rest.span,
        })
    }

    /// Lowers a closure as written. Its captures are carried, not analysed.
    fn closure(&mut self, closure: ast::Closure) -> Closure {
        let ast = self.ast;
        let captures = closure
            .captures
            .map(|list| ast.list(list).to_vec())
            .map(|captures| self.list(captures));
        let params = ast
            .list(closure.params)
            .iter()
            .map(|param| ClosureParam {
                pat: self.pat(param.pat),
                ty: self.opt_ty(param.ty),
                span: param.span,
            })
            .collect();
        let params = self.list(params);
        Closure {
            kind: closure.kind,
            captures,
            params,
            ret: self.opt_ty(closure.ret),
            body: self.expr(closure.body),
        }
    }

    /// Lowers the arms of a `match` the user wrote.
    fn binary_terms(&mut self, list: ast::List<ast::BinaryTerm>) -> List<BinaryTerm> {
        let ast = self.ast;
        let terms = ast
            .list(list)
            .iter()
            .map(|term| BinaryTerm {
                op: term.op,
                operand: self.expr(term.operand),
                span: term.span,
            })
            .collect();
        self.list(terms)
    }

    fn if_arms(&mut self, list: ast::List<ast::IfArm>) -> List<IfArm> {
        let ast = self.ast;
        let arms = ast
            .list(list)
            .iter()
            .map(|arm| IfArm {
                cond: self.expr(arm.cond),
                then: self.expr(arm.then),
                span: arm.span,
            })
            .collect();
        self.list(arms)
    }

    fn arms(&mut self, list: ast::List<ast::MatchArm>) -> List<MatchArm> {
        let ast = self.ast;
        let arms = ast
            .list(list)
            .iter()
            .map(|arm| MatchArm {
                pat: self.pat(arm.pat),
                guard: self.opt_expr(arm.guard),
                body: self.expr(arm.body),
                span: arm.span,
                desugaring: None,
            })
            .collect();
        self.list(arms)
    }
}
