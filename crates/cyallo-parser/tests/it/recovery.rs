//! Diagnostics and error recovery: the parser reports, leaves an `Error`
//! node and goes on.

use crate::common::{check_all, expr, file, pat, ty};

#[test]
fn comparisons_and_ranges_do_not_chain() {
    check_all(
        expr,
        &[
            (
                "a < b < c",
                "(< (< a b) c)\nerror 6..7: comparison operators cannot be chained; use parentheses",
            ),
            (
                "a == b != c",
                "(!= (== a b) c)\nerror 7..9: comparison operators cannot be chained; use parentheses",
            ),
            ("(a < b) < c", "(< (paren (< a b)) c)"),
            ("a < b && b < c", "(&& (< a b) (< b c))"),
            (
                "a..b..c",
                "(.. (.. a b) c)\nerror 4..6: range operators cannot be chained; use parentheses",
            ),
            ("a..=", "(..= a ~)\nerror 1..4: `..=` needs an end"),
        ],
    );
}

#[test]
fn missing_operands_become_error_nodes() {
    check_all(
        expr,
        &[
            (
                "",
                "(error)\nerror 0..0: expected an expression, found end of input",
            ),
            (
                "1 +",
                "(+ 1 (error))\nerror 3..3: expected an expression, found end of input",
            ),
            (
                "f(a, , b)",
                "(call f a (error) b)\nerror 5..6: expected an expression, found `,`",
            ),
            (
                "(1 + )",
                "(paren (+ 1 (error)))\nerror 5..6: expected an expression, found `)`",
            ),
            (
                "a.",
                "(error)\nerror 2..2: expected a field name or tuple index, found end of input",
            ),
            (
                "[1, 2",
                "(array 1 2)\nerror 5..5: `[` is not closed: expected `]`",
            ),
            (
                "f(a b)",
                "(call f a)\nerror 4..5: expected `)`, found identifier",
            ),
            ("a $ b", "a\nerror 2..3: unexpected input after the end"),
        ],
    );
}

#[test]
fn closures_say_what_they_capture() {
    check_all(
        expr,
        &[
            (
                "proc |x| x",
                "(proc (params x) x)\nerror 5..6: a `proc` closure needs a capture list, such as `[]`",
            ),
            (
                "fn [a] |x| x",
                "(fn (params x) x)\nerror 3..6: a `fn` closure captures by copy and takes no capture list",
            ),
            (
                "|x| x",
                "(error)\nerror 0..1: a closure must start with `fn` or `proc`",
            ),
            (
                "fn |x| -> i32 x",
                "(fn (params x) -> i32 x)\nerror 14..15: a closure with a return type needs a block body",
            ),
            (
                "proc [&&a] || a",
                "(proc (captures) (params) a)\nerror 6..8: expected a variable or `self` to capture, found `&&`",
            ),
            (
                "fn x",
                "(error)\nerror 3..4: expected closure parameters `|..|`, found identifier",
            ),
        ],
    );
}

#[test]
fn let_only_in_conditions() {
    check_all(
        expr,
        &[
            (
                "let x = 1",
                "(let x 1)\nerror 0..9: `let` is only allowed in an `if` or `while` condition",
            ),
            (
                "if (let x = y) { x }",
                "(if (paren (let x y)) (block x))\nerror 4..13: `let` is only allowed in an `if` or `while` condition",
            ),
            (
                "if a || let x = y { x }",
                "(if (|| a (let x y)) (block x))\nerror 8..17: `let` is only allowed in an `if` or `while` condition",
            ),
        ],
    );
}

#[test]
fn casts_need_parentheses_before_postfix() {
    check_all(
        expr,
        &[
            (
                "x as? i32?",
                "(? (as? x i32))\nerror 9..10: a cast must be put in parentheses before a postfix operator",
            ),
            ("(x as? i32)?", "(? (paren (as? x i32)))"),
        ],
    );
}

#[test]
fn match_recovers_per_arm() {
    check_all(
        expr,
        &[
            (
                "match x { 1 => a b, 2 => c }",
                "(match x (arm 1 a) (arm 2 c))\nerror 17..18: expected `,`, found identifier",
            ),
            (
                "match x { 1 a, 2 => c }",
                "(match x (arm 1 (error)) (arm 2 c))\nerror 12..13: expected `=>`, found identifier",
            ),
            (
                "match x { 1 => a",
                "(match x (arm 1 a))\nerror 16..16: `{` is not closed: expected `}`",
            ),
        ],
    );
}

