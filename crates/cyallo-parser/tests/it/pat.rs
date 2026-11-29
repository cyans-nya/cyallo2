//! Patterns.

use crate::common::{check_all, pat};

#[test]
fn bindings() {
    check_all(
        pat,
        &[
            ("x", "x"),
            ("mut x", "(mut x)"),
            ("ref x", "(ref x)"),
            ("ref mut x", "(ref-mut x)"),
            ("x @ Some(_)", "(@ x (variant Some _))"),
            ("ref x @ 1..=5", "(@ (ref x) (..= 1 5))"),
            ("_", "_"),
        ],
    );
}

#[test]
fn literals_and_ranges() {
    check_all(
        pat,
        &[
            ("1", "1"),
            ("-1", "-1"),
            ("\"s\"", "\"s\""),
            ("'c'", "'c'"),
            ("true", "true"),
            ("1..=5", "(..= 1 5)"),
            ("1..5", "(.. 1 5)"),
            ("1..", "(.. 1 ~)"),
            ("..=5", "(..= ~ 5)"),
            ("-5..=-1", "(..= -5 -1)"),
            ("'a'..='z'", "(..= 'a' 'z')"),
            ("A..=B", "(..= A B)"),
            ("i32::MIN..=0", "(..= i32::MIN 0)"),
        ],
    );
}

#[test]
fn paths_tuples_and_variants() {
    check_all(
        pat,
        &[
            ("Shape::Point", "Shape::Point"),
            ("()", "(tuple)"),
            ("(a)", "(paren a)"),
            ("(a,)", "(tuple a)"),
            ("(a, _, ..)", "(tuple a _ ..)"),
            ("(first, .., last)", "(tuple first .. last)"),
            ("Some(x)", "(variant Some x)"),
            ("Shape::Circle(r)", "(variant Shape::Circle r)"),
            ("Pair(a | b, c)", "(variant Pair (| a b) c)"),
        ],
    );
}

#[test]
fn struct_patterns() {
    check_all(
        pat,
        &[
            ("Point{ x, y }", "(struct Point x y)"),
            ("Point{ x: 0, y }", "(struct Point (x 0) y)"),
            ("Point{ x, .. }", "(struct Point x ..)"),
            (
                "Point{ ref x, mut y, ref mut z }",
                "(struct Point (ref x) (mut y) (ref-mut z))",
            ),
            (".{ field, .. }", "(.{} field ..)"),
            (".{ a: (b, c) }", "(.{} (a (tuple b c)))"),
            ("Point{}", "(struct Point)"),
        ],
    );
}

#[test]
fn or_patterns() {
    check_all(
        pat,
        &[
            ("A | B | C", "(| A B C)"),
            ("| A | B", "(| A B)"),
            ("Some(1 | 2)", "(variant Some (| 1 2))"),
        ],
    );
}
