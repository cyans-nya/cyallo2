//! Everything that is not desugared is carried over one to one, so its HIR
//! print is the same as its AST print, less the parentheses.

use cyallo_hir::{lower_expr, lower_file, print};
use cyallo_lexer::{Interner, lex};
use cyallo_parser::{parse_block_body, parse_expr, parse_file};

use crate::common::{body, buffer, check_all};

/// The AST print and the HIR print of `text`, parsed as a file, a block
/// body and an expression.
pub fn both_prints(text: &str) -> [(String, String); 3] {
    let source = buffer(text.as_bytes());
    let interner = Interner::new();
    let lexed = lex(&source, &interner);

    let parsed = parse_file(&source, &lexed);
    let lowered = lower_file(&parsed.ast, parsed.root);
    let file = (
        cyallo_parser::print::print_file(&parsed.ast, parsed.root, &interner, &source),
        print::print_file(&lowered.hir, lowered.root, &interner, &source),
    );

    let parsed = parse_block_body(&source, &lexed);
    let lowered = lower_expr(&parsed.ast, parsed.root);
    let block = (
        cyallo_parser::print::print_expr(&parsed.ast, parsed.root, &interner, &source),
        print::print_expr(&lowered.hir, lowered.root, &interner, &source),
    );

    let parsed = parse_expr(&source, &lexed);
    let lowered = lower_expr(&parsed.ast, parsed.root);
    let expr = (
        cyallo_parser::print::print_expr(&parsed.ast, parsed.root, &interner, &source),
        print::print_expr(&lowered.hir, lowered.root, &interner, &source),
    );
    [file, block, expr]
}

/// An AST print with each `(paren x)` as `x`, since the HIR keeps no
/// parentheses. Brackets inside a text or character literal are left alone.
pub fn without_parens(printed: &str) -> String {
    const HEAD: &str = "(paren ";
    let mut out = String::with_capacity(printed.len());
    // For each open bracket, whether it was a `paren`, so its pair goes too.
    let mut open = Vec::new();
    let mut quote = None;
    let mut chars = printed.char_indices();
    while let Some((at, c)) = chars.next() {
        if let Some(end) = quote {
            out.push(c);
            if c == '\\' {
                out.extend(chars.next().map(|(_, escaped)| escaped));
            } else if c == end {
                quote = None;
            }
            continue;
        }
        match c {
            '(' if printed[at..].starts_with(HEAD) => {
                open.push(true);
                chars.nth(HEAD.len() - 2);
            }
            '(' => {
                open.push(false);
                out.push(c);
            }
            ')' => {
                if !open.pop().unwrap_or(false) {
                    out.push(c);
                }
            }
            _ => {
                // A `'` also starts a lifetime, which has no closing one.
                let rest = &printed[at + c.len_utf8()..];
                let char_literal =
                    c == '\'' && (rest.starts_with('\\') || rest.chars().nth(1) == Some('\''));
                if c == '"' || char_literal {
                    quote = Some(c);
                }
                out.push(c);
            }
        }
    }
    out
}

#[test]
fn only_parentheses_are_taken_out_of_a_print() {
    assert_eq!(without_parens("(paren (paren x))"), "x");
    assert_eq!(without_parens("(+ (paren (* a b)) 'a)"), "(+ (* a b) 'a)");
    assert_eq!(
        without_parens("(f \"(paren )\" ')' '\\'')"),
        "(f \"(paren )\" ')' '\\'')"
    );
}

/// Checks that every input prints the same before and after lowering.
fn check_same(inputs: &[&str]) {
    let mut failures = String::new();
    for input in inputs {
        for (ast, hir) in both_prints(input) {
            if without_parens(&ast) != hir {
                failures.push_str(&format!("\ninput: {input}\nast:   {ast}\nhir:   {hir}\n"));
            }
        }
    }
    assert!(failures.is_empty(), "{failures}");
}

