//! Diagnostics and error recovery: the parser reports, leaves an `Error`
//! node and goes on.

use cyallo_lexer::{Interner, lex};
use cyallo_parser::{DEFAULT_MAX_HEIGHT, ParseError, ParseOptions, parse_expr_with};

use crate::common::{
    body, buffer, check_all, expr, file, fixed_expr, fixed_file, fixed_ty, pat, ty, without_fixes,
};

#[test]
fn comparisons_and_ranges_do_not_chain() {
    check_all(
        expr,
        &[
            (
                "a < b < c",
                "(chain a (< b) (< c))\nerror 6..7: comparison operators cannot be chained; use parentheses",
            ),
            (
                "a == b != c",
                "(chain a (== b) (!= c))\nerror 7..9: comparison operators cannot be chained; use parentheses",
            ),
            ("(a < b) < c", "(< (paren (< a b)) c)"),
            ("a < b && b < c", "(&& (< a b) (< b c))"),
            (
                "a..b..c",
                "(.. (.. a b) c)\nerror 4..6: range operators cannot be chained; use parentheses",
            ),
            (
                "a..=",
                "(..= a ~)\nerror 1..4: `..=` needs an end\n  fix 1..4: \"..\"",
            ),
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
                "(array 1 2)\nerror 5..5: `[` is not closed: expected `]`\n  fix 5..5: \"]\"",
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
                "(proc (params x) x)\nerror 5..6: a `proc` closure needs a capture list, such as `[]`\n  fix 4..4: \" []\"",
            ),
            (
                "fn [a] |x| x",
                "(fn (params x) x)\nerror 3..6: a `fn` closure captures by copy and takes no capture list\n  fix 0..2: \"proc\"",
            ),
            (
                "|x| x",
                "(error)\nerror 0..1: a closure must start with `fn` or `proc`\n  fix 0..0: \"fn \"",
            ),
            (
                "fn |x| -> i32 x",
                "(fn (params x) -> i32 x)\nerror 14..15: a closure with a return type needs a block body\n  fix 14..14: \"{ \"\n  fix 15..15: \" }\"",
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
                "(let x 1)\nerror 0..9: `let` is only allowed in an `if` or `while` condition, or a `match` guard",
            ),
            (
                "if (let x = y) { x }",
                "(if (paren (let x y)) (block x))\nerror 4..13: `let` is only allowed in an `if` or `while` condition, or a `match` guard",
            ),
            (
                "if a || let x = y { x }",
                "(if (|| a (let x y)) (block x))\nerror 8..17: `let` is only allowed in an `if` or `while` condition, or a `match` guard",
            ),
        ],
    );
}

#[test]
fn let_is_joined_only_with_and() {
    check_all(
        expr,
        &[
            (
                "if let x = a || b {}",
                "(if (|| (let x a) b) (block))\nerror 13..15: a `let` can only be joined with `&&`",
            ),
            (
                "if let x = a && c || b {}",
                "(if (|| (&& (let x a) c) b) (block))\nerror 18..20: a `let` can only be joined with `&&`",
            ),
            (
                "if let x = a .. b {}",
                "(if (.. (let x a) b) (block))\nerror 13..15: a `let` can only be joined with `&&`",
            ),
            (
                "if let x = a = b {}",
                "(if (= (let x a) b) (block))\nerror 13..14: a `let` can only be joined with `&&`",
            ),
            (
                "match o { y if let z = y || b => z }",
                "(match o (arm y (if (|| (let z y) b)) z))\nerror 25..27: a `let` can only be joined with `&&`",
            ),
        ],
    );
}

