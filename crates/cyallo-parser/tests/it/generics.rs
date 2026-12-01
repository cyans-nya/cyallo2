//! Generics (S4), dynamic specialization (S28), associated `const` items,
//! file attributes and worlds (S29).

use crate::common::{check_all, expr, file, ty};

#[test]
fn generic_parameters() {
    check_all(
        file,
        &[
            (
                "fn max[T: Ord](a: T, b: T) -> T { a }",
                "(file (fn max (generics (: T Ord)) (params (: a T) (: b T)) -> T (block a)))",
            ),
            (
                "fn f[T, N: usize]() {}",
                "(file (fn f (generics T (: N usize)) (params) (block)))",
            ),
            (
                "fn f[T: Eq + Hash](x: T) {}",
                "(file (fn f (generics (: T (+ Eq Hash))) (params (: x T)) (block)))",
            ),
            (
                "fn f(const T: Eq + Hash) {}",
                "(file (fn f (params (const T (+ Eq Hash))) (block)))",
            ),
            (
                "impl[T: Display] Display for List(T) {}",
                "(file (impl (generics (: T Display)) Display for (app List T)))",
            ),
            // Brackets after `impl` are generics (S37): a slice or array
            // self type goes in parentheses.
            ("impl ([]u8) {}", "(file (impl (paren (slice u8))))"),
            (
                "impl ([4]T) for X {}",
                "(file (impl (paren (array T 4)) for X))",
            ),
            (
                "impl []u8 {}",
                "(file (impl (slice u8)))
error 5..9: brackets right after `impl` are generics: put an array or slice type in parentheses
  fix 5..5: \"(\"
  fix 9..9: \")\"",
            ),
            (
                "impl [u8] {}",
                "(file (impl (slice u8)))
error 5..9: the length goes before the element type: write `[N]T` for an array and `[]T` for a slice
  fix 5..9: \"[]u8\"
error 5..9: brackets right after `impl` are generics: put an array or slice type in parentheses
  fix 5..5: \"(\"
  fix 9..9: \")\"",
            ),
        ],
    );
}

#[test]
fn explicit_instantiation_and_specialization() {
    check_all(
        expr,
        &[
            ("max::[i64](1, 2)", "(call (::[] max i64) 1 2)"),
            ("text.parse::[u32]()", "(method text parse (::[] u32))"),
            ("obj::[T](x)", "(call (::[] obj T) x)"),
            // A plain `e[..]` is always indexing.
            ("max[i64]", "(index max i64)"),
            ("f.[i32](x)", "(call (.[] f i32) x)"),
            ("f.[List(i32), 2]", "(.[] f (app List i32) 2)"),
        ],
    );
}

#[test]
fn bounds_in_dyn() {
    check_all(
        ty,
        &[("dyn A", "(dyn A)"), ("&dyn A + B", "(& (dyn (+ A B)))")],
    );
}

#[test]
fn associated_consts() {
    check_all(
        file,
        &[
            (
                "const Iterator = trait { const Item: type; proc next(&mut self) -> Option(Self::Item); };",
                "(file (const Iterator (type (trait (const Item : type) (proc next (params &mut self) -> (app Option Self::Item))))))",
            ),
            (
                "impl Iterator for Counter { const Item = u32; }",
                "(file (impl Iterator for Counter (const Item u32)))",
            ),
        ],
    );
}

#[test]
fn file_attributes_and_worlds() {
    check_all(
        file,
        &[
            // A world is declared in `cyallo.toml` (Q31).
            (
                "#![world(host_sdk::Extension)] proc main() {}",
                "(file #![world(host_sdk::Extension)] (proc main (params) (block)))\nerror 0..30: a component's world is declared in its `cyallo.toml`, under `[world]`, not with an attribute\n  fix 0..30: \"\"",
            ),
            (
                "#![tool(x)] proc main() {}",
                "(file #![tool(x)] (proc main (params) (block)))",
            ),
            (
                "const W = world { import std::io; import other::io as oio; include Base; export proc activate(ctx: Context) -> i32; };",
                "(file (const W (type (world (import std::io) (import (as other::io oio)) (include Base) (export (proc activate (params (: ctx Context)) -> i32))))))",
            ),
            (
                "const W = world { import std::fs { fn read(path: string) -> string; } export const Version: u32; };",
                "(file (const W (type (world (import std::fs (fn read (params (: path string)) -> string)) (export (const Version : u32))))))",
            ),
            // `world` is an ordinary name except before `{`.
            ("fn world() {}", "(file (fn world (params) (block)))"),
        ],
    );
}

