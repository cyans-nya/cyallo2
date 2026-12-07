//! The desugarings: `for`, `while`, `while let`, range literals, `?` and `|>`.

use crate::common::{check_all, expr, expr_marked, file};

#[test]
fn for_loops() {
    check_all(
        expr,
        &[
            (
                "for x in xs { f(x); }",
                "(block (let (mut <_1>) = (call <lang IntoIterator::into_iter> xs)) \
                 (loop (block (let x = (match (call <lang Iterator::next> (&mut <_1>)) \
                 (arm (variant <lang Some> <_2>) <_2>) (arm <lang None> (break)))) \
                 (block (; (call f x))))))",
            ),
            (
                "'outer: for (a, b) in pairs { continue 'outer; }",
                "(block (let (mut <_1>) = (call <lang IntoIterator::into_iter> pairs)) \
                 (loop 'outer (block (let (tuple a b) = (match (call <lang Iterator::next> (&mut <_1>)) \
                 (arm (variant <lang Some> <_2>) <_2>) (arm <lang None> (break)))) \
                 (block (; (continue 'outer))))))",
            ),
        ],
    );
}

#[test]
fn for_loops_carry_markers() {
    check_all(
        expr_marked,
        &[(
            "for x in xs {}",
            "(block#for (let#for (mut#for <_1>) = (call#for <lang IntoIterator::into_iter>#for xs)) \
             (loop#for (block#for (let#for x = (match#for (call#for <lang Iterator::next>#for \
             (&mut#for <_1>#for)) (arm#for (variant#for <lang Some> <_2>#for) <_2>#for) \
             (arm#for <lang None>#for (break#for)))) (block))))",
        )],
    );
}

#[test]
fn nested_for_loops_get_distinct_bindings() {
    check_all(
        expr,
        &[(
            "for a in xs { for b in a {} }",
            "(block (let (mut <_1>) = (call <lang IntoIterator::into_iter> xs)) \
             (loop (block (let a = (match (call <lang Iterator::next> (&mut <_1>)) \
             (arm (variant <lang Some> <_2>) <_2>) (arm <lang None> (break)))) \
             (block (block (let (mut <_3>) = (call <lang IntoIterator::into_iter> a)) \
             (loop (block (let b = (match (call <lang Iterator::next> (&mut <_3>)) \
             (arm (variant <lang Some> <_4>) <_4>) (arm <lang None> (break)))) (block))))))))",
        )],
    );
}

#[test]
fn while_loops() {
    check_all(
        expr,
        &[
            (
                "while a < b { a += 1; }",
                "(loop (block (if (< a b) (block (; (+= a 1))) (block (break)))))",
            ),
            (
                "'l: while go { break 'l; }",
                "(loop 'l (block (if go (block (; (break 'l))) (block (break)))))",
            ),
            (
                "while let Some(x) = it.next() { f(x); }",
                "(loop (block (if (let (variant Some x) (method it next)) \
                 (block (; (call f x))) (block (break)))))",
            ),
            (
                "while let Some(x) = a && x > 0 {}",
                "(loop (block (if (&& (let (variant Some x) a) (> x 0)) (block) (block (break)))))",
            ),
        ],
    );
}

#[test]
fn while_markers_tell_let_apart() {
    check_all(
        expr_marked,
        &[
            (
                "while c {}",
                "(loop#while (block#while (if#while c (block) (block#while (break#while)))))",
            ),
            (
                "while let p = e {}",
                "(loop#while-let (block#while-let (if#while-let (let p e) (block) \
                 (block#while-let (break#while-let)))))",
            ),
            (
                "while a && let p = e {}",
                "(loop#while-let (block#while-let (if#while-let (&& a (let p e)) (block) \
                 (block#while-let (break#while-let)))))",
            ),
        ],
    );
}

#[test]
fn range_literals() {
    check_all(
        expr,
        &[
            ("a..b", "(lit <lang Range> (start a) (end b))"),
            ("a..=b", "(lit <lang RangeInclusive> (start a) (last b))"),
            ("a..", "(lit <lang RangeFrom> (start a))"),
            ("..b", "(lit <lang RangeTo> (end b))"),
            ("..=b", "(lit <lang RangeToInclusive> (last b))"),
            ("..", "(lit <lang RangeFull>)"),
            (
                "xs[1..n + 1]",
                "(index xs (lit <lang Range> (start 1) (end (+ n 1))))",
            ),
        ],
    );
}

#[test]
fn range_markers() {
    check_all(
        expr_marked,
        &[
            (
                "a..b",
                "(lit#range <lang Range> (start#range a) (end#range b))",
            ),
            ("..", "(lit#range <lang RangeFull>)"),
        ],
    );
}

#[test]
fn a_range_without_its_inclusive_end_is_an_error_node() {
    check_all(
        expr,
        &[("a..=", "(error)\nparse error 1..4: `..=` needs an end")],
    );
}