#[test]
fn type_arguments_are_written_in_parentheses() {
    let message = "a type takes its arguments in parentheses, as in `List(i32)`";
    for (text, at, fixed) in [
        ("Vec<i32>", "3..4", "Vec(i32)"),
        ("Vec::<i32>", "5..6", "Vec(i32)"),
        ("Vec::[i32]", "5..6", "Vec(i32)"),
        ("Map<K, Vec<(i32, i32)>>", "3..4", "Map(K, Vec((i32, i32)))"),
    ] {
        let name = &text[..3];
        assert_eq!(
            without_fixes(&ty(text)),
            format!("{name}\nerror {at}: {message}"),
            "{text}"
        );
        assert_eq!(fixed_ty(text), fixed, "{text}");
    }
    // After `as`, `<` compares, even with a `>` further on.
    for text in ["x as i32 < y", "x as i32 < y && z > 0", "x as i32 << 2 > y"] {
        assert!(!expr(text).contains("\nerror"), "{}", expr(text));
    }
    // A `<` that nothing closes is not read as arguments.
    assert!(!ty("Buf(N < 2)").contains(message));
}

#[test]
fn meaningless_patterns_are_reported() {
    let rest = "`..` can only be an element of a tuple or variant pattern";
    check_all(
        pat,
        &[
            ("-true", "(error)\nerror 0..5: only a number can be negated"),
            (
                "-\"a\"",
                "(error)\nerror 0..4: only a number can be negated",
            ),
            ("..", &format!("(error)\nerror 0..2: {rest}")),
            ("x @ ..", &format!("(@ x (error))\nerror 4..6: {rest}")),
            (
                "(.., a, ..)",
                "(tuple .. a (error))\nerror 8..10: `..` can be used only once here\n  fix 6..10: \"\"",
            ),
            ("(.., a)", "(tuple .. a)"),
            ("Some(..)", "(variant Some ..)"),
            ("-1..=5", "(..= -1 5)"),
        ],
    );
}

#[test]
fn a_use_must_name_something() {
    let message = "this `use` names nothing to import";
    for text in [
        "use *;",
        "use {};",
        "use self;",
        "use crate;",
        "use super;",
        "use {self};",
        "use a::{super};",
        "use {*};",
    ] {
        assert!(file(text).contains(message), "{text}: {}", file(text));
    }
    for text in [
        "use a::*;",
        "use {a, b};",
        "use a::{self};",
        "use a::{self, b};",
        "use self::a;",
        "use crate as me;",
        "use a::{*};",
    ] {
        assert!(!file(text).contains("\nerror"), "{text}: {}", file(text));
    }
}

#[test]
fn a_proc_can_be_unsafe_and_nothing_else() {
    for (text, printed) in [
        (
            "unsafe proc f() {}",
            "(file (unsafe proc f (params) (block)))",
        ),
        (
            "pub unsafe proc f() {}",
            "(file (pub unsafe proc f (params) (block)))",
        ),
    ] {
        assert_eq!(file(text), printed, "{text}");
    }
    for text in [
        "impl T { unsafe proc f(&self) {} }",
        "const R = trait { unsafe proc f(&self); };",
        "const W = world { export unsafe proc f(); };",
        "fn h() { unsafe proc f() {} }",
        "proc h(g: unsafe proc(i32) -> i32) {}",
        "const G = unsafe proc(i32);",
    ] {
        let printed = file(text);
        assert!(printed.contains("unsafe proc"), "{text}: {printed}");
        assert!(!printed.contains("\nerror"), "{text}: {printed}");
    }
    assert_eq!(ty("unsafe proc(i32)"), "(unsafe proc (params i32))");

    // The word is reported, and what follows is read as usual.
    let on_fn = "a `fn` can't be `unsafe`: unchecked operations are all `proc`s";
    let on_impl = "an `impl` can't be `unsafe`: only a `proc` or a block can";
    for (text, at, message, fixed) in [
        (
            "unsafe fn f() { g() }",
            "0..6",
            on_fn,
            "unsafe proc f() { g() }",
        ),
        (
            "pub unsafe fn f() { g() }",
            "4..10",
            on_fn,
            "pub unsafe proc f() { g() }",
        ),
        (
            "impl T { unsafe fn f() { g() } }",
            "9..15",
            on_fn,
            "impl T { unsafe proc f() { g() } }",
        ),
        (
            "unsafe impl T { fn f() { g() } }",
            "0..6",
            on_impl,
            "impl T { fn f() { g() } }",
        ),
        (
            "proc h(k: unsafe fn(i32)) { g() }",
            "10..16",
            on_fn,
            "proc h(k: unsafe proc(i32)) { g() }",
        ),
    ] {
        assert_eq!(fixed_file(text), fixed, "{text}");
        let printed = without_fixes(&file(text));
        let (tree, errors) = printed.split_once('\n').expect("one error");
        assert!(tree.contains("(call g)"), "{text}: {tree}");
        assert!(!tree.contains("unsafe"), "{text}: {tree}");
        assert_eq!(errors, format!("error {at}: {message}"), "{text}");
    }
    assert_eq!(expr("unsafe { g() }"), "(block unsafe (call g))");
}

