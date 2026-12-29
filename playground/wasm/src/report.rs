//! Builds the JSON report the playground shows.

use cyallo_highlight::class_of;
use cyallo_lexer::{Interner, LexError, Lexed, SourceBuffer, TokenKind, lex};
use cyallo_parser::{
    ParseError, ParseOptions, parse_block_body_with, parse_expr_with, parse_file_with,
    parse_pat_with, parse_type_with, print,
};

use cyallo_hir::{LowerError, lower_expr, lower_file};

use crate::hir_tree::HirConverter;
use crate::json::Json;
use crate::tree::{Converter, Node};

/// The tallest syntax tree the playground builds, far below the front
/// end's default. The page draws a tree with one nested component per
/// level, and opening about 170 levels at once overflowed the JavaScript
/// stack in testing. A tree on the page can be twice as deep as the syntax
/// tree, through HIR's desugarings and rows such as `BinaryTerm`.
pub const MAX_TREE_HEIGHT: u32 = 48;

/// What to parse the source as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Entry {
    /// Lex only.
    None,
    Expression,
    Type,
    Pattern,
    /// The inside of a block: statements and an optional tail.
    Statements,
    /// A whole file: items.
    File,
}

impl Entry {
    /// The entry for the number the page passes to `analyze`.
    pub fn from_code(code: u32) -> Self {
        match code {
            1 => Self::Expression,
            2 => Self::Type,
            3 => Self::Pattern,
            4 => Self::Statements,
            5 => Self::File,
            _ => Self::None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::None => "nothing",
            Self::Expression => "expression",
            Self::Type => "type",
            Self::Pattern => "pattern",
            Self::Statements => "statements",
            Self::File => "file",
        }
    }
}

/// The parse result in the generic shape: the tree, the parser's own text
/// dump, and its diagnostics.
struct ParseOutput {
    root: Node,
    text: String,
    diagnostics: Vec<ParseError>,
    /// The lowered HIR, for files, expressions and statements. Types and
    /// patterns are only lowered as parts of those.
    hir: Option<HirOutput>,
}

/// The HIR as a tree, and as text: plain, and with desugaring markers.
struct HirOutput {
    root: Node,
    text: String,
    marked: String,
    diagnostics: Vec<LowerError>,
}

/// Lowers one expression (an expression entry, or a block body) to HIR.
fn hir_expr(
    ast: &cyallo_parser::ast::Ast,
    root: cyallo_parser::ExprId,
    interner: &Interner,
    buffer: &SourceBuffer,
) -> HirOutput {
    let l = lower_expr(ast, root);
    HirOutput {
        root: HirConverter::new(&l.hir, interner, buffer.bytes()).expr(l.root),
        text: cyallo_hir::print::print_expr(&l.hir, l.root, interner, buffer),
        marked: cyallo_hir::print::print_expr_marked(&l.hir, l.root, interner, buffer),
        diagnostics: l.diagnostics,
    }
}