#[test]
fn labels_need_a_loop_or_block() {
    check_all(
        expr,
        &[(
            "'a: x",
            "(error)\nerror 4..5: expected `loop`, `while`, `for` or a block, found identifier",
        )],
    );
}

#[test]
fn type_errors() {
    check_all(
        ty,
        &[
            (
                "weak T",
                "(error)\nerror 0..6: `weak` must be followed by `gc` or `rc`",
            ),
            (
                "pinned rc T",
                "(error)\nerror 0..11: `pinned` must be followed by `gc`",
            ),
            (
                "indirect T",
                "(error)\nerror 0..10: `indirect` must be followed by `gc`",
            ),
            (
                "record { a?: T }",
                "(record (a? T))\nerror 10..11: only `dynamic` fields can be optional, not `record` fields",
            ),
            (
                "object { a: T, .. }",
                "(object (a T) ..)\nerror 15..17: only `dynamic` can be open with `..`, not `object`",
            ),
            (
                "dynamic { .., a: T }",
                "(dynamic ..)\nerror 14..15: expected `}`, found identifier",
            ),
            (
                "(A, B",
                "(tuple A B)\nerror 5..5: `(` is not closed: expected `)`",
            ),
            (
                "&",
                "(& (error))\nerror 1..1: expected a type, found end of input",
            ),
            (
                "dyn 1",
                "(error)\nerror 4..5: expected an identifier, found integer literal",
            ),
            (
                "1",
                "(error)\nerror 0..1: expected a type, found integer literal",
            ),
        ],
    );
}

#[test]
fn pattern_errors() {
    check_all(
        pat,
        &[
            ("1..=", "(..= 1 ~)\nerror 1..4: `..=` needs an end"),
            (
                "ref 1",
                "(error)\nerror 4..5: expected an identifier, found integer literal",
            ),
            (
                "Point{ .., x }",
                "(struct Point ..)\nerror 11..12: expected `}`, found identifier",
            ),
            (
                "(a, b",
                "(tuple a b)\nerror 5..5: `(` is not closed: expected `)`",
            ),
            ("+", "(error)\nerror 0..1: expected a pattern, found `+`"),
        ],
    );
}

#[test]
fn lexer_errors_are_not_reported_twice() {
    check_all(
        expr,
        &[
            ("1 + \"open", "(+ 1 (error))"),
            ("f(\u{0})", "(call f (error))"),
        ],
    );
}

#[test]
fn deep_nesting_is_reported_not_overflowed() {
    let depth = 100_000;
    let text = format!("{}1{}", "(".repeat(depth), ")".repeat(depth));
    let printed = expr(&text);
    assert!(
        printed.contains("nesting is too deep"),
        "{}",
        &printed[printed.len() - 200..]
    );

    let text = format!("{}x", "-".repeat(depth));
    assert!(expr(&text).contains("nesting is too deep"));

    let text = format!("{}T", "&".repeat(depth));
    assert!(ty(&text).contains("nesting is too deep"));

    let text = format!("{}x{}", "Some(".repeat(depth), ")".repeat(depth));
    assert!(pat(&text).contains("nesting is too deep"));
}

#[test]
fn deep_nesting_of_mixed_forms_is_reported_not_overflowed() {
    let depth = 20_000;
    let openers = [
        "{ ",
        "fn || ",
        "proc [] |x: [T; ",
        "if a { ",
        "match a { _ => ",
        "x as [T; ",
        ".{ a: ",
        "f(gc delete &mut ",
        "'l: loop { break 'l ",
        "record { a: dynamic { b?: fn(",
        "{ let x = ",
        "{ a; unsafe { ",
        "{ let Some(x) = y else { ",
        "{ if a { } match b { _ => { ",
        "{ impl T { fn f() { ",
        "{ const X = trait { fn f() { ",
        "{ #[a] pub fn f(x: [T; ",
    ];
    for opener in openers {
        let text = opener.repeat(depth);
        let printed = expr(&text);
        assert!(printed.contains("nesting is too deep"), "{opener}");
    }
    let file_openers = [
        ("", "mod m { "),
        ("", "impl T { fn f() { "),
        ("use ", "a::{"),
        ("const X = ", "enum { A: trait { fn f() -> "),
    ];
    for (prefix, opener) in file_openers {
        let text = format!("{prefix}{}", opener.repeat(depth));
        let printed = file(&text);
        assert!(printed.contains("nesting is too deep"), "{opener}");
    }
}