#[test]
fn a_fn_has_no_unsafe_blocks() {
    let message = "a `fn` has nothing unsafe to do: unchecked operations are all `proc`s";
    for text in [
        "fn f() { unsafe { g() } }",
        "fn f() { if c { unsafe { g() } } }",
        "proc f() { let x = fn || unsafe { g() }; }",
        "fn f() { let x = fn || unsafe { g() }; }",
        "impl T { fn m(&self) { unsafe {} } }",
        "proc f() { fn inner() { unsafe {} } }",
    ] {
        let printed = file(text);
        assert_eq!(printed.matches(message).count(), 1, "{text}: {printed}");
    }
    // The innermost routine or closure decides.
    for text in [
        "proc f() { unsafe { g() } }",
        "unsafe proc f() { unsafe {} }",
        "fn f() { let x = proc [] || unsafe {}; }",
        "fn f() { proc inner() { unsafe {} } }",
        "const C = proc [] || unsafe {};",
    ] {
        let printed = file(text);
        assert!(!printed.contains("\nerror"), "{text}: {printed}");
    }
    assert!(!expr("unsafe {}").contains("error"));
}

#[test]
fn a_const_has_no_unsafe_blocks() {
    let message = "a `const` has to be pure: unchecked operations are all `proc`s";
    for text in [
        "const C = unsafe {};",
        "const C: [u8; unsafe {}] = x;",
        "proc f() { const C = unsafe {}; }",
        "fn f() { const C = unsafe {}; }",
        "const T = trait { const D: i32 = unsafe {}; };",
    ] {
        let printed = file(text);
        assert_eq!(printed.matches(message).count(), 1, "{text}: {printed}");
    }
    // A `proc` inside a `const` is its own context.
    let text = "const T = trait { proc f(&self) { unsafe {} } };";
    assert!(!file(text).contains("\nerror"), "{}", file(text));
}

