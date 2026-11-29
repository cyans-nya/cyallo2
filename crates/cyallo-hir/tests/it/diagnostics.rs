//! The one diagnostic found while lowering: `break` with a value that
//! leaves a `for` loop.

use crate::common::{check_all, expr};

/// The lowered tree of `for x in xs { BODY }`, with `BODY` spliced in.
fn for_with(body: &str) -> String {
    format!(
        "(block (let (mut <_1>) = (call <lang IntoIterator::into_iter> xs)) \
         (loop (block (let x = (match (call <lang Iterator::next> (&mut <_1>)) \
         (arm (variant <lang Some> <_2>) <_2>) (arm <lang None> (break)))) {body})))"
    )
}

#[test]
fn break_with_a_value_in_a_for_loop() {
    let expected = format!(
        "{}\nerror 14..21: `break` with a value inside a `for` loop",
        for_with("(block (; (break 1)))")
    );
    check_all(expr, &[("for x in xs { break 1; }", &expected)]);
}

#[test]
fn break_with_a_value_through_blocks_and_ifs() {
    let expected = format!(
        "{}\nerror 23..30: `break` with a value inside a `for` loop",
        for_with("(block (if c (block (block (break 1)))))")
    );
    check_all(expr, &[("for x in xs { if c { { break 1 } } }", &expected)]);
}

#[test]
fn breaks_that_are_not_checked() {
    check_all(
        expr,
        &[
            // No value.
            ("for x in xs { break; }", &for_with("(block (; (break)))")),
            // An inner `loop` takes the `break`.
            (
                "for x in xs { loop { break 1; } }",
                &for_with("(block (loop (block (; (break 1)))))"),
            ),
            // So does an inner `while`, which is a `loop` too.
            (
                "for x in xs { while c { break 1; } }",
                &for_with("(block (loop (block (if c (block (; (break 1))) (block (break))))))"),
            ),
            // A closure body is a barrier.
            (
                "for x in xs { fn || { break 1 }; }",
                &for_with("(block (; (fn (params) (block (break 1)))))"),
            ),
            // A labeled `break` needs label resolution, which HIR does not do.
            (
                "'a: for x in xs { break 'a 1; }",
                "(block (let (mut <_1>) = (call <lang IntoIterator::into_iter> xs)) \
                 (loop 'a (block (let x = (match (call <lang Iterator::next> (&mut <_1>)) \
                 (arm (variant <lang Some> <_2>) <_2>) (arm <lang None> (break)))) \
                 (block (; (break 'a 1))))))",
            ),
        ],
    );
}

#[test]
fn the_iterated_value_is_outside_the_loop() {
    check_all(
        expr,
        &[(
            "loop { for x in break 1 {} }",
            "(loop (block (block (let (mut <_1>) = (call <lang IntoIterator::into_iter> (break 1))) \
             (loop (block (let x = (match (call <lang Iterator::next> (&mut <_1>)) \
             (arm (variant <lang Some> <_2>) <_2>) (arm <lang None> (break)))) (block))))))",
        )],
    );
}

#[test]
fn an_item_inside_a_for_body_is_a_barrier() {
    check_all(
        expr,
        &[(
            "for x in xs { const N = { break 1 }; }",
            &for_with("(block (const N (block (break 1))))"),
        )],
    );
}
