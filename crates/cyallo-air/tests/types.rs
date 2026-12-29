//! Types, stage 1 of type checking: every type written, every routine's
//! signature, and what each `const` is.

use cyallo_air::resolve::item_name;
use cyallo_air::types::ConstClass;
use cyallo_air::{Analysis, MemoryLoader, Options, Program, load_with_core};
use cyallo_eval::analyze;

/// Loads `source` as `main.ya` with `core`, and analyses it.
fn check(source: &str) -> (Program, Analysis) {
    let loader = MemoryLoader::new().file("main.ya", source);
    let (program, root) = load_with_core(&loader, "main.ya", Options::default());
    root.expect("the entry file loads");
    let analysis = analyze(&program).expect("a thread starts");
    (program, analysis)
}

/// The signature of the routine `name` in `main.ya`, from its brackets on.
fn signature(program: &Program, analysis: &Analysis, name: &str) -> String {
    let (def, sig) = analysis
        .types
        .routines
        .iter()
        .find(|(def, _)| {
            program.file(def.file).path == "main.ya"
                && item_name(&program.file(def.file).hir, def.item)
                    .is_some_and(|(n, _)| program.name(n) == name)
        })
        .unwrap_or_else(|| panic!("no routine `{name}`"));
    let _ = def;
    analysis.types.display_routine(program, sig)
}

/// What the `const` `name` in `main.ya` is, as text.
fn const_class(program: &Program, analysis: &Analysis, name: &str) -> String {
    let (_, class) = analysis
        .types
        .consts
        .iter()
        .find(|(def, _)| {
            program.file(def.file).path == "main.ya"
                && item_name(&program.file(def.file).hir, def.item)
                    .is_some_and(|(n, _)| program.name(n) == name)
        })
        .unwrap_or_else(|| panic!("no const `{name}`"));
    match class {
        ConstClass::Nominal(kind) => format!("{kind:?}"),
        ConstClass::Alias(ty) => format!("= {}", analysis.types.display(program, *ty)),
        ConstClass::Computed => "computed".to_owned(),
        ConstClass::Value => "value".to_owned(),
    }
}

/// The analysis problems in `main.ya`, as `text: message`.
fn errors(program: &Program, analysis: &Analysis) -> Vec<String> {
    analysis
        .errors
        .iter()
        .filter_map(|e| {
            let (file, span) = e.place()?;
            let f = program.file(file);
            (f.path == "main.ya").then(|| {
                let text = String::from_utf8_lossy(
                    &f.source.bytes()[span.start as usize..span.end as usize],
                )
                .into_owned();
                format!("`{text}`: {}", e.display(program, &analysis.types))
            })
        })
        .collect()
}

