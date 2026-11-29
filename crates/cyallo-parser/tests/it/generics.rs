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
            // `impl [u8]` is an `impl` for a slice, not generics.
            ("impl [u8] {}", "(file (impl (slice u8)))"),
            ("impl [T] for X {}", "(file (impl (slice T) for X))"),
        ],
    );
}

#[test]
fn explicit_instantiation_and_specialization() {
    check_all(
        expr,
        &[
            ("max::[i64](1, 2)", "(call (::[] max i64) 1 2)"),
            ("m::max::[i64, 3]", "(::[] m::max i64 3)"),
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
            (
                "#![world(host_sdk::Extension)] proc main() {}",
                "(file #![world(host_sdk::Extension)] (proc main (params) (block)))",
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
            "(file (const W (type (world (error) (export (pub fn f (params)))))))\nerror 18..21: expected `import`, `export` or `include`, found `use`\nerror 32..35: `pub` is not allowed on trait members, trait implementations or world entries",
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