#[test]
fn range_patterns_are_not_range_literals() {
    check_all(
        expr,
        &[(
            "match n { 1..=9 => a, ..0 => b, _ => c }",
            "(match n (arm (..= 1 9) a) (arm (.. ~ 0) b) (arm _ c))",
        )],
    );
}

#[test]
fn desugarings_nest() {
    check_all(
        expr,
        &[
            (
                "for i in 0..n {}",
                "(block (let (mut <_1>) = (call <lang IntoIterator::into_iter> \
                 (lit <lang Range> (start 0) (end n)))) \
                 (loop (block (let i = (match (call <lang Iterator::next> (&mut <_1>)) \
                 (arm (variant <lang Some> <_2>) <_2>) (arm <lang None> (break)))) (block))))",
            ),
            (
                "while x { for y in z {} }",
                "(loop (block (if x (block (block (let (mut <_1>) = \
                 (call <lang IntoIterator::into_iter> z)) (loop (block (let y = \
                 (match (call <lang Iterator::next> (&mut <_1>)) (arm (variant <lang Some> <_2>) <_2>) \
                 (arm <lang None> (break)))) (block))))) (block (break)))))",
            ),
        ],
    );
}

#[test]
fn desugarings_inside_items() {
    check_all(
        file,
        &[
            (
                "fn f(n: u32) { while n > 0 {} }",
                "(file (fn f (params (: n u32)) (block (loop (block (if (> n 0) (block) \
                 (block (break))))))))",
            ),
            (
                "const R = 0..10; impl T { proc g(&self) { let s = ..; } }",
                "(file (const R (lit <lang Range> (start 0) (end 10))) \
                 (impl T (proc g (params &self) (block (let s = (lit <lang RangeFull>))))))",
            ),
            (
                "const L = trait { fn d(&self) { while a {} } };",
                "(file (const L (type (trait (fn d (params &self) (block (loop (block \
                 (if a (block) (block (break)))))))))))",
            ),
        ],
    );
}

/// The lowered tree of `OPERAND?`, with the generated bindings numbered
/// from `first`.
fn question(operand: &str, first: u32) -> String {
    let second = first + 1;
    format!(
        "(match (call <lang Try::branch> {operand}) \
         (arm (variant <lang ControlFlow::Continue> <_{first}>) <_{first}>) \
         (arm (variant <lang ControlFlow::Break> <_{second}>) \
         (return (call <lang FromResidual::from_residual> <_{second}>))))"
    )
}

#[test]
fn question_marks() {
    let chained = format!("(. {} y)", question("x", 1));
    check_all(
        expr,
        &[
            ("f()?", &question("(call f)", 1)),
            ("x?.y?", &question(&chained, 3)),
            (
                "proc [] || g()?",
                &format!("(proc (captures) (params) {})", question("(call g)", 1)),
            ),
        ],
    );
}

#[test]
fn question_mark_markers() {
    check_all(
        expr_marked,
        &[(
            "a?",
            "(match#question-mark (call#question-mark <lang Try::branch>#question-mark a) \
             (arm#question-mark (variant#question-mark <lang ControlFlow::Continue> <_1>#question-mark) \
             <_1>#question-mark) (arm#question-mark (variant#question-mark <lang ControlFlow::Break> \
             <_2>#question-mark) (return#question-mark (call#question-mark \
             <lang FromResidual::from_residual>#question-mark <_2>#question-mark))))",
        )],
    );
}

#[test]
fn if_let_and_let_chains_stay_as_they_are() {
    check_all(
        expr,
        &[
            (
                "if let Some(x) = y { x } else { z }",
                "(if (let (variant Some x) y) (block x) (block z))",
            ),
            (
                "if let A(a) = p && let B(b) = a && b > 0 { b }",
                "(if (chain (let (variant A a) p) (&& (let (variant B b) a)) (&& (> b 0))) (block b))",
            ),
        ],
    );
}

#[test]
fn pipes() {
    check_all(
        expr,
        &[
            ("x |> f($)", "(block (let <_1> = x) (call f <_1>))"),
            (
                "3 |> $ * 2 |> $ + 1",
                "(block (let <_1> = 3) (let <_2> = (* <_1> 2)) (+ <_2> 1))",
            ),
            ("x |> f", "(block (let <_1> = x) (call f <_1>))"),
            (
                "a |> ($ |> $ * 2)",
                "(block (let <_1> = a) (paren (block (let <_2> = <_1>) (* <_2> 2))))",
            ),
        ],
    );
}

#[test]
fn pipes_carry_markers() {
    check_all(
        expr_marked,
        &[(
            "x |> f",
            "(block#pipe (let#pipe <_1>#pipe = x) (call#pipe f <_1>#pipe))",
        )],
    );
}