#[test]
fn signatures_show_every_kind_of_type() {
    let (program, analysis) = check(
        "const Point = record { x: f64, y: f64 };
         const Meters = f64;
         fn List(const T: type) -> type { record { items: [16]T } }
         fn Parser('a, const T: type) -> type { record { input: &'a utf8 } }
         fn first['a, T](xs: &'a List(T)) -> &'a T { &xs.items[0] }
         proc walk(p: gc Point, q: frozen gc Point, r: &mut [4][2]u8, s: &'_ []i32) {}
         fn view(v: dynamic { name: utf8, age?: u32, .. }, f: proc(i32) -> bool) -> (Meters, Option(Point)) { (1.0, None) }
         fn max[T: Ord](a: T, b: T) -> T { a }
         fn sized[N: usize](items: [N]i32) {}
         fn parse(p: Parser('_, i32), d: &dyn Iterator[Item = u8]) {}
         proc main() {}",
    );
    assert_eq!(errors(&program, &analysis), Vec::<String>::new());
    let sig = |name| signature(&program, &analysis, name);
    assert_eq!(sig("List"), "(const T: type) -> type");
    assert_eq!(sig("Parser"), "('a, const T: type) -> type");
    assert_eq!(sig("first"), "['a, T](&'a List(T)) -> &'a T");
    assert_eq!(
        sig("walk"),
        "(gc Point, frozen gc Point, &mut [4][2]u8, &'_ []i32) -> ()"
    );
    assert_eq!(
        sig("view"),
        "(dynamic { name: utf8, age?: u32, .. }, proc(i32) -> bool) -> (f64, Option(Point))"
    );
    assert_eq!(sig("max"), "[T: Ord](T, T) -> T");
    assert_eq!(sig("sized"), "[N: usize]([N]i32) -> ()");
    assert_eq!(
        sig("parse"),
        "(Parser('_, i32), &dyn Iterator[Item = u8]) -> ()"
    );
    let class = |name| const_class(&program, &analysis, name);
    assert_eq!(class("Point"), "Record");
    assert_eq!(class("Meters"), "= f64");
}

#[test]
fn consts_are_types_or_values() {
    let (program, analysis) = check(
        "const Shape = enum { Circle: f64, Square: f64 };
         const Show = trait { fn show(&self) -> u8; };
         const Pair = (i32, i32);
         const Ints = List(i32);
         const Limit = 10;
         const Picked: type = if true { i32 } else { u8 };
         fn List(const T: type) -> type { record { items: [4]T } }
         proc main() {}",
    );
    assert_eq!(errors(&program, &analysis), Vec::<String>::new());
    let class = |name| const_class(&program, &analysis, name);
    assert_eq!(class("Shape"), "Enum");
    assert_eq!(class("Show"), "Trait");
    assert_eq!(class("Pair"), "= (i32, i32)");
    assert_eq!(class("Ints"), "= List(i32)");
    assert_eq!(class("Limit"), "value");
    assert_eq!(class("Picked"), "computed");
}

#[test]
fn a_name_hiding_a_built_in_type_says_what_hides_it() {
    let (program, analysis) = check(
        "const P = record { x: f64 };
         proc f64() {}
         const i32 = 3;
         fn a(x: i32) {}
         fn b[u8: usize](x: u8) {}
         proc main() {}",
    );
    let hides = |what: &str| {
        format!(
            "this names a {what}, not the built-in type: the {what} of this name hides it, so rename the {what}"
        )
    };
    assert_eq!(
        errors(&program, &analysis),
        [
            format!("`f64`: {}", hides("routine")),
            format!("`i32`: {}", hides("`const` value")),
            format!("`u8`: {}", hides("parameter")),
        ]
    );
}

#[test]
fn a_path_in_type_position_must_name_a_type() {
    let (program, analysis) = check(
        "const Limit = 10;
         mod m {}
         fn helper() -> i32 { 1 }
         fn a(x: Limit) {}
         fn b(x: m) {}
         fn c(x: helper) {}
         fn d(x: Option::Some) {}
         fn e[N: usize](x: N) {}
         proc main() {}",
    );
    let none = "this names no type";
    assert_eq!(
        errors(&program, &analysis),
        [
            format!("`Limit`: {none}"),
            format!("`m`: {none}"),
            format!("`helper`: {none}"),
            // A variant is a value, not a type.
            format!("`Option::Some`: {none}"),
            format!("`N`: {none}"),
        ]
    );
}

#[test]
fn type_building_calls_take_their_arguments() {
    let (program, analysis) = check(
        "fn List(const T: type) -> type { record { items: [4]T } }
         fn Buf(const N: usize) -> type { record { bytes: [N]u8 } }
         fn Parser('a, const T: type) -> type { record { input: &'a utf8 } }
         const Size = 8;
         fn ok(a: List(i32), b: Buf(16), c: Buf(Size), d: Parser('_, u8)) {}
         fn count(a: List(i32, u8), b: List) {}
         fn kinds(a: List(16), b: Buf(i32), c: Parser(i32, u8)) {}
         fn extra(a: i32(u8)) {}
         proc main() {}",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`List(i32, u8)`: this type takes 1 argument, but 2 were given",
            "`List`: this type takes 1 argument, but 0 were given",
            "`16`: expected a type here",
            "`i32`: expected a value here",
            "`i32`: expected a lifetime here",
            "`i32(u8)`: this type takes no arguments: only a call of a type-building `fn` does",
        ]
    );
}

#[test]
fn an_alias_of_itself_is_reported() {
    let (program, analysis) = check(
        "const A = B;
         const B = A;
         proc main() {}",
    );
    assert_eq!(
        errors(&program, &analysis),
        ["`A`: this type alias refers to itself"]
    );
}

/// What the type a parameter of `name` in `main.ya` is written with
/// expands to (stage 2), as text.
fn expands(program: &Program, analysis: &Analysis, name: &str) -> String {
    use cyallo_air::types::{Expansion, ParamSig};
    let (_, sig) = analysis
        .types
        .routines
        .iter()
        .find(|(def, _)| {
            program.file(def.file).path == "main.ya"
                && item_name(&program.file(def.file).hir, def.item)
                    .is_some_and(|(n, _)| program.name(n) == name)
        })
        .unwrap_or_else(|| panic!("no routine `{name}`"));
    let Some(ParamSig::Value(ty)) = sig.params.first() else {
        panic!("`{name}` has no value parameter");
    };
    let types = &analysis.types;
    match types.expansion(*ty) {
        Some(Expansion::Nominal { kind, body }) => {
            format!("{kind:?} {}", types.display(program, *body))
        }
        Some(Expansion::Alias(to)) => format!("= {}", types.display(program, *to)),
        Some(Expansion::Native) => "native".to_owned(),
        Some(Expansion::Stuck) => "stuck".to_owned(),
        None => "not a call".to_owned(),
    }
}

#[test]
fn calls_expand_to_what_their_body_builds() {
    let (program, analysis) = check(
        "fn Id(const T: type) -> type { T }
         fn Pick(const T: type) -> type { if true { T } else { u8 } }
         fn Buf(const N: usize) -> type { record { bytes: [N]u8 } }
         fn Parser('a, const T: type) -> type { record { input: &'a utf8, value: T } }
         fn Pair(const A: type, const B: type) -> type { (A, List(B)) }
         fn List(const T: type) -> type { record { items: [4]T } }
         fn option(x: Option(i32)) {}
         fn range(x: core::range::Range(u8)) {}
         fn result[T, E](x: Result(T, E)) {}
         fn id(x: Id(i32)) {}
         fn pick(x: Pick(i32)) {}
         fn Same(const T: type) -> type { if T == u8 { T } else { u16 } }
         fn same[T](x: Same(T)) {}
         fn vec(x: core::collections::Vec(i32)) {}
         fn buf(x: Buf(16)) {}
         fn parser(x: Parser('_, bool)) {}
         fn pair(x: Pair(u8, i64)) {}
         fn plain(x: i32) {}
         proc main() {}",
    );
    assert_eq!(errors(&program, &analysis), Vec::<String>::new());
    let e = |name| expands(&program, &analysis, name);
    assert_eq!(e("option"), "Enum enum { Some: i32, None }");
    assert_eq!(e("range"), "Record record { start: u8, end: u8 }");
    assert_eq!(e("result"), "Enum enum { Ok: T, Err: E }");
    assert_eq!(e("id"), "= i32");
    // The value evaluator runs the `if`, but not one on a generic `T`.
    assert_eq!(e("pick"), "= i32");
    assert_eq!(e("same"), "stuck");
    assert_eq!(e("vec"), "native");
    assert_eq!(e("buf"), "Record record { bytes: [16]u8 }");
    assert_eq!(
        e("parser"),
        "Record record { input: &'_ utf8, value: bool }"
    );
    assert_eq!(e("pair"), "= (u8, List(i64))");
    assert_eq!(e("plain"), "not a call");
    // The call inside an expansion is expanded too.
    let list = analysis
        .types
        .expansions
        .iter()
        .find(|(ty, _)| analysis.types.display(&program, **ty) == "List(i64)")
        .map(|(_, expansion)| expansion.clone());
    assert!(matches!(
        list,
        Some(cyallo_air::types::Expansion::Nominal { .. })
    ));
}

#[test]
fn what_a_type_building_fn_ends_with_is_checked() {
    let (program, analysis) = check(
        "fn Five() -> type { 5 }
         fn Empty() -> type {}
         fn Unused(const T: type) -> type { true }
         fn Grow(const T: type) -> type { record { next: Grow(List(T)) } }
         fn List(const T: type) -> type { record { items: [4]T } }
         fn a(x: Five) {}
         fn b(x: Empty) {}
         fn c(x: Grow(i32)) {}
         proc main() {}",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`5`: a type-building `fn` must end with a type",
            "`Empty`: a type-building `fn` must end with a type",
            // Checked once even though nothing calls it.
            "`true`: a type-building `fn` must end with a type",
            // Inside its own body, before any argument is given.
            "`Grow(List(T))`: expanding this type nests calls more than 64 deep; does a type-building `fn` build an ever larger call of itself?",
            "`Grow(i32)`: expanding this type nests calls more than 64 deep; does a type-building `fn` build an ever larger call of itself?",
        ]
    );
}

/// A type built by a call is identified by its `fn` and arguments: the
/// record or enum a body creates is a new type for each `fn`, even when
/// two bodies look alike. A body that gives an existing type, or another
/// `fn`'s, creates nothing: the call is that type.
#[test]
fn a_type_is_its_fn_and_arguments() {
    use cyallo_air::types::{Expansion, ParamSig};
    let (program, analysis) = check(
        "fn A(const T: type) -> type { record { x: T } }
         fn B(const T: type) -> type { record { x: T } }
         fn Wrap(const T: type) -> type { A(T) }
         fn f(a: A(i32), b: B(i32), w: Wrap(i32), again: A(i32)) {}
         proc main() {}",
    );
    assert_eq!(errors(&program, &analysis), Vec::<String>::new());
    let types = &analysis.types;
    let (_, sig) = types
        .routines
        .iter()
        .find(|(def, _)| {
            item_name(&program.file(def.file).hir, def.item)
                .is_some_and(|(n, _)| program.name(n) == "f")
        })
        .expect("f has a signature");
    let params: Vec<_> = sig
        .params
        .iter()
        .map(|p| match p {
            ParamSig::Value(ty) => *ty,
            _ => panic!("a value parameter"),
        })
        .collect();
    let [a, b, w, again] = params[..] else {
        panic!("four parameters");
    };
    assert_ne!(a, b, "A(i32) and B(i32) are different types");
    assert_eq!(a, again, "two calls of A with i32 are one type");
    assert_eq!(
        types.expansion(w),
        Some(&Expansion::Alias(a)),
        "Wrap(i32) is A(i32)"
    );
    // Their bodies are written alike, which is not their identity.
    let body = |ty| match types.expansion(ty) {
        Some(Expansion::Nominal { body, .. }) => types.display(&program, *body),
        other => panic!("not a named type: {other:?}"),
    };
    assert_eq!(body(a), body(b));
}

/// Every lang item `core` declares, the operator and comparison traits
/// included (Q35), is bound to one item there.
#[test]
fn core_binds_every_declared_lang_item() {
    let (_, analysis) = check("proc main() {}");
    let missing: Vec<cyallo_hir::LangDecl> = cyallo_hir::LangDecl::ALL
        .iter()
        .copied()
        .filter(|name| !analysis.lang.decls.contains_key(name))
        .collect();
    assert_eq!(missing, []);
}

#[test]
fn reading_an_optional_field_gives_an_option_and_writing_it_takes_the_value() {
    let (program, analysis) = check(
        "proc read(v: gc dynamic { name?: i32 }) -> Option(i32) { v.name }
         proc write(v: gc dynamic { name?: i32 }) { v.name = 1; }
         proc wrong(v: gc dynamic { name?: i32 }) -> i32 { v.name }",
    );
    let errors = errors(&program, &analysis);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(
        errors[0].contains("`v.name`") && errors[0].contains("Option(i32)"),
        "{errors:?}"
    );
}

#[test]
fn parameters_are_sized_unless_their_bound_says_otherwise() {
    let (program, analysis) = check(
        "use core::collections::Vec;
         use core::boxed::Box;
         pub const Num = trait {};
         impl Num for f64 {}
         pub fn Complex(const T: Num) -> type { record { re: T, im: T } }
         fn first[T](x: &T) -> &T { x }
         fn shown[T: ?Sized](x: &T) -> &T { x }
         fn odd[T: ?Ord](x: &T) {}
         proc main(s: &utf8, v: &Vec(utf8), b: &Box(utf8), c: &Complex(f64), d: &Complex(bool)) {
             let a = first(s);
             let e = shown(s);
         }",
    );
    let errors = errors(&program, &analysis);
    let expected = [
        "`?Ord`: only `?Sized` and `?Plain` can be written",
        "`utf8`: `utf8` has no fixed size, so it can't fill `T`",
        "`bool`: `bool` doesn't implement `Num`, which `T` requires here",
        "`first`: `utf8` has no fixed size, so it can't fill `T`",
    ];
    assert_eq!(errors.len(), expected.len(), "{errors:#?}");
    for (found, want) in errors.iter().zip(expected) {
        assert!(found.starts_with(want), "{errors:#?}");
    }
}

#[test]
fn a_named_constraint_bounds_parameters() {
    let (program, analysis) = check(
        "use core::ops::Add;
         pub const Summable: constraint = Add(i32) + Copy;
         pub const Named = trait {};
         impl Named for utf8 {}
         pub const Loose: constraint = Named + ?Sized;
         pub fn Pair(const T: Summable) -> type { record { a: T, b: T } }
         fn twice[T: Summable](x: T) -> T { x }
         fn less[T: Loose](x: &T) -> bool { true }
         pub fn Same(const T: type) -> constraint { trait { fn same(self, other: T) -> bool; } }
         pub fn Wrong(const T: type) -> type { trait { fn w(self); } }
         proc main(s: &utf8) {
             let p: Pair(i32) = .{ a: 1, b: 2 };
             let q: Pair(bool) = .{ a: true, b: false };
             let n = twice(3);
             let l = less(s);
         }",
    );
    let errors = errors(&program, &analysis);
    let expected = [
        "`type`: this `fn` builds a trait, which is a `constraint`: return `constraint`",
        "`bool`: `bool` doesn't implement `Add(i32)`, which `T` requires here",
    ];
    assert_eq!(errors.len(), expected.len(), "{errors:#?}");
    for (found, want) in errors.iter().zip(expected) {
        assert!(found.starts_with(want), "{errors:#?}");
    }
}

#[test]
fn references_know_whether_their_target_is_sized() {
    let (program, analysis) = check(
        "const Point = record { x: i32, y: i32 };
         fn Shown('a) -> type { record { name: &'a utf8 } }
         use core::collections::Vec;
         fn f['a](a: &i32, b: &utf8, c: &[]i32, d: &Point, e: &Shown('a), g: &Vec(i32), h: &[4]u8) {}",
    );
    assert_eq!(errors(&program, &analysis), Vec::<String>::new());
    let sized = |text: &str| {
        let (&ty, &sized) = analysis
            .types
            .sized
            .iter()
            .find(|(ty, _)| analysis.types.display(&program, **ty) == text)
            .unwrap_or_else(|| panic!("no reference to `{text}`"));
        let _ = ty;
        sized
    };
    assert!(sized("i32"));
    assert!(!sized("utf8"));
    assert!(!sized("[]i32"));
    assert!(sized("Point"));
    assert!(sized("Shown('a)"));
    assert!(sized("Vec(i32)"));
    assert!(sized("[4]u8"));
}

