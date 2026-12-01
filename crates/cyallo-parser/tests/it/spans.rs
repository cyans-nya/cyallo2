//! Node spans and the `Ast` accessors.

use cyallo_lexer::{Interner, Span, lex};
use cyallo_parser::ast::{ExprKind, LitKind};
use cyallo_parser::parse_expr;

use crate::common::buffer;

/// The span `start..end`.
fn span(start: u32, end: u32) -> Span {
    Span { start, end }
}

#[test]
fn nodes_span_their_tokens_without_surrounding_trivia() {
    let text = "  a + /* c */ f(b, 1)  ";
    let source = buffer(text.as_bytes());
    let interner = Interner::new();
    let lexed = lex(&source, &interner);
    let parsed = parse_expr(&source, &lexed);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);

    let root = parsed.ast.expr(parsed.root);
    assert_eq!(root.span, span(2, 21));
    let ExprKind::Binary { first, rest } = root.kind else {
        panic!("not a binary expression: {root:?}");
    };
    let [term] = parsed.ast.list(rest) else {
        panic!("not one operator");
    };
    let (lhs, rhs) = (first, term.operand);
    assert_eq!(term.span, span(4, 21));
    assert_eq!(parsed.ast.expr(lhs).span, span(2, 3));
    assert_eq!(parsed.ast.expr(rhs).span, span(14, 21));

    let ExprKind::Call { args, .. } = parsed.ast.expr(rhs).kind else {
        panic!("not a call");
    };
    let args = parsed.ast.list(args);
    assert_eq!(args.len(), 2);
    let last = parsed.ast.expr(args[1]);
    assert_eq!(last.kind, ExprKind::Lit(LitKind::Int));
    assert_eq!(last.span, span(19, 20));
}

#[test]
fn identifiers_are_interned_symbols() {
    let source = buffer(b"name.name");
    let interner = Interner::new();
    let lexed = lex(&source, &interner);
    let parsed = parse_expr(&source, &lexed);
    let ExprKind::Field { base, name } = parsed.ast.expr(parsed.root).kind else {
        panic!("not a field");
    };
    let ExprKind::Path(path) = parsed.ast.expr(base).kind else {
        panic!("not a path");
    };
    let [segment] = parsed.ast.list(path.segments) else {
        panic!("not one segment");
    };
    assert_eq!(
        segment.name,
        cyallo_parser::ast::SegmentName::Ident(name.name)
    );
    assert_eq!(interner.resolve(name.name).as_deref(), Some("name"));
}

#[test]
fn ids_from_another_ast_read_as_errors() {
    let interner = Interner::new();
    let big_source = buffer(b"a + b + c");
    let big = parse_expr(&big_source, &lex(&big_source, &interner));
    let small_source = buffer(b"a");
    let small = parse_expr(&small_source, &lex(&small_source, &interner));
    assert_eq!(small.ast.expr(big.root).kind, ExprKind::Error);
}
