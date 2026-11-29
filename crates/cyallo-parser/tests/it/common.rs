//! Helpers shared by the parser tests.

use cyallo_lexer::{Interner, SourceBuffer, lex};
use cyallo_parser::print::{print_expr, print_file, print_pat, print_type};
use cyallo_parser::{Parsed, parse_block_body, parse_expr, parse_file, parse_pat, parse_type};

/// Builds a padded buffer, which cannot fail for test sizes.
pub fn buffer(bytes: &[u8]) -> SourceBuffer {
    SourceBuffer::new(bytes).expect("test input is small")
}

/// The printed tree, then one line per diagnostic: `error START..END: message`.
fn render<R: Copy>(
    text: &str,
    parse: impl FnOnce(&SourceBuffer, &cyallo_lexer::Lexed) -> Parsed<R>,
    print: impl FnOnce(&cyallo_parser::Ast, R, &Interner, &SourceBuffer) -> String,
) -> String {
    let source = buffer(text.as_bytes());
    let interner = Interner::new();
    let lexed = lex(&source, &interner);
    let parsed = parse(&source, &lexed);
    let mut out = print(&parsed.ast, parsed.root, &interner, &source);
    for error in &parsed.diagnostics {
        let span = error.span();
        out.push_str(&format!("\nerror {}..{}: {error}", span.start, span.end));
    }
    out
}

/// The expression `text`, printed with its diagnostics.
pub fn expr(text: &str) -> String {
    render(text, parse_expr, print_expr)
}

/// The file `text`, printed with its diagnostics.
pub fn file(text: &str) -> String {
    render(text, parse_file, print_file)
}

/// The block body `text` (no braces), printed with its diagnostics.
pub fn body(text: &str) -> String {
    render(text, parse_block_body, print_expr)
}

/// The type `text`, printed with its diagnostics.
pub fn ty(text: &str) -> String {
    render(text, parse_type, print_type)
}

/// The pattern `text`, printed with its diagnostics.
pub fn pat(text: &str) -> String {
    render(text, parse_pat, print_pat)
}

/// Checks each `(input, expected)` pair with `parse`, and reports every
/// mismatch at once.
pub fn check_all(parse: fn(&str) -> String, cases: &[(&str, &str)]) {
    let mut failures = String::new();
    for &(input, expected) in cases {
        let actual = parse(input);
        if actual != expected.trim() {
            failures.push_str(&format!(
                "\ninput:    {input}\nexpected: {}\nactual:   {actual}\n",
                expected.trim()
            ));
        }
    }
    assert!(failures.is_empty(), "{failures}");
}