#[test]
fn a_reference_in_a_field_names_its_lifetime() {
    // Q33.3: elision is for signatures only, so a field's reference is
    // reported when elided or `'_`, in a named type and in one a `fn`
    // builds.
    let (program, analysis) = check(
        "const S = record { r: &i32 };
         fn E() -> type { enum { A: (i32, &'_ i32) } }
         fn P('a) -> type { record { r: &'a i32, f: proc(&i32) -> &i32 } }",
    );
    let message = "a reference in a field needs a named lifetime: give the type one, as `fn S('a) -> type { record { r: &'a T } }`";
    assert_eq!(
        errors(&program, &analysis),
        [
            format!("`&i32`: {message}"),
            format!("`&'_ i32`: {message}")
        ]
    );
}

#[test]
fn const_values_compare_and_hash_by_representation() {
    use cyallo_air::types::{ConstValue, Value};
    use std::hash::{BuildHasher, RandomState};
    let int = |n: i64| Value::Int {
        value: n.into(),
        ty: None,
    };
    let record = |a: bool, n: i64| Value::Record(vec![Value::Bool(a), int(n)]);
    let values = [
        Value::Unit,
        Value::Bool(true),
        Value::Bool(false),
        int(1),
        int(-1),
        Value::Float(0.0),
        Value::Float(-0.0),
        Value::Float(f64::NAN),
        Value::Char('x'),
        Value::Tuple(vec![int(1), Value::Bool(true)]),
        Value::Array(vec![int(1), int(2)]),
        Value::Array(vec![int(2), int(1)]),
        record(true, 1),
        record(true, 2),
        Value::Variant {
            index: 0,
            payload: Box::new(Value::Unit),
        },
        Value::Variant {
            index: 1,
            payload: Box::new(Value::Unit),
        },
    ];
    let hasher = RandomState::new();
    for (i, a) in values.iter().enumerate() {
        for (j, b) in values.iter().enumerate() {
            let (x, y) = (ConstValue::new(a.clone()), ConstValue::new(b.clone()));
            assert_eq!(x == y, i == j, "{x} against {y}");
            assert_eq!(x.encode() == y.encode(), i == j, "{x} against {y}");
            if i == j {
                assert_eq!(hasher.hash_one(&x), hasher.hash_one(&y), "{x}");
            }
        }
    }
    // An integer is its number, whatever literal type it had.
    let typed = Value::Int {
        value: 1.into(),
        ty: Some(cyallo_air::prim::Prim::U8),
    };
    assert_eq!(ConstValue::new(typed), ConstValue::new(int(1)));
}
