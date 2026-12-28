//! Operators, literals, paths, postfix forms and precedence.

use crate::common::{check_all, expr};

#[test]
fn literals_and_paths() {
    check_all(
        expr,
        &[
            ("1", "1"),
            ("1.5e3", "1.5e3"),
            ("\"s\\n\"", "\"s\\n\""),
            ("b'x'", "b'x'"),
            ("true", "true"),
            ("a", "a"),
            ("a::b::c", "a::b::c"),
            ("crate::a", "crate::a"),
            ("self::a", "self::a"),
            ("super::super::a", "super::super::a"),
            ("Self::new", "Self::new"),
            ("std::gc::pin", "std::gc::pin"),
            ("std::unsafe::f", "std::unsafe::f"),
            ("self", "self"),
            ("_", "_"),
        ],
    );
}

#[test]
fn precedence_follows_rust() {
    check_all(
        expr,
        &[
            ("1 + 2 * 3", "(+ 1 (* 2 3))"),
            ("1 * 2 + 3", "(+ (* 1 2) 3)"),
            ("a - b - c", "(chain a (- b) (- c))"),
            ("a << b + c", "(<< a (+ b c))"),
            ("a & b ^ c | d", "(| (^ (& a b) c) d)"),
            ("a == b && c != d || e", "(|| (&& (== a b) (!= c d)) e)"),
            ("a || b && c", "(|| a (&& b c))"),
            ("a < b + 1", "(< a (+ b 1))"),
            ("-a * b", "(* (neg a) b)"),
            ("!a.b", "(! (. a b))"),
            ("a?.*", "(deref (? a))"),
            ("&a", "(& a)"),
            ("&mut a", "(&mut a)"),
            ("&&a", "(& (& a))"),
            ("&&mut a", "(& (&mut a))"),
            ("-x as u32", "(as (neg x) u32)"),
            ("a as u8 + 1", "(+ (as a u8) 1)"),
            ("a * b as f64", "(* a (as b f64))"),
        ],
    );
}

#[test]
fn dereference_is_postfix() {
    check_all(
        expr,
        &[
            ("a.*", "(deref a)"),
            ("a.*.*", "(deref (deref a))"),
            ("a.*.b", "(. (deref a) b)"),
            ("a.b.*", "(deref (. a b))"),
            ("a.*?", "(? (deref a))"),
            ("&mut a.*", "(&mut (deref a))"),
            ("-a.* * b", "(* (neg (deref a)) b)"),
            ("a.**b", "(* (deref a) b)"),
            ("a.*=1", "(= (deref a) 1)"),
            ("a.* += 1", "(+= (deref a) 1)"),
            ("a.**=2", "(*= (deref a) 2)"),
        ],
    );
}

#[test]
fn assignment_is_right_to_left() {
    check_all(
        expr,
        &[
            ("a = b = c", "(= a (= b c))"),
            ("a += 1", "(+= a 1)"),
            ("a <<= b | c", "(<<= a (| b c))"),
            ("a = b..c", "(= a (.. b c))"),
            ("a.b = c + 1", "(= (. a b) (+ c 1))"),
        ],
    );
}

#[test]
fn casts() {
    check_all(
        expr,
        &[
            ("x as i32", "(as x i32)"),
            ("v as? gc Point", "(as? v (gc Point))"),
            (
                "o as? gc dynamic { name: string }",
                "(as? o (gc (dynamic (name string))))",
            ),
            ("v.foobar as? i32", "(as? (. v foobar) i32)"),
            ("a as? T as U", "(as (as? a T) U)"),
            ("x as i32 < y", "(< (as x i32) y)"),
        ],
    );
}

#[test]
fn postfix_forms() {
    check_all(
        expr,
        &[
            ("f()", "(call f)"),
            ("f(a, b,)", "(call f a b)"),
            ("a.b.c", "(. (. a b) c)"),
            ("a.m(1)", "(method a m 1)"),
            ("a.0", "(. a 0)"),
            ("a.0.1", "(. (. a 0) 1)"),
            ("a[i][j]", "(index (index a i) j)"),
            ("f(x)?.y", "(. (? (call f x)) y)"),
            ("std::gc::pin(x)", "(call std::gc::pin x)"),
            ("List(i32)", "(call List i32)"),
        ],
    );
}

#[test]
fn ranges() {
    check_all(
        expr,
        &[
            ("a..b", "(.. a b)"),
            ("a..=b", "(..= a b)"),
            ("a..", "(.. a ~)"),
            ("..b", "(.. ~ b)"),
            ("..=b", "(..= ~ b)"),
            ("..", "(.. ~ ~)"),
            ("a + 1..b * 2", "(.. (+ a 1) (* b 2))"),
            ("a..b || c", "(.. a (|| b c))"),
            ("(a..)", "(paren (.. a ~))"),
            ("f(..)", "(call f (.. ~ ~))"),
        ],
    );
}

#[test]
fn aggregates() {
    check_all(
        expr,
        &[
            ("()", "(tuple)"),
            ("(a)", "(paren a)"),
            ("(a,)", "(tuple a)"),
            ("(a, b)", "(tuple a b)"),
            ("[]", "(array)"),
            ("[1, 2, 3]", "(array 1 2 3)"),
            ("[0; 16]", "(repeat 0 16)"),
        ],
    );
}

