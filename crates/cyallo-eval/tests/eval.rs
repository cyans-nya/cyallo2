//! `const`s and array lengths run as bytecode while checking (Q44).

use cyallo_air::types::Value;
use cyallo_air::{AirError, Analysis, MemoryLoader, Options, Program, Res, load_with_core};

/// Loads `source` as `main.ya` and analyzes it, running compile-time code
/// as bytecode.
fn analyze(source: &str) -> (Program, Analysis, cyallo_air::ComponentId) {
    let loader = MemoryLoader::new().file("main.ya", source);
    let (program, root) = load_with_core(&loader, "main.ya", Options::default());
    let component = root.expect("the entry file loads");
    let analysis = cyallo_eval::analyze(&program).expect("a thread starts");
    (program, analysis, component)
}

/// The value checking found for the `const` `name` in the root module.
fn value_of(source: &str, name: &str) -> Option<Value> {
    let (program, analysis, component) = analyze(source);
    let errors: Vec<String> = analysis
        .errors
        .iter()
        .filter(|e| !e.is_warning())
        .map(|e| e.display(&program, &analysis.types).to_string())
        .collect();
    assert!(errors.is_empty(), "{errors:?}");
    let root = analysis.scopes.module(program.component(component).root);
    let Some(Res::Def(def)) = program.intern(name).and_then(|n| root.get(n)) else {
        panic!("no `{name}`");
    };
    analysis.types.const_values.get(&def).cloned()
}

/// The errors analyzing `source` found, as text.
fn errors(source: &str) -> Vec<String> {
    let (program, analysis, _) = analyze(source);
    analysis
        .errors
        .iter()
        .filter(|e| !e.is_warning())
        .map(|e| e.display(&program, &analysis.types).to_string())
        .collect()
}

fn int(value: i128, ty: cyallo_air::prim::Prim) -> Value {
    Value::Int {
        value: value.into(),
        ty: Some(ty),
    }
}

/// A record, which the HIR evaluator never ran, so only bytecode gives it.
const POINT: &str = "
    const Point = record { x: i64, y: i64 };
    fn sum(p: Point) -> i64 { p.x + p.y }
";

#[test]
fn a_const_using_a_record_runs_as_bytecode() {
    let source = format!("{POINT} const N: i64 = sum(Point {{ x: 3, y: 4 }});");
    assert_eq!(
        value_of(&source, "N"),
        Some(int(7, cyallo_air::prim::Prim::I64))
    );
}

#[test]
fn a_const_reads_another_evaluated_first() {
    let source =
        format!("{POINT} const M: i64 = N * 2; const N: i64 = sum(Point {{ x: 3, y: 4 }});");
    assert_eq!(
        value_of(&source, "M"),
        Some(int(14, cyallo_air::prim::Prim::I64))
    );
}

#[test]
fn scalars_and_tuples_read_back() {
    use cyallo_air::prim::Prim;
    let source = "
        fn pick(b: bool) -> (u8, char, bool) { if b { (250, 'x', true) } else { (1, 'y', false) } }
        const T: (u8, char, bool) = pick(true);
        const F: f64 = 1.5 * 2.0;
        const S: i8 = -127i8 - 1i8;
    ";
    assert_eq!(
        value_of(source, "T"),
        Some(Value::Tuple(vec![
            int(250, Prim::U8),
            Value::Char('x'),
            Value::Bool(true)
        ]))
    );
    assert_eq!(value_of(source, "F"), Some(Value::Float(3.0)));
    assert_eq!(value_of(source, "S"), Some(int(-128, Prim::I8)));
}

#[test]
fn an_array_length_is_evaluated_while_its_body_is_paused() {
    // Checking `f` needs `N` to compare `[N]u8` with `[8]u8`; `N` needs
    // a record, so only bytecode can give it, in the middle of `f`.
    let source = format!(
        "{POINT} fn f() {{ let a: [N]u8 = [0u8; 8]; }}
        const N: usize = sum(Point {{ x: 3, y: 4 }}).truncate_into();"
    );
    let found = errors(&source);
    assert_eq!(found.len(), 1, "{found:?}");
    let ok = format!(
        "{POINT} fn f() {{ let a: [N]u8 = [0u8; 7]; }}
        const N: usize = sum(Point {{ x: 3, y: 4 }}).truncate_into();"
    );
    assert_eq!(errors(&ok), Vec::<String>::new());
}

