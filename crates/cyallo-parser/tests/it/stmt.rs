//! Blocks and statements (step 2): `let`, expression statements, `;`,
//! block-like statements, the tail, items and statement-level recovery.

use crate::common::{body, check_all, expr};

#[test]
fn let_statements() {
    check_all(
        body,
        &[
            ("let x;", "(block (let x))"),
            ("let x = 1;", "(block (let x = 1))"),
            ("let mut x: i32 = 1;", "(block (let (mut x) : i32 = 1))"),
            ("let (a, b) = pair;", "(block (let (tuple a b) = pair))"),
            ("let A | B = x;", "(block (let (| A B) = x))"),
            (
                "let Some(x) = opt else { return };",
                "(block (let (variant Some x) = opt else (block (return))))",
            ),
            (
                "let p: gc Point = gc .{ x: 1 };",
                "(block (let p : (gc Point) = (gc (.{} (x 1)))))",
            ),
            (
                "let s = Point{ x: 1 };",
                "(block (let s = (lit Point (x 1))))",
            ),
            (
                "let f = fn |x| x + 1;",
                "(block (let f = (fn (params x) (+ x 1))))",
            ),
        ],
    );
}

#[test]
fn expression_statements_and_the_tail() {
    check_all(
        body,
        &[
            ("", "(block)"),
            ("a", "(block a)"),
            ("a;", "(block (; a))"),
            ("a; b", "(block (; a) b)"),
            ("a; b;", "(block (; a) (; b))"),
            (";", "(block ;)"),
            ("a;;", "(block (; a) ;)"),
            ("x = 1; y += x; x", "(block (; (= x 1)) (; (+= y x)) x)"),
            ("let x = 1; x * 2", "(block (let x = 1) (* x 2))"),
            ("delete o.score;", "(block (; (delete (. o score))))"),
        ],
    );
}

#[test]
fn block_like_statements_need_no_semicolon() {
    check_all(
        body,
        &[
            ("if a { b } c", "(block (if a (block b)) c)"),
            ("if a { b }; c", "(block (; (if a (block b))) c)"),
            ("if a { b }", "(block (if a (block b)))"),
            ("loop { } x", "(block (loop (block)) x)"),
            (
                "while c { f(); } for x in xs { g(x); } h()",
                "(block (while c (block (; (call f)))) (for x xs (block (; (call g x)))) (call h))",
            ),
            ("match x { _ => 1 } y", "(block (match x (arm _ 1)) y)"),
            ("{ a } { b }", "(block (block a) (block b))"),
            (
                "unsafe { f() } g()",
                "(block (block unsafe (call f)) (call g))",
            ),
            (
                "'l: loop { break 'l; } x",
                "(block (loop 'l (block (; (break 'l)))) x)",
            ),
            // A statement that starts with a block-like expression ends after it.
            ("{ a } - 1", "(block (block a) (neg 1))"),
            ("if a { b } [c]", "(block (if a (block b)) (array c))"),
            ("{ a } (b)", "(block (block a) (paren b))"),
        ],
    );
}

#[test]
fn dot_and_question_continue_a_block_like_statement() {
    check_all(
        body,
        &[
            (
                "match x { _ => y }.len() + 1",
                "(block (+ (method (match x (arm _ y)) len) 1))",
            ),
            (
                "unsafe { f() }?;",
                "(block (; (? (block unsafe (call f)))))",
            ),
            (
                "if a { b } else { c }.to_string();",
                "(block (; (method (if a (block b) (block c)) to_string)))",
            ),
        ],
    );
}

#[test]
fn nested_blocks() {
    check_all(
        expr,
        &[
            (
                "{ let x = { let y = 1; y }; x }",
                "(block (let x = (block (let y = 1) y)) x)",
            ),
            (
                "fn |x| { let y = x; y }",
                "(fn (params x) (block (let y = x) y))",
            ),
            (
                "match x { A => { f(); } B => g() }",
                "(match x (arm A (block (; (call f)))) (arm B (call g)))",
            ),
        ],
    );
}