#[test]
fn casts_need_parentheses_before_postfix() {
    check_all(
        expr,
        &[
            (
                "x as? i32?",
                "(? (as? x i32))\nerror 9..10: a cast must be put in parentheses before a postfix operator\n  fix 0..0: \"(\"\n  fix 9..9: \")\"",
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
                "(match x (arm 1 a))\nerror 16..16: `{` is not closed: expected `}`\n  fix 16..16: \"}\"",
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
                "(error)\nerror 0..6: `weak` must be followed by `gc` or `rc`\n  fix 4..4: \" gc\"",
            ),
            (
                "pinned rc T",
                "(error)\nerror 0..11: `pinned` must be followed by `gc`\n  fix 7..9: \"gc\"",
            ),
            (
                "indirect T",
                "(error)\nerror 0..10: `indirect` must be followed by `gc`\n  fix 8..8: \" gc\"",
            ),
            (
                "record { a?: T }",
                "(record (a? T))\nerror 10..11: only `dynamic` fields can be optional, not `record` fields\n  fix 10..11: \"\"",
            ),
            (
                "record { a: T, .. }",
                "(record (a T) ..)\nerror 15..17: a record's fields are fixed: only an `object` or `dynamic` view can be open with `..`\n  fix 13..17: \"\"",
            ),
            ("object { a: T, .. }", "(object (a T) ..)"),
            (
                "dynamic { .., a: T }",
                "(dynamic ..)\nerror 14..15: expected `}`, found identifier",
            ),
            (
                "(A, B",
                "(tuple A B)\nerror 5..5: `(` is not closed: expected `)`\n  fix 5..5: \")\"",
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
            (
                "1..=",
                "(..= 1 ~)\nerror 1..4: `..=` needs an end\n  fix 1..4: \"..\"",
            ),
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
                "(tuple a b)\nerror 5..5: `(` is not closed: expected `)`\n  fix 5..5: \")\"",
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
        "f(gc &mut ",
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

/// Long chains that the parser reads in a loop, into one node.
#[test]
fn flat_chains_of_any_length_are_accepted() {
    let length = 100_000;
    let flat = [
        format!("a{}", " + a".repeat(length)),
        format!("a{}", " && let x = a".repeat(length)),
        format!("if a {{}} {}", "else if a {} ".repeat(length)),
    ];
    for text in flat {
        // `let` is only allowed in a condition, so give each one.
        let printed = expr(&format!("if {text} {{}}"));
        assert!(!printed.contains("\nerror"), "{}", &text[..40]);
    }
}

/// `a = a = ..` goes right to left, so it recurses, and counts as nesting.
#[test]
fn a_long_assignment_chain_is_reported_not_overflowed() {
    let text = format!("{}1", "a = ".repeat(100_000));
    assert!(expr(&text).contains("nesting is too deep"));
}

/// Runs `test` with the stack the front end gives its threads. Printing
/// recurses once per level, so a tree at the height limit needs more than a
/// test thread's 2 MiB in a debug build.
fn on_front_end_stack(test: fn()) {
    const FRONT_END_STACK: usize = 8 * 1024 * 1024;
    std::thread::Builder::new()
        .stack_size(FRONT_END_STACK)
        .spawn(test)
        .expect("a thread starts")
        .join()
        .expect("the test passes");
}

/// Chains that make the tree one level taller at each step.
#[test]
fn chains_that_make_the_tree_too_tall_are_reported() {
    on_front_end_stack(chains_too_tall);
}

fn chains_too_tall() {
    let length = 100_000;
    for step in [".f", ".f()", ".0", "()", "[0]", "?", " as T", "::[T].f"] {
        let printed = expr(&format!("a{}", step.repeat(length)));
        assert!(printed.contains("levels deep"), "{step}");
    }
}

#[test]
fn the_tree_may_be_exactly_the_height_limit() {
    on_front_end_stack(exactly_the_height_limit);
}

fn exactly_the_height_limit() {
    // The path at the bottom is one level, and each `?` adds one.
    let below_the_limit = DEFAULT_MAX_HEIGHT as usize - 1;
    let fits = expr(&format!("a{}", "?".repeat(below_the_limit)));
    assert!(!fits.contains("\nerror"), "{}", &fits[fits.len() - 100..]);

    let over = expr(&format!("a{}", "?".repeat(below_the_limit + 1)));
    assert!(over.contains("levels deep"));
}

#[test]
fn the_height_limit_is_the_callers_choice() {
    let errors = |text: &str, max_tree_height| {
        let source = buffer(text.as_bytes());
        let lexed = lex(&source, &Interner::new());
        parse_expr_with(&source, &lexed, ParseOptions { max_tree_height }).diagnostics
    };
    assert_eq!(errors("a???", 4), []);
    let over = errors("a????", 4);
    assert!(
        matches!(over[..], [ParseError::TreeTooTall { max_height: 4, .. }]),
        "{over:?}"
    );
    // A caller with the stack for it can ask for more than the default.
    let long = format!("a{}", "?".repeat(DEFAULT_MAX_HEIGHT as usize));
    assert_eq!(errors(&long, DEFAULT_MAX_HEIGHT + 1), []);
}

/// A closure missing its `fn` after `return`, `break` or a range is
/// reported, not read as bit-ors of a bare jump.
#[test]
fn a_bar_after_return_or_break_is_reported() {
    for text in [
        "return |x| x",
        "return || x",
        "return | x",
        "break |x| x",
        "break 'a || x",
        "a.. |x| x",
    ] {
        let printed = expr(text);
        assert!(
            printed.contains("must start with `fn` or `proc`"),
            "{text}: {printed}"
        );
    }
    // In parentheses the bar is an ordinary operator.
    assert_eq!(expr("(return) | x"), "(| (paren (return)) x)");
}

/// Rust's `::<..>` gets one message, and the rest parses without it.
#[test]
fn angle_bracket_arguments_are_reported_once() {
    let message = "explicit arguments are written `::[..]`, not `::<..>`";
    for (text, printed, at, fixed) in [
        ("foo::<T>(x)", "(call foo x)", "5..6", "foo::[T](x)"),
        (
            "a::<Vec<Vec<T>>>(x)",
            "(call a x)",
            "3..4",
            "a::[Vec(Vec(T))](x)",
        ),
        (
            "a::<<T as U>::V>(x)",
            "(call a x)",
            "3..5",
            "a::[(T as U)::V](x)",
        ),
        (
            "Vec::<(i32, i32)>::new()",
            "(call Vec::new)",
            "5..6",
            "Vec::[(i32, i32)]::new()",
        ),
        (
            "x.parse::<u32>()",
            "(method x parse)",
            "9..10",
            "x.parse::[u32]()",
        ),
    ] {
        assert_eq!(fixed_expr(text), fixed, "{text}");
        assert_eq!(
            without_fixes(&expr(text)),
            format!("{printed}\nerror {at}: {message}"),
            "{text}"
        );
    }
    // Without a `>`, the skip stops at the end of the statement.
    assert!(file("fn f() { a::<T; b }").contains(message));
}

#[test]
fn a_range_follows_only_a_name() {
    check_all(
        ty,
        &[
            (
                "&u8 in 0..=9",
                "(& u8)\nerror 0..12: a range can't follow a type with a prefix, such as `&` or `[4]`: name the ranged type, as in `const Digit = u8 in 0..=9;`, and write `&Digit`",
            ),
            (
                "&mut u8 in 0..=9",
                "(&mut u8)\nerror 0..16: a range can't follow a type with a prefix, such as `&` or `[4]`: name the ranged type, as in `const Digit = u8 in 0..=9;`, and write `&Digit`",
            ),
            (
                "gc u8 in 0..=9",
                "(gc u8)\nerror 0..14: a range can't follow a type with a prefix, such as `&` or `[4]`: name the ranged type, as in `const Digit = u8 in 0..=9;`, and write `&Digit`",
            ),
            (
                "[4]u8 in 0..=9",
                "(array u8 4)\nerror 0..14: a range can't follow a type with a prefix, such as `&` or `[4]`: name the ranged type, as in `const Digit = u8 in 0..=9;`, and write `&Digit`",
            ),
            (
                "u8 in 5",
                "u8\nerror 7..7: expected `..=`, found end of input",
            ),
        ],
    );
    check_all(
        expr,
        &[
            (
                "&u8 in 0..=9",
                "(& u8)\nerror 0..12: a range can't follow a type with a prefix, such as `&` or `[4]`: name the ranged type, as in `const Digit = u8 in 0..=9;`, and write `&Digit`",
            ),
            (
                "x.y in 0..=9",
                "(. x y)\nerror 4..6: `in` gives an integer type its range, and doesn't test a value: write `(0..=9).contains(&x)`",
            ),
        ],
    );
}

#[test]
fn a_ranged_type_ends_where_what_holds_it_goes_on() {
    check_all(
        body,
        &[
            (
                "let p: u8 in 0..=100 = 5;",
                "(block (let p : (in u8 0 100) = 5))",
            ),
            (
                "let f = fn |d: u8 in 0..=9| d;",
                "(block (let f = (fn (params (: d (in u8 0 9))) d)))",
            ),
            (
                "let f = fn |d: u64 in 1..| d;",
                "(block (let f = (fn (params (: d (in u64 1 ~))) d)))",
            ),
        ],
    );
    check_all(
        file,
        &[(
            "fn f() -> u64 in 1.. { 1 }",
            "(file (fn f (params) -> (in u64 1 ~) (block 1)))",
        )],
    );
}