#[test]
fn world_diagnostics() {
    check_all(
        file,
        &[(
            "const W = world { use a; export pub fn f(); };",
            "(file (const W (type (world (error) (export (pub fn f (params)))))))\nerror 18..21: expected `import`, `export` or `include`, found `use`\nerror 32..35: `pub` and `priv` are not allowed on trait members, trait implementations or world entries\n  fix 32..36: \"\"",
        )],
    );
}

#[test]
fn lang_attributes() {
    check_all(
        file,
        &[
            (
                "#[lang = \"Range\"] pub fn Range(const T: type) -> type { record { start: T, end: T } }",
                "(file (#[lang = \"Range\"] pub fn Range (params (const T type)) -> type (block (type (record (start T) (end T))))))",
            ),
            (
                "#[lang = ] fn f() {}",
                "(file (#[lang] fn f (params) (block)))\nerror 9..10: expected an expression, found `]`",
            ),
        ],
    );
}

/// `::[..]` is told apart by syntax: with `(` after it, an instantiation
/// that is called, and otherwise a list.
#[test]
fn list_and_object_initializers() {
    check_all(
        expr,
        &[
            ("Vec::[1, 2, 3]", "(list Vec 1 2 3)"),
            ("Vec::[]", "(list Vec)"),
            (
                "m::Vec::[a + 1, f(x), Vec::[]]",
                "(list m::Vec (+ a 1) (call f x) (list Vec))",
            ),
            ("m::max::[i64, 3]", "(list m::max i64 3)"),
            ("max::[i64](1)", "(call (::[] max i64) 1)"),
            ("(Vec::[a, b])()", "(call (paren (list Vec a b)))"),
            ("Vec::[1].len()", "(method (list Vec 1) len)"),
            ("Vec::[1][0]", "(index (list Vec 1) 0)"),
            // On a type a call builds (Q27.3), and the repeat form (Q27.5).
            ("Vec(i32)::[1, 2]", "(list (call Vec i32) 1 2)"),
            ("Map(K, V)::{ a: 1 }", "(init (call Map K V) (a 1))"),
            ("Vec::[0; 16]", "(list Vec 0 ; 16)"),
            ("Vec(u8)::[0; n]", "(list (call Vec u8) 0 ; n)"),
            ("Vec::[[0; 16]]", "(list Vec (repeat 0 16))"),
            (
                "Params::{ foo: true, bar: 42u8, baz }",
                "(init Params (foo true) (bar 42u8) (baz))",
            ),
            ("Self::{}", "(init Self)"),
            ("a::B::{ x: 1, ..old }", "(init a::B (x 1) (.. old))"),
            // Unlike `T { .. }`, never the body of the `if`.
            (
                "if a == T::{ x: 1 } {}",
                "(if (== a (init T (x 1))) (block))",
            ),
        ],
    );
}

#[test]
fn associated_const_constraints() {
    check_all(
        ty,
        &[
            ("Iterator[Item = i32]", "(assoc Iterator (= Item i32))"),
            (
                "Store(K)[Item = List(T), Key = K]",
                "(assoc (app Store K) (= Item (app List T)) (= Key K))",
            ),
            (
                "dyn Iterator[Item = u8] + Send",
                "(dyn (+ (assoc Iterator (= Item u8)) Send))",
            ),
            // The call-style form of the first draft is not a constraint.
            (
                "Iterator(Item = i32)",
                "(assoc Iterator (= Item i32))\nerror 9..19: a constraint on an associated `const` goes in brackets after the trait: write `Iterator[Item = T]`, not `Iterator(Item = T)`\n  fix 8..20: \"[Item = i32]\"",
            ),
            (
                "From(T, Item = U, V)[Key = K]",
                "(assoc (app From T V) (= Item U) (= Key K))\nerror 8..16: a constraint on an associated `const` goes in brackets after the trait: write `Iterator[Item = T]`, not `Iterator(Item = T)`\n  fix 4..29: \"(T, V)[Item = U, Key = K]\"",
            ),
        ],
    );
}

/// A trait names the traits it requires after a colon (S30).
#[test]
fn supertraits() {
    check_all(
        file,
        &[
            (
                "const Ord = trait: Eq { fn cmp(&self) -> i32; };",
                "(file (const Ord (type (trait (: Eq) (fn cmp (params &self) -> i32)))))",
            ),
            (
                "const H = trait: Eq + Hash + From(i32) {};",
                "(file (const H (type (trait (: Eq Hash (app From i32))))))",
            ),
        ],
    );
}