#[test]
fn a_const_that_needs_itself_is_reported() {
    let found = errors("const A: i32 = B + 1; const B: i32 = A;");
    assert!(
        found.iter().any(|e| e.contains("needs itself")),
        "{found:?}"
    );
}

#[test]
fn a_panic_is_reported_where_it_happens() {
    let source = format!(
        "{POINT} const X: i64 = {{ let p = Point {{ x: 9223372036854775807, y: 1 }}; p.x + p.y }};"
    );
    let (program, analysis, _) = analyze(&source);
    let panics: Vec<&AirError> = analysis
        .errors
        .iter()
        .filter(|e| matches!(e, AirError::EvalPanic { .. }))
        .collect();
    assert_eq!(panics.len(), 1, "{:?}", analysis.errors);
    let Some((file, span)) = panics[0].place() else {
        panic!("a panic has a place");
    };
    let bytes = &program.file(file).source.bytes()[span.start as usize..span.end as usize];
    assert_eq!(bytes, b"p.x + p.y");
}

#[test]
fn running_out_of_fuel_is_reported() {
    let source = format!(
        "{POINT} const L: i64 = {{ let mut p = Point {{ x: 0, y: 0 }}; while true {{ p.x = p.x + 1; }} p.x }};"
    );
    let found = errors(&source);
    assert!(found.iter().any(|e| e.contains("more than")), "{found:?}");
}

#[test]
fn fuel_counts_loop_passes_not_code() {
    // Q17.5: one unit per loop pass (and per call), however long the loop
    // body is, so just under 100,000 passes fit and just over don't.
    let looping = |passes: u32| {
        format!(
            "{POINT} const L: i64 = {{
                let mut p = Point {{ x: 0, y: 0 }};
                while p.x < {passes} {{ p.x = p.x + 1; p.y = p.y + p.x * 2 - p.x; }}
                p.x
            }};"
        )
    };
    let margin = 10;
    let fuel = cyallo_air::types::FUEL;
    assert_eq!(
        value_of(&looping(fuel - margin), "L"),
        Some(int(i128::from(fuel - margin), cyallo_air::prim::Prim::I64))
    );
    let found = errors(&looping(fuel + margin));
    assert!(found.iter().any(|e| e.contains("more than")), "{found:?}");
}

/// Integers nothing types, run as `core::Int` (Q44.7).
const BIG: &str = "
    const BIG = 1 << 200;
    const TOP = BIG >> 196;
    const T8: u8 = TOP;
    const NEG = -(BIG * BIG) / 3 + 7;
    const LOW = NEG % 1000;
    const L: i64 = LOW;
    const C = LOW < 0;
";

fn untyped(value: dashu_int::IBig) -> Value {
    Value::Int { value, ty: None }
}

#[test]
fn an_integer_nothing_types_has_any_size() {
    let big = dashu_int::IBig::ONE << 200;
    assert_eq!(value_of(BIG, "BIG"), Some(untyped(big.clone())));
    assert_eq!(value_of(BIG, "TOP"), Some(untyped(16.into())));
    let neg = -(big.clone() * big) / dashu_int::IBig::from(3) + dashu_int::IBig::from(7);
    assert_eq!(value_of(BIG, "NEG"), Some(untyped(neg)));
    assert_eq!(value_of(BIG, "LOW"), Some(untyped((-118).into())));
}

#[test]
fn an_int_converts_where_its_value_fits() {
    use cyallo_air::prim::Prim;
    assert_eq!(value_of(BIG, "T8"), Some(int(16, Prim::U8)));
    assert_eq!(value_of(BIG, "L"), Some(int(-118, Prim::I64)));
    assert_eq!(value_of(BIG, "C"), Some(Value::Bool(true)));
}

#[test]
fn a_big_literal_runs_as_written() {
    let source = "const A = 340282366920938463463374607431768211456 + 1; const B = 0x1_0000_0000_0000_0000 * 2;";
    let a = (dashu_int::IBig::ONE << 128) + dashu_int::IBig::ONE;
    assert_eq!(value_of(source, "A"), Some(untyped(a)));
    assert_eq!(
        value_of(source, "B"),
        Some(untyped(dashu_int::IBig::ONE << 65))
    );
}