fn parse(
    entry: Entry,
    buffer: &SourceBuffer,
    lexed: &Lexed,
    interner: &Interner,
) -> Option<ParseOutput> {
    let options = ParseOptions {
        max_tree_height: MAX_TREE_HEIGHT,
    };
    match entry {
        Entry::None => None,
        Entry::Expression => {
            let p = parse_expr_with(buffer, lexed, options);
            let conv = Converter::new(&p.ast, interner, buffer.bytes());
            Some(ParseOutput {
                root: conv.expr(p.root),
                text: print::print_expr(&p.ast, p.root, interner, buffer),
                diagnostics: p.diagnostics,
                hir: Some(hir_expr(&p.ast, p.root, interner, buffer)),
            })
        }
        Entry::Type => {
            let p = parse_type_with(buffer, lexed, options);
            let conv = Converter::new(&p.ast, interner, buffer.bytes());
            Some(ParseOutput {
                root: conv.ty(p.root),
                text: print::print_type(&p.ast, p.root, interner, buffer),
                diagnostics: p.diagnostics,
                hir: None,
            })
        }
        Entry::File => {
            let p = parse_file_with(buffer, lexed, options);
            let conv = Converter::new(&p.ast, interner, buffer.bytes());
            Some(ParseOutput {
                root: conv.file(&p.root),
                text: print::print_file(&p.ast, p.root, interner, buffer),
                diagnostics: p.diagnostics,
                hir: {
                    let l = lower_file(&p.ast, p.root);
                    Some(HirOutput {
                        root: HirConverter::new(&l.hir, interner, buffer.bytes()).file(&l.root),
                        text: cyallo_hir::print::print_file(&l.hir, l.root, interner, buffer),
                        marked: cyallo_hir::print::print_file_marked(
                            &l.hir, l.root, interner, buffer,
                        ),
                        diagnostics: l.diagnostics,
                    })
                },
            })
        }
        Entry::Statements => {
            let p = parse_block_body_with(buffer, lexed, options);
            let conv = Converter::new(&p.ast, interner, buffer.bytes());
            Some(ParseOutput {
                root: conv.expr(p.root),
                text: print::print_expr(&p.ast, p.root, interner, buffer),
                diagnostics: p.diagnostics,
                hir: Some(hir_expr(&p.ast, p.root, interner, buffer)),
            })
        }
        Entry::Pattern => {
            let p = parse_pat_with(buffer, lexed, options);
            let conv = Converter::new(&p.ast, interner, buffer.bytes());
            Some(ParseOutput {
                root: conv.pat(p.root),
                text: print::print_pat(&p.ast, p.root, interner, buffer),
                diagnostics: p.diagnostics,
                hir: None,
            })
        }
    }
}

/// Lexes `source`, parses it as `entry`, and returns the report as JSON.
pub fn analyze(source: &[u8], entry: Entry) -> String {
    let mut j = Json::default();
    j.begin_object();
    j.field_num("sourceLen", source.len() as u64);
    match SourceBuffer::new(source.to_vec()) {
        Ok(buffer) => {
            let interner = Interner::new();
            let lexed = lex(&buffer, &interner);
            let parsed = parse(entry, &buffer, &lexed, &interner);
            j.key("tokens");
            write_tokens(&mut j, &lexed);
            j.key("diagnostics");
            j.begin_array();
            write_lex_diagnostics(&mut j, &lexed.diagnostics);
            if let Some(p) = &parsed {
                write_parse_diagnostics(&mut j, &p.diagnostics);
                if let Some(h) = &p.hir {
                    write_hir_diagnostics(&mut j, &h.diagnostics);
                }
            }
            j.end_array();
            j.key("ast");
            match &parsed {
                Some(p) => {
                    j.begin_object();
                    j.field_str("entry", entry.name());
                    j.key("root");
                    p.root.write(&mut j);
                    j.field_str("text", &p.text);
                    j.end_object();
                }
                None => j.null(),
            }
            j.key("hir");
            match parsed.as_ref().and_then(|p| p.hir.as_ref()) {
                Some(h) => {
                    j.begin_object();
                    j.key("root");
                    h.root.write(&mut j);
                    j.field_str("text", &h.text);
                    j.field_str("marked", &h.marked);
                    j.end_object();
                }
                None => j.null(),
            }
            if entry == Entry::File {
                crate::air::write_air(&mut j, source);
            } else {
                j.key("air");
                j.null();
                j.key("mir");
                j.null();
                j.key("bytecode");
                j.null();
            }
            j.key("error");
            j.null();
        }
        Err(error) => {
            j.key("tokens");
            j.begin_array();
            j.end_array();
            j.key("diagnostics");
            j.begin_array();
            j.end_array();
            j.key("ast");
            j.null();
            j.key("hir");
            j.null();
            j.key("air");
            j.null();
            j.key("mir");
            j.null();
            j.key("bytecode");
            j.null();
            j.field_str("error", &error.to_string());
        }
    }
    j.end_object();
    j.finish()
}

