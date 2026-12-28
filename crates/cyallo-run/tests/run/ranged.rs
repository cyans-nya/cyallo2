//! Ranged integers (Q61): arithmetic stays in the range or overflows.

use super::*;

const DECLS: &str = "const Percent = u8 in 0..=100; \
     const Small = i8 in -3..=3; \
     fn NonZero(const T: type) -> type { T in 1.. } ";

/// What `body` gives as a `main` that returns `ret`: interpreted, and with
/// the baseline JIT and the shadow checks on.
fn ran(ret: &str, body: &str) -> Result<String, Trap> {
    let source = format!("{DECLS} proc main() -> {ret} {{ {body} }}");
    let result = |limits| match run_with(&source, limits) {
        Ok(ran) => match ran.result {
            Returned::Value(value) => Ok(value),
            other => panic!("{other:?}: {source}"),
        },
        Err(RunError::Trap(trap)) => Err(trap),
        Err(other) => panic!("{other:?}: {source}"),
    };
    let plain = result(Limits::default());
    let jit = result(Limits {
        jit: true,
        ..Limits::default()
    });
    assert_eq!(plain, jit, "{source}");
    plain
}

fn value(text: &str) -> Result<String, Trap> {
    Ok(text.to_owned())
}

#[test]
fn a_result_outside_the_range_overflows() {
    for (body, want) in [
        (
            "let a: Percent = 60; let b: Percent = 40; a + b",
            value("100"),
        ),
        (
            "let a: Percent = 60; let b: Percent = 41; a + b",
            Err(Trap::Overflow),
        ),
        (
            "let a: Percent = 1; let b: Percent = 2; a - b",
            Err(Trap::Overflow),
        ),
        ("let a: Percent = 10; a * 10", value("100")),
        ("let a: Percent = 10; a * 11", Err(Trap::Overflow)),
        ("let mut a: Percent = 99; a += 1; a", value("100")),
        ("let mut a: Percent = 100; a += 1; a", Err(Trap::Overflow)),
        ("let a: Percent = 7; a / 2 + a % 4", value("6")),
        (
            "let a: Percent = 7; let b: Percent = 0; a / b",
            Err(Trap::DivideByZero),
        ),
    ] {
        assert_eq!(ran("Percent", body), want, "{body}");
    }
    assert_eq!(ran("Small", "let a: Small = -3; -a"), value("3"));
    assert_eq!(
        ran("i8 in -4..=3", "let a: i8 in -4..=3 = -4; -a"),
        Err(Trap::Overflow)
    );
    assert_eq!(
        ran("NonZero(u64)", "let a: NonZero(u64) = 5; a - 5"),
        Err(Trap::Overflow)
    );
    assert_eq!(
        ran(
            "NonZero(u64)",
            "let a: NonZero(u64) = 18446744073709551615; a - 1"
        ),
        value("18446744073709551614")
    );
}

#[test]
fn a_field_and_a_reference_are_checked_too() {
    let put = "const R = record { p: Percent }; let mut r = R { p: 90 };";
    assert_eq!(
        ran("Percent", &format!("{put} r.p += 10; r.p")),
        value("100")
    );
    assert_eq!(
        ran("Percent", &format!("{put} r.p += 11; r.p")),
        Err(Trap::Overflow)
    );
    let through = |by: u8| format!("let mut a: Percent = 90; let p = &mut a; p.* += {by}; a");
    assert_eq!(ran("Percent", &through(10)), value("100"));
    assert_eq!(ran("Percent", &through(11)), Err(Trap::Overflow));
}

#[test]
fn a_generic_routine_checks_the_range_it_is_given() {
    let source = |by: u8| {
        format!(
            "use core::ops::{{Add, AddAssign, Neg}}; {DECLS}
             fn sum[T: Add(T)](a: T, b: T) -> T::Output {{ a + b }}
             proc bump[T: AddAssign(T)](a: &mut T, b: T) {{ a.* += b; }}
             fn less[T: PartialOrd + Copy](a: T, b: T) -> bool {{ a < b }}
             proc main() -> Percent {{
                 let mut a: Percent = 50;
                 bump(&mut a, {by});
                 if less(a, 50) {{ return 0; }}
                 sum(a, 40)
             }}"
        )
    };
    let result = |by| match run_with(&source(by), Limits::default()) {
        Ok(ran) => Ok(ran.result),
        Err(RunError::Trap(trap)) => Err(trap),
        Err(other) => panic!("{other:?}"),
    };
    assert_eq!(result(10), Ok(Returned::Value("100".to_owned())));
    assert_eq!(result(11), Err(Trap::Overflow));
    assert_eq!(result(51), Err(Trap::Overflow));
}

#[test]
fn conversions_check_the_range() {
    let got = |from: &str, to: &str| {
        format!(
            "let n = {from}; let r: Result({to}, core::convert::TryFromNumberError) = \
             n.try_into(); match r {{ Ok(v) => v as i64, Err(_) => -99 }}"
        )
    };
    for (from, to, want) in [
        ("100u32", "Percent", "100"),
        ("101u32", "Percent", "-99"),
        ("356u32", "Percent", "-99"),
        ("-1i64", "Percent", "-99"),
        ("-3i64", "Small", "-3"),
        ("-4i64", "Small", "-99"),
        ("4u64", "Small", "-99"),
        ("2.0f64", "Small", "2"),
        ("2.5f64", "Small", "-99"),
        ("0u8", "NonZero(u16)", "-99"),
        ("7u8", "NonZero(u16)", "7"),
    ] {
        assert_eq!(ran("i64", &got(from, to)), value(want), "{from} to {to}");
    }
    assert_eq!(
        ran(
            "i64",
            "let a: Small = -3; let b: i64 = a.into(); let c: i16 in -3..=9 = a.into(); \
             let d = i32::from(a) as i64; b + (c as i64) + d"
        ),
        value("-9")
    );
}

