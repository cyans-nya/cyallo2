//! Blocks, `if`, `match`, loops, jumps and closures.

use crate::common::{check_all, expr};

#[test]
fn blocks_as_expressions() {
    check_all(
        expr,
        &[
            ("{}", "(block)"),
            ("{ a + 1 }", "(block (+ a 1))"),
            ("'a: { break 'a 1 }", "(block 'a (break 'a 1))"),
            ("{ a; b }", "(block (; a) b)"),
            ("unsafe { f() }", "(block unsafe (call f))"),
            ("x + unsafe { y }", "(+ x (block unsafe y))"),
            (
                "if a { b; c } else { d }",
                "(if a (block (; b) c) (block d))",
            ),
        ],
    );
}

#[test]
fn if_expressions() {
    check_all(
        expr,
        &[
            ("if a { b }", "(if a (block b))"),
            ("if a { b } else { c }", "(if a (block b) (block c))"),
            (
                "if a { b } else if c { d } else { e }",
                "(if a (block b) (if c (block d) (block e)))",
            ),
            (
                "if let Some(x) = y { x }",
                "(if (let (variant Some x) y) (block x))",
            ),
            (
                "if let Some(x) = a && x > 0 { x }",
                "(if (&& (let (variant Some x) a) (> x 0)) (block x))",
            ),
            (
                "if a && let b = c && d { e }",
                "(if (&& (&& a (let b c)) d) (block e))",
            ),
        ],
    );
}

#[test]
fn struct_literals_need_parentheses_in_conditions() {
    check_all(
        expr,
        &[
            ("if x == T { 1 }", "(if (== x T) (block 1))"),
            (
                "if x == (T{ a: 1 }) { 1 }",
                "(if (== x (paren (lit T (a 1)))) (block 1))",
            ),
            (
                "if x == .{ a: 1 } { 1 }",
                "(if (== x (.{} (a 1))) (block 1))",
            ),
            ("match p { _ => 1 }", "(match p (arm _ 1))"),
            ("for i in 0.. { i }", "(for i (.. 0 ~) (block i))"),
            (
                "while f(T{ a: 1 }) { 1 }",
                "(while (call f (lit T (a 1))) (block 1))",
            ),
        ],
    );
}

#[test]
fn match_expressions() {
    check_all(
        expr,
        &[
            ("match x {}", "(match x)"),
            (
                "match x { 1 | 2 => a, _ => b }",
                "(match x (arm (| 1 2) a) (arm _ b))",
            ),
            (
                "match x { Some(y) if y > 0 => y, None => 0, }",
                "(match x (arm (variant Some y) (if (> y 0)) y) (arm None 0))",
            ),
            (
                "match x { A => { 1 } B => 2 }",
                "(match x (arm A (block 1)) (arm B 2))",
            ),
            (
                "match s { Shape::Circle(r) => r, Shape::Rect(.{ w, h }) => w * h }",
                "(match s (arm (variant Shape::Circle r) r) (arm (variant Shape::Rect (.{} w h)) (* w h)))",
            ),
            ("match x { | A | B => 1 }", "(match x (arm (| A B) 1))"),
        ],
    );
}

#[test]
fn loops_and_labels() {
    check_all(
        expr,
        &[
            ("loop { 1 }", "(loop (block 1))"),
            ("while x < 10 { x }", "(while (< x 10) (block x))"),
            (
                "while let Some(x) = it.next() { x }",
                "(while (let (variant Some x) (method it next)) (block x))",
            ),
            (
                "for (a, b) in pairs { a }",
                "(for (tuple a b) pairs (block a))",
            ),
            (
                "'outer: loop { break 'outer }",
                "(loop 'outer (block (break 'outer)))",
            ),
            (
                "'l: while c { continue 'l }",
                "(while 'l c (block (continue 'l)))",
            ),
            ("'l: for x in xs { x }", "(for 'l x xs (block x))"),
        ],
    );
}

#[test]
fn jumps() {
    check_all(
        expr,
        &[
            ("break", "(break)"),
            ("break 1", "(break 1)"),
            ("break 'a 1 + 2", "(break 'a (+ 1 2))"),
            ("continue", "(continue)"),
            ("return", "(return)"),
            ("return a + b", "(return (+ a b))"),
            ("(return)", "(paren (return))"),
            ("[break, return]", "(array (break) (return))"),
        ],
    );
}

#[test]
fn fn_closures() {
    check_all(
        expr,
        &[
            ("fn |x| x * factor", "(fn (params x) (* x factor))"),
            ("fn || 0", "(fn (params) 0)"),
            ("fn |a, b: i32| a + b", "(fn (params a (: b i32)) (+ a b))"),
            ("fn |x| -> i32 { x }", "(fn (params x) -> i32 (block x))"),
            ("fn |(a, b)| a", "(fn (params (tuple a b)) a)"),
            (
                "xs.map(fn |x| x + 1)",
                "(method xs map (fn (params x) (+ x 1)))",
            ),
            ("a + fn |x| x", "(+ a (fn (params x) x))"),
        ],
    );
}

#[test]
fn proc_closures() {
    check_all(
        expr,
        &[
            ("proc [] || 0", "(proc (captures) (params) 0)"),
            (
                "proc [&log, buf] |msg| { log.write(buf, msg) }",
                "(proc (captures (& log) buf) (params msg) (block (method log write buf msg)))",
            ),
            (
                "proc [&a, &mut b, weak c, d] |x| x",
                "(proc (captures (& a) (&mut b) (weak c) d) (params x) x)",
            ),
            (
                "proc [weak self] |ev| { ev }",
                "(proc (captures (weak self)) (params ev) (block ev))",
            ),
            (
                "proc [self, &self] || self",
                "(proc (captures self (& self)) (params) self)",
            ),
        ],
    );
}