/// The variant name of a value's `Debug` output, such as `UnterminatedString`
/// for `UnterminatedString { span: .. }`.
fn variant_name(debug: &str) -> &str {
    let end = debug
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(debug.len());
    &debug[..end]
}

fn write_tokens(j: &mut Json, lexed: &Lexed) {
    let tokens = &lexed.tokens;
    let mut idents = tokens.idents.iter();
    j.begin_array();
    for i in 0..tokens.len() {
        let (Some(kind), Some(span)) = (tokens.kind(i), tokens.span(i)) else {
            continue;
        };
        j.begin_object();
        j.field_str("kind", &format!("{kind:?}"));
        j.field_num("start", u64::from(span.start));
        j.field_num("end", u64::from(span.end));
        j.key("class");
        match class_of(kind) {
            Some(class) => j.string(&format!("{class:?}")),
            None => j.null(),
        }
        j.key("trivia");
        j.bool(kind.is_trivia());
        j.key("symbol");
        // The k-th `Ident` token owns the k-th entry of `idents`.
        match (kind == TokenKind::Ident).then(|| idents.next()).flatten() {
            Some(symbol) => j.number(u64::from(symbol.0)),
            None => j.null(),
        }
        j.end_object();
    }
    j.end_array();
}

/// One diagnostic, from either stage.
struct Diag<'a> {
    stage: &'a str,
    /// A suggested replacement, written as `fix` (null if none).
    fix: Option<&'a cyallo_parser::error::Fix>,
    debug: String,
    message: String,
    start: u32,
    end: u32,
}

fn write_diagnostic(j: &mut Json, d: &Diag<'_>) {
    j.begin_object();
    j.field_str("stage", d.stage);
    j.field_str("code", variant_name(&d.debug));
    j.field_str("message", &d.message);
    j.field_num("start", u64::from(d.start));
    j.field_num("end", u64::from(d.end));
    j.key("fix");
    match d.fix {
        Some(fix) => {
            j.begin_array();
            for edit in &fix.edits {
                j.begin_object();
                j.field_num("start", u64::from(edit.span.start));
                j.field_num("end", u64::from(edit.span.end));
                j.field_str("text", &edit.text);
                j.end_object();
            }
            j.end_array();
        }
        None => j.null(),
    }
    j.end_object();
}

fn write_lex_diagnostics(j: &mut Json, diagnostics: &[LexError]) {
    for d in diagnostics {
        let span = d.span();
        let diag = Diag {
            stage: "lexer",
            fix: None,
            debug: format!("{d:?}"),
            message: d.to_string(),
            start: span.start,
            end: span.end,
        };
        write_diagnostic(j, &diag);
    }
}

fn write_parse_diagnostics(j: &mut Json, diagnostics: &[ParseError]) {
    for d in diagnostics {
        let span = d.span();
        let diag = Diag {
            stage: "parser",
            fix: d.fix(),
            debug: format!("{d:?}"),
            message: d.to_string(),
            start: span.start,
            end: span.end,
        };
        write_diagnostic(j, &diag);
    }
}

fn write_hir_diagnostics(j: &mut Json, diagnostics: &[LowerError]) {
    for d in diagnostics {
        let span = d.span();
        let diag = Diag {
            stage: "hir",
            fix: None,
            debug: format!("{d:?}"),
            message: d.to_string(),
            start: span.start,
            end: span.end,
        };
        write_diagnostic(j, &diag);
    }
}

#[cfg(test)]
mod tests {
    use super::{Entry, analyze, variant_name};