#[test]
fn dividing_an_int_by_zero_panics_where_it_happens() {
    let found = errors("const Z = 0; const D = (1 << 100) / Z;");
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("divided by zero"), "{found:?}");
}

#[test]
fn values_in_memory_read_back() {
    use cyallo_air::prim::Prim;
    let source = format!(
        "{POINT}
        const Shape = enum {{ Dot, Line: (i64, i64) }};
        fn squares(n: usize) -> [4]u16 {{
            let mut out = [0u16; 4];
            let mut i = 0;
            while i < n {{ out[i] = (i * i).truncate_into(); i += 1; }}
            out
        }}
        const A: [4]u16 = squares(4);
        const P: Point = Point {{ x: -1, y: 2 }};
        const L: Shape = Shape::Line((5, 6));
        const D: Shape = Shape::Dot;
        const Ps: [2]Point = [P, Point {{ x: 7, y: 8 }}];
        const Sum: i64 = Ps[1].y + P.x;"
    );
    assert_eq!(
        value_of(&source, "A"),
        Some(Value::Array(
            [0, 1, 4, 9].map(|n| int(n, Prim::U16)).to_vec()
        ))
    );
    let point = |x, y| Value::Record(vec![int(x, Prim::I64), int(y, Prim::I64)]);
    assert_eq!(value_of(&source, "P"), Some(point(-1, 2)));
    assert_eq!(
        value_of(&source, "L"),
        Some(Value::Variant {
            index: 1,
            payload: Box::new(Value::Tuple(vec![int(5, Prim::I64), int(6, Prim::I64)])),
        })
    );
    assert_eq!(
        value_of(&source, "D"),
        Some(Value::Variant {
            index: 0,
            payload: Box::new(Value::Unit),
        })
    );
    assert_eq!(
        value_of(&source, "Ps"),
        Some(Value::Array(vec![point(-1, 2), point(7, 8)]))
    );
    assert_eq!(value_of(&source, "Sum"), Some(int(7, Prim::I64)));
}

#[test]
fn a_type_fn_that_compares_types_runs() {
    let source = "
        fn Bigger(const T: type) -> type { if T == u8 { u16 } else { T } }
        fn f() {
            let a: Bigger(u8) = 300;
            let b: Bigger(i64) = -1;
            let c: Bigger(u8) = 70000;
        }
    ";
    let found = errors(source);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("`u16`"), "{found:?}");
}

#[test]
fn a_type_fn_builds_a_type_from_its_arguments() {
    // `[N]u8` names `N`, so the run gives a description, which checking
    // fills in with the call's arguments (Q44.8).
    let source = "
        fn Buf(const N: usize) -> type { if N > 3 { [N]u8 } else { u8 } }
        fn f() {
            let a: Buf(4) = [1, 2, 3, 4];
            let b: Buf(2) = 7;
            let c: Buf(5) = [1, 2];
        }
    ";
    let found = errors(source);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("found `[2]u8`"), "{found:?}");
}

#[test]
fn comparing_with_a_generic_parameter_is_stuck() {
    // `T == u8` isn't known until `T` is: the call stays unexpanded, with
    // no error, and each instance decides it.
    let source = "
        fn Bigger(const T: type) -> type { if T == u8 { u16 } else { T } }
        fn g(T: type)(x: Bigger(T)) -> Bigger(T) { x }
    ";
    assert_eq!(errors(source), Vec::<String>::new());
}

#[test]
fn expressions_written_in_types_run() {
    let source = "
        const N: usize = 3;
        fn Buf(const n: usize) -> type { if n > 0 { [n]u8 } else { u8 } }
        fn f() {
            let a: [N + 1]u8 = [1, 2, 3, 4];
            let b: Buf(2 + 2) = [1, 2, 3, 4];
            let c: [N * 2]u8 = [1];
        }
    ";
    let found = errors(source);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("found `[1]u8`"), "{found:?}");
}

#[test]
fn a_type_const_computes() {
    let source = "
        const Side = 4;
        const Small: type = if Side > 10 { i64 } else { i8 };
        fn f() { let s: Small = 200; }
    ";
    let found = errors(source);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("i8"), "{found:?}");
}
