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
        for edit in error.fix().iter().flat_map(|fix| &fix.edits) {
            let (start, end) = (edit.span.start, edit.span.end);
            out.push_str(&format!("\n  fix {start}..{end}: {:?}", edit.text));
        }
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

/// `text` with every suggested fix applied, as an editor would: all edits
/// of all errors, from the last to the first.
fn fixed<R>(
    text: &str,
    parse: impl FnOnce(&SourceBuffer, &cyallo_lexer::Lexed) -> Parsed<R>,
) -> String {
    let source = buffer(text.as_bytes());
    let interner = Interner::new();
    let lexed = lex(&source, &interner);
    let parsed = parse(&source, &lexed);
    let mut edits: Vec<_> = parsed
        .diagnostics
        .iter()
        .filter_map(|error| error.fix())
        .flat_map(|fix| fix.edits.iter().cloned())
        .collect();
    edits.sort_by_key(|edit| std::cmp::Reverse((edit.span.start, edit.span.end)));
    let mut out = text.to_owned();
    for edit in edits {
        out.replace_range(edit.span.start as usize..edit.span.end as usize, &edit.text);
    }
    out
}

/// The file `text` with every suggested fix applied.
pub fn fixed_file(text: &str) -> String {
    fixed(text, parse_file)
}

/// The expression `text` with every suggested fix applied.
pub fn fixed_expr(text: &str) -> String {
    fixed(text, parse_expr)
}

/// The type `text` with every suggested fix applied.
pub fn fixed_ty(text: &str) -> String {
    fixed(text, parse_type)
}

/// A printed tree with its `fix` lines left out.
pub fn without_fixes(printed: &str) -> String {
    printed
        .lines()
        .filter(|line| !line.starts_with("  fix "))
        .collect::<Vec<_>>()
        .join("\n")
}