#[test]
fn a_loop_the_jit_translates_overflows_at_the_end() {
    let body = |last: u32| {
        format!(
            "let mut n: u32 in 0..=5000 = 0; let mut i = 0u32; \
             while i < {last} {{ n += 1; i += 1; }} n as u32"
        )
    };
    assert_eq!(ran("u32", &body(5000)), value("5000"));
    assert_eq!(ran("u32", &body(5001)), Err(Trap::Overflow));
}

/// What an operator gives exactly, or near enough where that is past every
/// type; `None` for a zero divisor.
type Exact = fn(i128, i128) -> Option<i128>;

/// The operators a ranged integer has.
const OPERATORS: [(&str, Exact); 5] = [
    ("+", i128::checked_add),
    ("-", i128::checked_sub),
    ("*", |a, b| Some(a.saturating_mul(b))),
    ("/", i128::checked_div),
    ("%", i128::checked_rem),
];

#[test]
fn every_result_on_a_narrow_range_is_exact_or_traps() {
    exact_or_trap([("u8 in 0..=100", 0, 100), ("u8 in 200..", 200, 255)]);
}

#[test]
fn every_result_on_a_narrow_signed_range_is_exact_or_traps() {
    exact_or_trap([("i8 in -3..=3", -3, 3), ("i8 in ..=-1", -128, -1)]);
}

#[test]
fn every_result_on_a_32_bit_range_is_exact_or_traps() {
    exact_or_trap([
        ("i32 in -5..", -5, i128::from(i32::MAX)),
        ("u32 in 1..", 1, i128::from(u32::MAX)),
    ]);
}

#[test]
fn every_result_on_a_64_bit_range_is_exact_or_traps() {
    exact_or_trap([
        ("u64 in 0..=1000", 0, 1000),
        ("u64 in 1..", 1, i128::from(u64::MAX)),
    ]);
}

#[test]
fn every_result_on_a_64_bit_signed_range_is_exact_or_traps() {
    exact_or_trap([
        ("i64 in ..=5", i128::from(i64::MIN), 5),
        ("i64 in -9..=9", -9, 9),
    ]);
}

/// Tries every operator on each range at its ends and around 0, since
/// lowering leaves out the checks a range makes needless.
fn exact_or_trap<const N: usize>(ranges: [(&str, i128, i128); N]) {
    for (ty, first, last) in ranges {
        let mut values = vec![first, first + 1, -1, 0, 1, 2, last - 1, last];
        values.retain(|v| (first..=last).contains(v));
        values.sort_unstable();
        values.dedup();
        for (op, exact) in OPERATORS {
            // Every pair that gives a value in one program; of those that
            // don't, the least and greatest result and a zero divisor.
            let mut checks = String::new();
            let mut outside = Vec::new();
            for (a, b) in values
                .iter()
                .flat_map(|&a| values.iter().map(move |&b| (a, b)))
            {
                match exact(a, b) {
                    // As in Rust, the division `%` does overflows here.
                    Some(_) if (op, a, b) == ("%", i128::from(i64::MIN), -1) => {}
                    Some(value) if (first..=last).contains(&value) => {
                        checks += &format!("&& same({a}, {b}, {value}) ");
                    }
                    result => outside.push((result, a, b)),
                }
            }
            outside.sort_unstable();
            let zero = outside.iter().find(|o| o.0.is_none()).copied();
            outside.retain(|o| o.0.is_some());
            let traps = [zero, outside.first().copied(), outside.last().copied()];
            let decls = format!(
                "const R = {ty}; fn same(a: R, b: R, want: R) -> bool {{ \
                     let mut c = a; c {op}= b; a {op} b == want && c == want }}"
            );
            let run = |body: &str, shadow| {
                let source = format!("{decls} proc main() -> bool {{ {body} }}");
                let limits = Limits {
                    shadow,
                    ..Limits::default()
                };
                match run_with(&source, limits) {
                    Ok(ran) => Ok(ran.result),
                    Err(RunError::Trap(trap)) => Err(trap),
                    Err(other) => panic!("{other:?}: {source}"),
                }
            };
            for shadow in [false, true] {
                assert_eq!(
                    run(&format!("true {checks}"), shadow),
                    Ok(Returned::Value("true".to_owned())),
                    "{ty} {op}, shadow: {shadow}"
                );
                for (result, a, b) in traps.into_iter().flatten() {
                    let want = match result {
                        Some(_) => Trap::Overflow,
                        None => Trap::DivideByZero,
                    };
                    assert_eq!(
                        run(&format!("same({a}, {b}, {last})"), shadow),
                        Err(want),
                        "{a} {op} {b} on {ty}, shadow: {shadow}"
                    );
                }
            }
        }
    }
}
