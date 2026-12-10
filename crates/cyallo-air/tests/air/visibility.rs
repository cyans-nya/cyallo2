//! Visibility, the prelude, and what crosses components.

use super::*;

#[test]
fn the_prelude_is_in_every_module_and_ranks_last() {
    let (program, root, analysis) = check(&[
        (
            "main.ya",
            "mod m;
             proc main() {
                 let a = Some(1);
                 let b: Option(i32) = None;
                 let r: Result(i32, i32) = Ok(1);
                 match a { Some(v) => v, None => 0 };
                 m::f();
             }",
        ),
        (
            "m.ya",
            "const Ok = 5; pub fn f() -> Result(i32, i32) { Err(Ok + 1) }",
        ),
    ]);
    assert_eq!(errors(&program, &analysis), Vec::<String>::new());
    // In `main.ya`, `Some` and `None` are `Option`'s variants.
    let main_file = program.module(program.component(root).root).file;
    let variants = analysis
        .resolution
        .exprs
        .iter()
        .filter(|((file, _), res)| *file == main_file && matches!(res, Res::Variant { .. }))
        .count();
    assert!(variants >= 2, "{variants}");
    // In `m.ya`, its own `Ok` shadows the prelude's.
    let m_root = program.module(program.component(root).root).children[0].1;
    let m_file = program.module(m_root).file;
    let own_const = analysis.resolution.exprs.iter().any(|((file, _), res)| {
        *file == m_file && matches!(res, Res::Def(def) if def.file == m_file)
    });
    assert!(own_const);
}

#[test]
fn visibility_has_three_levels() {
    let (program, _, analysis) = check(&[(
        "main.ya",
        "mod a {
             priv fn hidden() {}
             fn component_wide() {}
             pub fn exported() {}
             priv use self::component_wide as again;
             use self::hidden as reexported;
             mod inner { fn f() { super::hidden(); crate::a::hidden(); } }
             pub mod open { pub fn g() {} priv fn h() {} }
         }
         mod b {
             use super::a::*;
             fn f() { exported(); component_wide(); hidden(); }
         }
         proc main() {
             a::exported();
             a::component_wide();
             a::hidden();
             a::again();
             a::reexported();
             a::open::g();
             a::open::h();
             a::inner::f();
         }",
    )]);
    assert_eq!(
        errors(&program, &analysis),
        [
            "main.ya `hidden`: this item is `priv`: it is visible only in its module and the modules inside it",
            "main.ya `again`: this item is `priv`: it is visible only in its module and the modules inside it",
            "main.ya `h`: this item is `priv`: it is visible only in its module and the modules inside it",
            // A glob from outside brings only what the importer can see.
            "main.ya `hidden`: cannot find this name",
        ]
    );
}

#[test]
fn only_pub_items_cross_components() {
    let loader = MemoryLoader::new()
        .file(
            "main.ya",
            "proc main() { lib::shown(); lib::inside(); lib::m::deep(); }",
        )
        .file(
            "lib.ya",
            "pub fn shown() {} fn inside() {} pub mod m { pub fn deep() {} }",
        );
    let (mut program, root) = load_with_core(&loader, "main.ya", Options::default());
    let root = root.expect("the entry loads");
    let lib = program
        .load_component(&loader, "lib.ya")
        .expect("the library loads");
    let name = program.intern("lib").expect("the interner has room");
    program.bind_extern(root, name, lib);
    let analysis = analyze(&program).expect("a thread starts");
    assert_eq!(
        errors(&program, &analysis),
        ["main.ya `inside`: this item isn't `pub`: it is visible only in its own component"]
    );
}

#[test]
fn only_named_records_hide_fields() {
    let (program, _, analysis) = check(&[(
        "main.ya",
        "pub const Secret = record { priv inner: i32, shown: i32 };
         fn List(const T: type) -> type { record { priv items: [4]T } }
         fn take(p: record { priv x: f64, y: f64 }) {}
         pub const Grows = record { x: i32, _ };
         fn give() -> record { x: i32, _ } { .{ x: 1 } }
         proc main() {}",
    )]);
    assert_eq!(
        errors(&program, &analysis),
        [
            "main.ya `priv x: f64`: a record written inline has no routines of its own to build it, so its fields take no `priv`; name the record with a `const` to hide a field",
            "main.ya `record { x: i32, _ }`: no other component can name a record written inline, so it can't be marked `_` to grow later; name the record with a `const`",
        ]
    );
}

/// A `pub` interface that names an item other components can't name is
/// a warning (Q30.7). A `priv` field isn't part of the interface.
#[test]
fn pub_interfaces_name_pub_items() {
    let (program, _, analysis) = check(&[(
        "main.ya",
        "const Helper = record { x: i32 };
         priv const Inner = enum { A, B };
         pub const Shown = record { x: i32 };
         pub fn make(h: &Helper, s: Shown) -> Option(Inner) { None }
         pub const Wrapper = record { h: Helper, priv hidden: Inner };
         pub const Choice = enum { One: Inner, Two: Shown };
         pub fn Boxed(const T: type) -> type { record { value: T, helper: Helper } }
         pub const Visitor = trait { fn visit(&self, h: Helper); };
         pub const Fine: Shown = Shown{ x: 1 };
         fn internal(h: Helper) -> Inner { Inner::A }
         proc main() {}",
    )]);
    let message = "warning: this item isn't `pub`, but a `pub` item's interface names it: other components can't name it";
    assert_eq!(
        errors(&program, &analysis),
        [
            format!("main.ya `Helper`: {message}"),
            format!("main.ya `Inner`: {message}"),
            format!("main.ya `Helper`: {message}"),
            format!("main.ya `Inner`: {message}"),
            format!("main.ya `Helper`: {message}"),
            format!("main.ya `Helper`: {message}"),
        ]
    );
}