#[test]
fn expressions() {
    check_same(&[
        "1 + 2 * 3",
        "-a.b(c)[d].0",
        "!x && (y || z)",
        "p.* = &mut q",
        "a += b",
        "a <<= 2",
        "x as i32",
        "x as? T",
        "gc .{ a: 1, b }",
        "rc Point{ x: 1, ..base }",
        "delete o.score",
        "[1, 2, 3]",
        "[0; 16]",
        "(a, b, (c,))",
        "_ = f()",
        "'c'",
        "\"text\"",
        "b'x'",
        "2.5e3",
        "true",
        "crate::a::b",
        "self.x",
        "Self::new()",
        "record { a: i32 }",
    ]);
}

#[test]
fn control_flow() {
    check_same(&[
        "if a { b } else if c { d } else { e }",
        "if let Some(x) = y { x }",
        "if let Some(x) = a && x > 0 { x }",
        "if a && let Some(x) = b && let Ok(y) = x { y } else if let None = c { 0 }",
        "match x { Some(y) if y > 0 => y, None | Other => 0, _ => 1 }",
        "loop { break 1; }",
        "'a: loop { continue 'a; }",
        "'b: { break 'b 2 }",
        "unsafe { f() }",
        "return x",
        "return",
    ]);
}

#[test]
fn closures() {
    check_same(&[
        "fn |x| x * factor",
        "fn |x: i32| -> i32 { x }",
        "proc [&log, buf, &mut c, weak self] |msg| { log.write(buf, msg); }",
        "proc [] || 1",
    ]);
}

#[test]
fn statements() {
    check_same(&[
        "let x = 1; let mut y: i32 = 2; let Some(z) = w else { return; }; ; f(); g()",
        "let (a, ref b, ref mut c, d @ Some(_)) = t;",
        "let Point{ x, y: (a, b), .. } = p;",
        "let .{ x, .. } = p;",
        "let [a, b] = c;",
        "const N = 1; N",
    ]);
}

#[test]
fn items() {
    check_same(&[
        "const N: usize = 1;",
        "const P = record { x: f64, y?: f64 };",
        "const D = dynamic { a?: i32, .. };",
        "const E = enum { A, B: i32, C: record { w: f64 } };",
        "const L = trait { proc info(&mut self, m: string); fn f(&self) -> i32 { 1 } };",
        "fn f(x: i32) -> i32 { x }",
        "fn List(const T: type) -> type { record { items: [16]T } }",
        "proc m(self: gc Self, a: &mut [u8], b: weak gc T, c: pinned gc T) {}",
        "proc n(f: fn(i32) -> i32, g: proc(), h: (A, B), d: &dyn Logger) {}",
        "const I = List(i32); const B = Buf(16); const C = Buf({ 1 });",
        "impl P { fn n(&self) {} }",
        "impl L for P { proc info(&mut self, m: string) {} }",
        "mod m; mod n { use a::b; }",
        "use a::{b, c as d, e::*, {f}};",
        "#[test] #[cyallo::runtime(block = true)] pub proc t() {}",
    ]);
}

#[test]
fn errors_stay_errors() {
    check_same(&["(", "fn", "let = ;", "a +", "use a::;", "const = 1;", "}"]);
}

#[test]
fn block_bodies_print_like_the_parser() {
    check_all(body, &[("a; b", "(block (; a) b)")]);
}

#[test]
fn generics_specialization_and_worlds() {
    check_same(&[
        "fn max[T: Ord](a: T, b: T) -> T { a }",
        "fn sum[I: IntoIterator[Item = i64]](xs: I) -> i64 { 0 }",
        "fn f[T, N: usize](const U: Eq + Hash) {}",
        "impl[T: Display] Display for List(T) {}",
        "max::[i64](1, 2)",
        "text.parse::[u32]()",
        "Vec::[a, b + 1]",
        "Params::{ foo: true, baz, ..old }",
        "f.[List(i32), 2](x)",
        "let d: &dyn A + B = x;",
        "const Iterator = trait { const Item: type; proc next(&mut self) -> Option(Self::Item); };",
        "#![tool(x)] proc main() {}",
        "const W = world { import std::io; import a::b as c; import std::fs { fn read(p: string) -> string; } include Base; export proc activate(); };",
    ]);
}
