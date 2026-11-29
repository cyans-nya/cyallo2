//! Helpers shared by the HIR tests.

use cyallo_hir::print::{print_expr, print_expr_marked, print_file};
use cyallo_hir::{ExprId, Hir, LowerError, Lowered, lower_expr, lower_file};
use cyallo_lexer::{Interner, Lexed, SourceBuffer, lex};
use cyallo_parser::{ParseError, Parsed, parse_block_body, parse_expr, parse_file};

/// Builds a padded buffer, which cannot fail for test sizes.
pub fn buffer(bytes: &[u8]) -> SourceBuffer {
    SourceBuffer::new(bytes).expect("test input is small")
}

/// Lexes, parses and lowers the expression `text`, without printing.
pub fn lowered_expr(text: &str) -> Lowered<ExprId> {
    let source = buffer(text.as_bytes());
    let interner = Interner::new();
    let lexed = lex(&source, &interner);
    let parsed = parse_expr(&source, &lexed);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    lower_expr(&parsed.ast, parsed.root)
}

/// One line per diagnostic: `parse error START..END: message` or
/// `error START..END: message`.
fn diagnostics(parse: &[ParseError], lower: &[LowerError]) -> String {
    let mut out = String::new();
    for error in parse {
        let span = error.span();
        out.push_str(&format!(
            "\nparse error {}..{}: {error}",
            span.start, span.end
        ));
    }
    for error in lower {
        let span = error.span();
        out.push_str(&format!("\nerror {}..{}: {error}", span.start, span.end));
    }
    out
}

/// Parses `text` with `parse`, lowers it, and prints the HIR expression
/// with every diagnostic.
fn render_expr(
    text: &str,
    parse: fn(&SourceBuffer, &Lexed) -> Parsed<cyallo_parser::ExprId>,
    print: fn(&Hir, ExprId, &Interner, &SourceBuffer) -> String,
) -> String {
    let source = buffer(text.as_bytes());
    let interner = Interner::new();
    let lexed = lex(&source, &interner);
    let parsed = parse(&source, &lexed);
    let lowered = lower_expr(&parsed.ast, parsed.root);
    let mut out = print(&lowered.hir, lowered.root, &interner, &source);
    out.push_str(&diagnostics(&parsed.diagnostics, &lowered.diagnostics));
    out
}

/// The expression `text`, lowered and printed with its diagnostics.
pub fn expr(text: &str) -> String {
    render_expr(text, parse_expr, print_expr)
}

/// The expression `text`, lowered and printed with markers.
pub fn expr_marked(text: &str) -> String {
    render_expr(text, parse_expr, print_expr_marked)
}

/// The block body `text` (no braces), lowered and printed.
pub fn body(text: &str) -> String {
    render_expr(text, parse_block_body, print_expr)
}

/// The file `text`, lowered and printed with its diagnostics.
pub fn file(text: &str) -> String {
    let source = buffer(text.as_bytes());
    let interner = Interner::new();
    let lexed = lex(&source, &interner);
    let parsed = parse_file(&source, &lexed);
    let lowered = lower_file(&parsed.ast, parsed.root);
    let mut out = print_file(&lowered.hir, lowered.root, &interner, &source);
    out.push_str(&diagnostics(&parsed.diagnostics, &lowered.diagnostics));
    out
}

/// Checks each `(input, expected)` pair with `render`, and reports every
/// mismatch at once.
pub fn check_all(render: fn(&str) -> String, cases: &[(&str, &str)]) {
    let mut failures = String::new();
    for &(input, expected) in cases {
        let actual = render(input);
        if actual != expected.trim() {
            failures.push_str(&format!(
                "\ninput:    {input}\nexpected: {}\nactual:   {actual}\n",
                expected.trim()
            ));
        }
    }
    assert!(failures.is_empty(), "{failures}");
}