    /// A syntax error or a MIR one: earlier stages go on, bytecode doesn't.
    #[test]
    fn a_program_with_an_error_is_not_lowered() {
        for source in [
            "proc main() {} fn broken( {}",
            "proc main() { let x: i64; let y = x; }",
        ] {
            let out = analyze(source.as_bytes(), Entry::File);
            let bytecode = &out[out.find(r#""bytecode":"#).expect(&out)..];
            assert!(bytecode.contains("to fix first"), "{bytecode}");
            assert!(bytecode.contains(r#""functions":[]"#), "{bytecode}");
        }
    }

    #[test]
    fn variant_names() {
        assert_eq!(
            variant_name("UnterminatedString { span: x }"),
            "UnterminatedString"
        );
        assert_eq!(variant_name("Ident"), "Ident");
    }

    #[test]
    fn report_lists_tokens_and_diagnostics() {
        let out = analyze(b"let x = \"a", Entry::None);
        assert!(out.contains(r#""kind":"KwLet""#), "{out}");
        assert!(out.contains(r#""kind":"Ident""#), "{out}");
        assert!(out.contains(r#""code":"UnterminatedString""#), "{out}");
        assert!(out.contains(r#""kind":"Eof""#), "{out}");
        assert!(out.contains(r#""ast":null"#), "{out}");
    }

    #[test]
    fn report_has_a_tree_for_each_entry() {
        let expr = analyze(b"1 + f(x) as? i32", Entry::Expression);
        assert!(expr.contains(r#""type":"Binary""#), "{expr}");
        assert!(expr.contains(r#""op":"Add""#), "{expr}");
        assert!(expr.contains(r#""type":"Cast""#), "{expr}");
        let ty = analyze(b"gc dynamic { a?: i32, .. }", Entry::Type);
        assert!(ty.contains(r#""type":"PointerType""#), "{ty}");
        assert!(ty.contains(r#""optional":true"#), "{ty}");
        // In both trees of a file, the AST's and the HIR's.
        let ranged = analyze(b"const Id = u64 in 1..; fn f(x: Id) {}", Entry::File);
        assert_eq!(ranged.matches(r#""type":"RangedType""#).count(), 2, "{ranged}");
        assert!(ranged.contains(r#""field":"start""#), "{ranged}");
        assert!(!ranged.contains(r#""field":"end""#), "{ranged}");
        let pat = analyze(b"Some(x) | None", Entry::Pattern);
        assert!(pat.contains(r#""type":"OrPat""#), "{pat}");
        let body = analyze(b"let x = 1; x + 1", Entry::Statements);
        assert!(body.contains(r#""type":"LetStmt""#), "{body}");
        assert!(body.contains(r#""field":"tail""#), "{body}");
        let file = analyze(
            b"const S = enum { A, B: i32 };\npub proc main(const T: type, &self) { use a::{b, c as d}; }",
            Entry::File,
        );
        assert!(file.contains(r#""type":"EnumType""#), "{file}");
        assert!(file.contains(r#""type":"RoutineItem""#), "{file}");
        assert!(file.contains(r#""type":"UseGroup""#), "{file}");
        let hir = analyze(b"for x in 0..n { f(x)?; }", Entry::Statements);
        assert!(hir.contains("<lang IntoIterator::into_iter>"), "{hir}");
        assert!(hir.contains("<lang Try::branch>"), "{hir}");
        assert!(hir.contains(r#""marked":"#), "{hir}");
        assert!(hir.contains(r#""desugaring":"for""#), "{hir}");
        assert!(hir.contains(r#""lang":"Try::branch""#), "{hir}");
        assert!(hir.contains(r#""gen":1"#), "{hir}");
        let none = analyze(b"i32", Entry::Type);
        assert!(none.contains(r#""hir":null"#), "{none}");
        let qualified = analyze(b"fn f(x: <T as Iter>::Item, y: dyn Show + 'a) { match 0 { -1 => (), _ => () } }", Entry::File);
        assert!(qualified.contains(r#""type":"QualifiedType""#), "{qualified}");
        assert!(qualified.contains(r#""name":"Item""#), "{qualified}");
        assert!(qualified.contains(r#""type":"DynType""#), "{qualified}");
        assert!(qualified.contains(r#""lifetime":"'a""#), "{qualified}");
        assert!(qualified.contains(r#""field":"traits""#), "{qualified}");
        assert!(qualified.contains(r#""type":"LiteralPat""#), "{qualified}");
        assert!(qualified.contains(r#""negative":true"#), "{qualified}");
    }

    #[test]
    fn parser_diagnostics_are_reported() {
        let out = analyze(b"1 +", Entry::Expression);
        assert!(out.contains(r#""stage":"parser""#), "{out}");
    }

    /// The AIR report lists each item's signature and what each
    /// type-building call expands to.
    #[test]
    fn whole_files_get_signatures_and_expansions() {
        let report = analyze(
            b"fn Buf(const N: usize) -> type { record { bytes: [N]u8 } } proc save(b: Buf(16)) {}",
            Entry::File,
        );
        assert!(
            report.contains(r#""kind":"proc","text":"(Buf(16)) -> ()""#),
            "{report}"
        );
        assert!(
            report.contains(r#""call":"Buf(16)","result":"record { bytes: [16]u8 }""#),
            "{report}"
        );
    }

    /// A whole file gets an AIR report: resolved names and the lang items
    /// `core` binds.
    #[test]
    fn whole_files_get_an_air_report() {
        let report = analyze(
            b"fn f() {} proc main() { let x = 1; f(); x; y; }",
            Entry::File,
        );
        assert!(report.contains(r#""label":"fn f() -> ()""#), "{report}");
        assert!(
            report.contains(r#""label":"local variable: {integer}""#),
            "{report}"
        );
        assert!(
            report.contains(r#""message":"cannot find this name""#),
            "{report}"
        );
        assert!(report.contains(r#""item":"Iterator::next""#), "{report}");
        assert!(
            !report.contains(r#""target":null}]"#),
            "every lang item is bound: {report}"
        );
        let none = analyze(b"1 + 2", Entry::Expression);
        assert!(none.contains(r#""air":null"#), "{none}");
    }

    /// A whole file gets a MIR report: each body as text, and the problems
    /// moves and exhaustiveness checks find.
    #[test]
    fn whole_files_get_a_mir_report() {
        let report = analyze(
            b"fn abs(x: i64) -> i64 { if x < 0 { -x } else { x } }
              proc twice(o: Option(i32)) { let a = o; let b = o; }",
            Entry::File,
        );
        assert!(report.contains(r#""name":"abs""#), "{report}");
        assert!(report.contains("_2 = copy _1 < 0;"), "{report}");
        assert!(
            report.contains(r#""message":"`o` is used after it was moved""#),
            "{report}"
        );
        let none = analyze(b"1 + 2", Entry::Expression);
        assert!(none.contains(r#""mir":null"#), "{none}");
    }

    /// A whole file gets a bytecode report: each routine that lowers, as
    /// text, and why each other one doesn't yet.
    #[test]
    fn whole_files_get_a_bytecode_report() {
        let report = analyze(
            b"fn abs(x: i64) -> i64 { if x < 0 { -x } else { x } }
              fn first(o: Option(i32)) -> i32 { match o { Some(n) => n, None => 0 } }
              fn top[T: Ord](a: T, b: T) -> T { if a > b { a } else { b } }
              fn use_top(n: i64) -> i64 { top(n, 3) }
              fn listed(xs: [2]i32) -> i32 { xs[1] }
              fn sliced(xs: &[]i32) -> i32 { xs[xs.len() - 1] }
              fn texted(s: &utf8) -> &utf8 { &s[1..] }
              fn collected(s: rc string) -> rc string { s }",
            Entry::File,
        );
        assert!(report.contains("math.neg.i64"), "{report}");
        // An enum's tag is switched on; a generic routine runs per type.
        assert!(report.contains("br.case"), "{report}");
        assert!(report.contains(r#""name":"top[i64]""#), "{report}");
        // An array is indexed in the frame area, a slice by its length,
        // and text is cut on a character's boundary; an `rc` string
        // isn't lowered yet.
        assert!(report.contains("addr.elem.n"), "{report}");
        assert!(report.contains("addr.elem "), "{report}");
        assert!(report.contains("trap.char"), "{report}");
        assert!(
            report.contains("`collected` isn't lowered to bytecode yet"),
            "{report}"
        );
        let none = analyze(b"1 + 2", Entry::Expression);
        assert!(none.contains(r#""bytecode":null"#), "{none}");
    }

    #[test]
    fn a_program_with_type_errors_gets_no_mir_or_bytecode() {
        let report = analyze(
            b"proc main() { let res = max(1, 2); }
              fn max(a: i64, b: i32) -> i64 { if a > b { a } else { b as i64 } }",
            Entry::File,
        );
        assert!(report.contains(r#""bodies":[]"#), "{report}");
        assert!(report.contains(r#""functions":[]"#), "{report}");
        assert!(
            report.contains("not built: the program has an error to fix first"),
            "{report}"
        );
    }

    /// The playground's examples (`web/src/lib/examples`) parse and lower
    /// without a problem, except `recovery.ya`, which is broken on purpose.
    #[test]
    fn examples_parse_cleanly() {
        let examples: [(&str, &str); 19] = [
            (
                "primes",
                include_str!("../../web/src/lib/examples/primes.ya"),
            ),
            (
                "fizzbuzz",
                include_str!("../../web/src/lib/examples/fizzbuzz.ya"),
            ),
            (
                "fibonacci",
                include_str!("../../web/src/lib/examples/fibonacci.ya"),
            ),
            (
                "sorting",
                include_str!("../../web/src/lib/examples/sorting.ya"),
            ),
            (
                "shapes",
                include_str!("../../web/src/lib/examples/shapes.ya"),
            ),
            ("pipes", include_str!("../../web/src/lib/examples/pipes.ya")),
            (
                "building-types",
                include_str!("../../web/src/lib/examples/building-types.ya"),
            ),
            (
                "gc-churn",
                include_str!("../../web/src/lib/examples/gc-churn.ya"),
            ),
            (
                "gc-live-set",
                include_str!("../../web/src/lib/examples/gc-live-set.ya"),
            ),
            (
                "gc-weak",
                include_str!("../../web/src/lib/examples/gc-weak.ya"),
            ),
            (
                "gc-vec",
                include_str!("../../web/src/lib/examples/gc-vec.ya"),
            ),
            (
                "gc-out-of-memory",
                include_str!("../../web/src/lib/examples/gc-out-of-memory.ya"),
            ),
            ("tour", include_str!("../../web/src/lib/examples/tour.ya")),
            (
                "generics",
                include_str!("../../web/src/lib/examples/generics.ya"),
            ),
            (
                "worlds",
                include_str!("../../web/src/lib/examples/worlds.ya"),
            ),
            (
                "desugar",
                include_str!("../../web/src/lib/examples/desugar.ya"),
            ),
            (
                "memory",
                include_str!("../../web/src/lib/examples/memory.ya"),
            ),
            (
                "closures",
                include_str!("../../web/src/lib/examples/closures.ya"),
            ),
            (
                "patterns",
                include_str!("../../web/src/lib/examples/patterns.ya"),
            ),
        ];
        for (name, source) in examples {
            let report = analyze(source.as_bytes(), Entry::File);
            assert!(report.contains(r#""diagnostics":[]"#), "{name}: {report}");
        }
        let broken = analyze(
            include_str!("../../web/src/lib/examples/recovery.ya").as_bytes(),
            Entry::File,
        );
        assert!(!broken.contains(r#""diagnostics":[]"#));
    }

    #[test]
    fn a_tree_too_tall_for_the_page_is_cut_short() {
        let chain = format!("proc main() {{ a{}; }}", "?".repeat(1000));
        let report = analyze(chain.as_bytes(), Entry::File);
        assert!(report.contains("TreeTooTall"), "{report}");
    }
}