#[test]
fn zig_style_literals() {
    check_all(
        expr,
        &[
            (".{}", "(.{})"),
            (".{ hello: 42 }", "(.{} (hello 42))"),
            (".{ a: 1, b, }", "(.{} (a 1) (b))"),
            (".{ a: 1, .. }", "(.{} (a 1) ..)"),
            (".{ a: 1, ..base }", "(.{} (a 1) (.. base))"),
            ("Point{ x: 1.0, y: 2.0 }", "(lit Point (x 1.0) (y 2.0))"),
            ("a::Point{ x }", "(lit a::Point (x))"),
            ("gc .{ name: \"Ada\" }", "(gc (.{} (name \"Ada\")))"),
            ("rc .{ a: 1 }", "(rc (.{} (a 1)))"),
            ("gc Point{ x: 1 }", "(gc (lit Point (x 1)))"),
        ],
    );
}

#[test]
fn allocation_binds_like_a_prefix_operator() {
    check_all(expr, &[("gc a + b", "(+ (gc a) b)")]);
}

/// `delete` takes a field path, so what follows applies to the delete
/// (S13).
#[test]
fn delete_takes_a_field_path() {
    check_all(
        expr,
        &[
            ("delete o.score", "(delete (. o score))"),
            ("delete o.score?", "(? (delete (. o score)))"),
            ("delete a.b.c + 1", "(+ (delete (. (. a b) c)) 1)"),
            ("delete self.weak", "(delete (. self weak))"),
            (
                "delete x",
                "(delete x)\nerror 7..8: `delete` takes a field: write `delete value.field`",
            ),
            // Only a path can start the field path; the rest is read after it.
            (
                "delete f().x",
                "(. (call (delete f)) x)\nerror 7..8: `delete` takes a field: write `delete value.field`",
            ),
        ],
    );
}

#[test]
fn types_in_expression_position() {
    check_all(
        expr,
        &[
            (
                "record { len: usize, items: [16]T }",
                "(type (record (len usize) (items (array T 16))))",
            ),
            ("dynamic { a?: T, .. }", "(type (dynamic (a? T) ..))"),
            ("weak gc T", "(type (weak-gc T))"),
            ("fn(i32) -> i32", "(type (fn (params i32) -> i32))"),
            ("dyn Logger", "(type (dyn Logger))"),
            // A lifetime after `&` makes it a reference type (S38); without
            // one, `&T` is a reference, which AIR reads as a type when `T`
            // is one.
            ("&'a T", "(type (& 'a T))"),
            ("&'a mut [N]T", "(type (&mut 'a (array T N)))"),
            ("&T", "(& T)"),
        ],
    );
}

/// At `[` where an expression starts, the brackets are an array or slice
/// type if a type follows them (S37); otherwise an array literal.
#[test]
fn array_types_in_expression_position() {
    check_all(
        expr,
        &[
            ("List([4]u8)", "(call List (type (array u8 4)))"),
            ("List([1, 2])", "(call List (array 1 2))"),
            ("[3][4]f32", "(type (array (array f32 4) 3))"),
            ("[a][b]", "(index (array a) b)"),
            // `(` after the brackets is a call.
            ("[f](x)", "(call (array f) x)"),
            // `&` after them starts a type, never a bitwise and.
            ("[N]&u8", "(type (array (& u8) N))"),
            ("[]u8", "(type (slice u8))"),
            ("[0; 16]", "(repeat 0 16)"),
        ],
    );
}

#[test]
fn pipes_chain_left_to_right() {
    check_all(
        expr,
        &[
            ("x |> f($)", "(|> x (call f $))"),
            ("a |> $ + 1 |> f($)", "(|> a (+ $ 1) (call f $))"),
            ("x = a |> f($)", "(= x (|> a (call f $)))"),
            ("0..n |> f($)", "(|> (.. 0 n) (call f $))"),
            ("a |> ($ |> $ * 2)", "(|> a (paren (|> $ (* $ 2))))"),
            ("a |> b |> c", "(|> a (bare b) (bare c))"),
        ],
    );
}

#[test]
fn pipes_take_bare_callees() {
    check_all(
        expr,
        &[
            ("x |> f", "(|> x (bare f))"),
            ("x |> a::f", "(|> x (bare a::f))"),
            ("x |> f.[i32]", "(|> x (bare (.[] f i32)))"),
            ("x |> fn |v| v", "(|> x (bare (fn (params v) v)))"),
            ("x |> (f)", "(|> x (bare (paren f)))"),
        ],
    );
}

#[test]
fn topics_need_a_pipe() {
    check_all(
        expr,
        &[
            (
                "$ + 1",
                "(+ $ 1)\nerror 0..1: `$` is the value piped by `|>`, so it goes only on a `|>`'s right side",
            ),
            (
                "x |> 1 + 2",
                "(|> x (+ 1 2))\nerror 5..10: the right side of `|>` uses no `$`: write `$` where the value goes, or a function to call with it",
            ),
        ],
    );
}

#[test]
fn an_item_does_not_see_the_topic_around_it() {
    for source in [
        "x |> { fn g() -> i64 { $ } g($) }",
        "x |> { const C: i64 = $; $ }",
        "x |> { const C: i64 = $; C }",
    ] {
        let printed = expr(source);
        assert_eq!(printed.matches("error").count(), 1, "{printed}");
        assert!(
            printed.contains("`$` is the value piped by `|>`"),
            "{printed}"
        );
    }
    let own = "x |> { fn g(y: i64) -> i64 { y |> $ } g($) }";
    assert!(!expr(own).contains("error"), "{}", expr(own));
}

#[test]
fn a_ranged_integer_is_a_type_where_a_value_goes() {
    check_all(
        expr,
        &[
            ("u8 in 0..=100", "(type (in u8 0 100))"),
            ("Option(u64 in 1..)", "(call Option (type (in u64 1 ~)))"),
            // The type ends where a comparison or a `|` starts.
            ("n as u8 in 0..=9 < m", "(< (as n (in u8 0 9)) m)"),
        ],
    );
}
