//! Generated nodes keep the span of the source they came from, and carry
//! their desugaring marker. User nodes keep their own span and no marker.

use cyallo_hir::hir::{BindingName, ExprKind, FieldName, PatKind, StmtKind};
use cyallo_hir::{Desugaring, LangItem, PathRef};
use cyallo_lexer::Span;

use crate::common::lowered_expr;

/// The span of the first occurrence of `part` in `text`.
fn span_of(text: &str, part: &str) -> Span {
    let start = text.find(part).expect("part is in the text");
    Span::new(start, start + part.len())
}

#[test]
fn for_loop_spans_follow_the_source() {
    let text = "'l: for (a, b) in pairs { f(a); }";
    let lowered = lowered_expr(text);
    let hir = &lowered.hir;
    let whole = span_of(text, text);
    let iter = span_of(text, "pairs");
    let pat = span_of(text, "(a, b)");
    let mark = Some(Desugaring::ForLoop);

    let root = hir.expr(lowered.root);
    assert_eq!((root.span, root.desugaring), (whole, mark));

    for expr in hir.exprs().iter().filter(|expr| expr.desugaring.is_some()) {
        assert_eq!(expr.desugaring, mark, "{expr:?}");
        let expected = match expr.kind {
            ExprKind::Loop { .. } | ExprKind::Block { .. } | ExprKind::Break { .. } => whole,
            ExprKind::Call { .. }
            | ExprKind::Path(PathRef::Lang(_))
            | ExprKind::Unary { .. }
            | ExprKind::Match { .. } => iter,
            ExprKind::Generated(local) if local.number() == 1 => iter,
            ExprKind::Generated(_) => pat,
            _ => panic!("unexpected generated node {expr:?}"),
        };
        assert_eq!(expr.span, expected, "{expr:?}");
    }

    for generated in hir.pats().iter().filter(|p| p.desugaring.is_some()) {
        assert_eq!(generated.desugaring, mark);
        let expected = match generated.kind {
            PatKind::Binding {
                name: BindingName::Generated(local),
                ..
            } if local.number() == 1 => iter,
            PatKind::Binding { .. } | PatKind::TupleStruct { .. } => pat,
            PatKind::Path(PathRef::Lang(LangItem::None)) => whole,
            _ => panic!("unexpected generated pattern {generated:?}"),
        };
        assert_eq!(generated.span, expected, "{generated:?}");
    }

    for stmt in hir.stmts() {
        match (stmt.desugaring, stmt.kind) {
            (None, _) => {}
            (Some(Desugaring::ForLoop), StmtKind::Let { pat: bound, .. }) => {
                // The user's pattern keeps its span and has no marker; the
                // `let` that binds it points at it.
                let expected = if hir.pat(bound).desugaring.is_none() {
                    assert_eq!(hir.pat(bound).span, pat);
                    pat
                } else {
                    iter
                };
                assert_eq!(stmt.span, expected);
            }
            _ => panic!("unexpected generated statement {stmt:?}"),
        }
    }

    let arms: Vec<_> = hir
        .arms()
        .iter()
        .map(|arm| (arm.span, arm.desugaring))
        .collect();
    assert_eq!(arms, [(pat, mark), (whole, mark)]);
}

#[test]
fn while_loop_spans_are_the_whole_loop() {
    let text = "while let Some(x) = it.next() { f(x); }";
    let lowered = lowered_expr(text);
    let hir = &lowered.hir;
    let whole = span_of(text, text);
    let generated: Vec<_> = hir
        .exprs()
        .iter()
        .filter(|expr| expr.desugaring.is_some())
        .collect();
    // loop, its block, the if, the else block and its break.
    assert_eq!(generated.len(), 5);
    for expr in generated {
        assert_eq!(expr.span, whole);
        assert_eq!(expr.desugaring, Some(Desugaring::WhileLet));
    }
    assert!(hir.pats().iter().all(|pat| pat.desugaring.is_none()));
}

#[test]
fn range_fields_point_at_their_operands() {
    let text = "first..=last";
    let lowered = lowered_expr(text);
    let hir = &lowered.hir;
    let root = hir.expr(lowered.root);
    assert_eq!(root.span, span_of(text, text));
    assert_eq!(root.desugaring, Some(Desugaring::RangeLiteral));
    let fields: Vec<_> = hir
        .field_inits()
        .iter()
        .map(|field| (field.name, field.span, field.desugaring))
        .collect();
    let mark = Some(Desugaring::RangeLiteral);
    assert_eq!(
        fields,
        [
            (
                FieldName::Lang(cyallo_hir::LangField::Start),
                span_of(text, "first"),
                mark
            ),
            (
                FieldName::Lang(cyallo_hir::LangField::Last),
                span_of(text, "last"),
                mark
            ),
        ]
    );
}

#[test]
fn user_nodes_keep_their_spans() {
    let text = "f(a, b + 1)";
    let lowered = lowered_expr(text);
    let spans: Vec<_> = lowered.hir.exprs().iter().map(|expr| expr.span).collect();
    let expected = ["f", "a", "b", "1", "b + 1", text].map(|part| span_of(text, part));
    assert_eq!(spans, expected);
    assert!(
        lowered
            .hir
            .exprs()
            .iter()
            .all(|expr| expr.desugaring.is_none())
    );
}

#[test]
fn question_mark_spans_split_at_the_token() {
    let text = "read(path)?";
    let lowered = lowered_expr(text);
    let hir = &lowered.hir;
    let whole = span_of(text, text);
    let token = span_of(text, "?");
    let mark = Some(Desugaring::QuestionMark);

    let root = hir.expr(lowered.root);
    assert_eq!((root.span, root.desugaring), (whole, mark));
    for expr in hir.exprs().iter().filter(|expr| expr.desugaring.is_some()) {
        assert_eq!(expr.desugaring, mark, "{expr:?}");
        let expected = match expr.kind {
            ExprKind::Match { .. } => whole,
            ExprKind::Return(_) => token,
            ExprKind::Generated(local) if local.number() == 1 => whole,
            ExprKind::Generated(_) => token,
            ExprKind::Path(PathRef::Lang(LangItem::TryBranch)) => whole,
            ExprKind::Path(PathRef::Lang(LangItem::FromResidual)) => token,
            ExprKind::Call { callee, .. } => hir.expr(callee).span,
            _ => panic!("unexpected generated node {expr:?}"),
        };
        assert_eq!(expr.span, expected, "{expr:?}");
    }
    for generated in hir.pats() {
        assert_eq!(generated.desugaring, mark);
        let expected = match generated.kind {
            PatKind::TupleStruct {
                path: PathRef::Lang(LangItem::ControlFlowContinue),
                ..
            } => whole,
            PatKind::Binding {
                name: BindingName::Generated(local),
                ..
            } if local.number() == 1 => whole,
            _ => token,
        };
        assert_eq!(generated.span, expected, "{generated:?}");
    }
    let arms: Vec<_> = hir
        .arms()
        .iter()
        .map(|arm| (arm.span, arm.desugaring))
        .collect();
    assert_eq!(arms, [(whole, mark), (token, mark)]);
}