#[test]
fn let_conditions_are_still_expressions() {
    check_all(
        body,
        &[
            (
                "if let Some(x) = y { x }",
                "(block (if (let (variant Some x) y) (block x)))",
            ),
            (
                "while let Some(x) = it.next() { f(x); }",
                "(block (while (let (variant Some x) (method it next)) (block (; (call f x)))))",
            ),
        ],
    );
}

#[test]
fn let_else_rules() {
    check_all(
        body,
        &[
            (
                "let x = if a { b } else { c } else { return };",
                "(block (let x = (if a (block b) (block c)) else (block (return))))\nerror 30..34: the value of a `let .. else` cannot end with `}`; put it in parentheses\n  fix 8..8: \"(\"\n  fix 29..29: \")\"",
            ),
            (
                "let x = (if a { b } else { c }) else { return };",
                "(block (let x = (paren (if a (block b) (block c))) else (block (return))))",
            ),
            (
                "let true = a && b else { return };",
                "(block (let true = (&& a b) else (block (return))))\nerror 18..22: the value of a `let .. else` cannot be a `&&` or `||` expression; put it in parentheses\n  fix 11..11: \"(\"\n  fix 17..17: \")\"",
            ),
            (
                "let Some(x) = y else 1;",
                "(block (let (variant Some x) = y else (error)))\nerror 21..22: expected a block, found integer literal",
            ),
        ],
    );
}

#[test]
fn missing_semicolons_resynchronize() {
    check_all(
        body,
        &[
            (
                "a b; c",
                "(block a c)\nerror 2..3: expected `;`, found identifier",
            ),
            (
                "let x = 1 let y = 2; y",
                "(block (let x = 1) (let y = 2) y)\nerror 10..13: expected `;`, found `let`",
            ),
            (
                "f() g(h(1)) ; k",
                "(block (call f) k)\nerror 4..5: expected `;`, found identifier",
            ),
            (
                "let x = ; y",
                "(block (let x = (error)) y)\nerror 8..9: expected an expression, found `;`",
            ),
            (
                "a + ; b",
                "(block (; (+ a (error))) b)\nerror 4..5: expected an expression, found `;`",
            ),
            (
                "let x = 1 }",
                "(block (let x = 1))\nerror 10..11: expected `;`, found `}`",
            ),
        ],
    );
}

#[test]
fn unclosed_and_stray_delimiters() {
    check_all(
        expr,
        &[
            (
                "{ let x = 1;",
                "(block (let x = 1))\nerror 12..12: `{` is not closed: expected `}`\n  fix 12..12: \"}\"",
            ),
            (
                "{ a ) }",
                "(block a)\nerror 4..5: `{` is not closed: expected `}`\n  fix 3..3: \"}\"",
            ),
            (
                "f({ a; b )",
                "(call f (block (; a) b))\nerror 9..10: `{` is not closed: expected `}`\n  fix 8..8: \"}\"",
            ),
            (
                "unsafe x",
                "(error)\nerror 7..8: expected `{`, found identifier",
            ),
        ],
    );
}

#[test]
fn items_in_blocks() {
    check_all(
        body,
        &[
            (
                "fn f(x: i32) -> i32 { x } f(1)",
                "(block (fn f (params (: x i32)) -> i32 (block x)) (call f 1))",
            ),
            ("const N = 16; N", "(block (const N 16) N)"),
            (
                "#[test] proc p() { } x",
                "(block (#[test] proc p (params) (block)) x)",
            ),
            (
                "use a::b; impl T { fn f() {} } mod m; x",
                "(block (use a::b) (impl T (fn f (params) (block))) (mod m) x)",
            ),
            // `fn` and `proc` before `|` or `(` are expressions, not items.
            (
                "fn |x| x; fn(i32)",
                "(block (; (fn (params x) x)) (type (fn (params i32))))",
            ),
            (
                "a b fn f() {} c",
                "(block a (fn f (params) (block)) c)\nerror 2..3: expected `;`, found identifier",
            ),
        ],
    );
}
