//! Cyallo programs, lowered from MIR to bytecode and run.

#[path = "run/owned.rs"]
mod owned;
#[path = "run/shadow.rs"]
mod shadow;

use cyallo_air::{MemoryLoader, Options, Program, analyze, load_with_core};
use cyallo_bytecode::encode::Arg;
use cyallo_bytecode::lower::{Lowered, lower};
use cyallo_bytecode::{AREA_ALIGN, Function, Module, Op, StackMaps, Trace};
use cyallo_interp::{BUDGET_FACTOR, LoadError, Memory, Runtime, RuntimeRoutine, Trap, Vm};
#[path = "run/checks.rs"]
mod checks;
#[path = "run/data.rs"]
mod data;
#[path = "run/inlining.rs"]
mod inlining;
#[path = "run/jit.rs"]
mod jit;

/// Loads `source` as `main.ya`, checks it, and lowers what it can.
fn lowered(source: &str) -> (Program, Lowered) {
    let loader = MemoryLoader::new().file("main.ya", source);
    let (program, root) = load_with_core(&loader, "main.ya", Options::default());
    root.expect("the entry file loads");
    let analysis = analyze(&program).expect("a thread starts");
    let problems: Vec<String> = analysis
        .errors
        .iter()
        .filter(|e| !e.is_warning())
        .filter(|e| {
            e.place()
                .is_some_and(|(f, _)| program.file(f).path == "main.ya")
        })
        .map(|e| e.display(&program, &analysis.types).to_string())
        .collect();
    assert_eq!(problems, Vec::<String>::new(), "the program checks");
    let mir = cyallo_mir::build(&program, &analysis, std::alloc::Global).expect("a thread starts");
    let main = program
        .files
        .iter()
        .position(|f| f.path == "main.ya")
        .map(|i| cyallo_air::FileId(i as u32))
        .expect("main.ya is loaded");
    let lowered = lower(&program, &analysis, &mir, Some(&[main])).expect("it has no errors");
    (program, lowered)
}

/// Calls `name` in `source` with `args`.
fn run(source: &str, name: &str, args: &[u64]) -> Result<Vec<u64>, Trap> {
    let (_, lowered) = lowered(source);
    assert_eq!(
        lowered
            .errors
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        Vec::<String>::new(),
        "everything lowers"
    );
    let function = lowered
        .module
        .function(name)
        .expect("the function is lowered");
    let mut vm = Vm::new(&lowered.module).expect("the bytecode verifies");
    vm.call(function, args)
}

/// An `i64` as a register holds it.
fn i(value: i64) -> u64 {
    value as u64
}

#[test]
fn recursion_and_branches() {
    let fib = "fn fib(n: i64) -> i64 { if n < 2 { n } else { fib(n - 1) + fib(n - 2) } }";
    assert_eq!(run(fib, "fib", &[20]), Ok(vec![6765]));
    let abs = "fn abs(x: i64) -> i64 { if x < 0 { -x } else { x } }";
    assert_eq!(run(abs, "abs", &[i(-42)]), Ok(vec![42]));
}

#[test]
fn loops_charge_the_budget() {
    let source = "fn sum(n: i64) -> i64 {
                      let mut total: i64 = 0;
                      let mut i: i64 = 0;
                      while i < n { total += i; i += 1; }
                      total
                  }";
    let (_, lowered) = lowered(source);
    let mut vm = Vm::new(&lowered.module).expect("the bytecode verifies");
    let sum = lowered.module.function("sum").expect("lowered");
    assert_eq!(vm.call(sum, &[100_000]), Ok(vec![4_999_950_000]));
    // The loop ran its budget out many times; each was a poll and a request
    // to tier up.
    assert!(vm.stats.interrupts > 100, "{:?}", vm.stats);
}

/// A function's full budget: its size times [`BUDGET_FACTOR`].
fn full_budget(f: &Function) -> u64 {
    f.code.len() as u64 * BUDGET_FACTOR.unsigned_abs()
}

#[test]
fn a_work_limit_stops_a_run_that_goes_on() {
    let source = "fn spin() -> i64 { let mut i: i64 = 0; loop { i = i & 7; } }";
    let (_, lowered) = lowered(source);
    let spin = lowered.module.function("spin").expect("lowered");
    let budget = full_budget(&lowered.module.functions[spin as usize]);
    let limit = 50 * budget;
    let mut vm = Vm::new(&lowered.module)
        .expect("the bytecode verifies")
        .with_work_limit(limit);
    assert_eq!(vm.call(spin, &[]), Err(Trap::WorkLimit));
    // Each interrupt counts one budget's work, and the one that goes past
    // the limit stops the run.
    assert_eq!(vm.stats.interrupts, 51);
    assert_eq!(vm.stats.work, 51 * budget);
    // The limit is per call.
    assert_eq!(vm.call(spin, &[]), Err(Trap::WorkLimit));
}

#[test]
fn tuples_and_records_split_into_registers() {
    let source = "const Point = record { x: i32, y: i32 };
                  fn swap(p: (i64, bool)) -> (bool, i64) { (p.1, p.0) }
                  fn add(a: Point, b: Point) -> Point { Point{ y: a.y + b.y, x: a.x + b.x } }
                  fn length2(a: Point) -> i32 {
                      let b = Point{ x: a.x, y: a.y };
                      let p = add(a, b);
                      p.x * p.x + p.y * p.y
                  }";
    assert_eq!(run(source, "swap", &[7, 1]), Ok(vec![1, 7]));
    assert_eq!(run(source, "add", &[1, 2, 10, 20]), Ok(vec![11, 22]));
    assert_eq!(run(source, "length2", &[3, 4]), Ok(vec![100]));
}

#[test]
fn arithmetic_traps_as_the_type_says() {
    let source = "fn add8(a: i8, b: i8) -> i8 { a + b }
                  fn sub_u(a: u32, b: u32) -> u32 { a - b }
                  fn div(a: i64, b: i64) -> i64 { a / b }
                  fn min_div(a: i32) -> i32 { a / -1 }
                  fn shift(a: u8, b: u8) -> u8 { a << b }";
    assert_eq!(run(source, "add8", &[100, 27]), Ok(vec![127]));
    assert_eq!(run(source, "add8", &[100, 28]), Err(Trap::Overflow));
    assert_eq!(run(source, "add8", &[i(-100), i(-28)]), Ok(vec![i(-128)]));
    assert_eq!(run(source, "sub_u", &[1, 2]), Err(Trap::Overflow));
    assert_eq!(run(source, "div", &[7, 0]), Err(Trap::DivideByZero));
    assert_eq!(
        run(source, "min_div", &[i(i64::from(i32::MIN))]),
        Err(Trap::Overflow)
    );
    assert_eq!(run(source, "shift", &[1, 7]), Ok(vec![128]));
    assert_eq!(run(source, "shift", &[1, 8]), Err(Trap::ShiftOverflow));
}

#[test]
/// `as` widens, `truncate_into` keeps the low bits, and `try_from` gives
/// `Err` where the value isn't exactly one of the target's (Q47).
fn conversions_widen_truncate_and_check() {
    let source = "fn to_u8(x: i64) -> u8 { x.truncate_into() }
                  fn to_i8(x: u32) -> i8 { x.truncate_into() }
                  fn to_i32(x: f64) -> i32 { match i32::try_from(x) { Ok(v) => v, Err(_) => -1 } }
                  fn to_u8_checked(x: i64) -> i32 {
                      match u8::try_from(x) { Ok(v) => v as i32, Err(_) => -1 }
                  }
                  fn to_f64(x: i32) -> f64 { x as f64 }
                  fn widen(x: i8) -> i64 { x as i64 }";
    assert_eq!(run(source, "to_u8", &[i(-1)]), Ok(vec![255]));
    assert_eq!(run(source, "to_i8", &[200]), Ok(vec![i(-56)]));
    assert_eq!(run(source, "to_i32", &[2.0f64.to_bits()]), Ok(vec![2]));
    for x in [2.5, 1e20, f64::NAN] {
        assert_eq!(run(source, "to_i32", &[x.to_bits()]), Ok(vec![i(-1)]));
    }
    assert_eq!(run(source, "to_u8_checked", &[200]), Ok(vec![200]));
    assert_eq!(run(source, "to_u8_checked", &[300]), Ok(vec![i(-1)]));
    assert_eq!(run(source, "to_u8_checked", &[i(-1)]), Ok(vec![i(-1)]));
    assert_eq!(
        run(source, "to_f64", &[i(-3)]),
        Ok(vec![(-3.0f64).to_bits()])
    );
    assert_eq!(run(source, "widen", &[i(-1)]), Ok(vec![i(-1)]));
}

#[test]
fn floats_bools_and_chars() {
    let source = "fn hyp(a: f64, b: f64) -> f64 { a * a + b * b }
                  fn half(a: f32) -> f32 { a / 2.0 }
                  fn xor(a: bool, b: bool) -> bool { a != b }
                  fn either(a: bool, b: bool) -> bool { a || b }
                  fn lower(c: char) -> bool { c >= 'a' && c <= 'z' }";
    assert_eq!(
        run(source, "hyp", &[3.0f64.to_bits(), 4.0f64.to_bits()]),
        Ok(vec![25.0f64.to_bits()])
    );
    assert_eq!(
        run(source, "half", &[u64::from(5.0f32.to_bits())]),
        Ok(vec![u64::from(2.5f32.to_bits())])
    );
    assert_eq!(run(source, "xor", &[1, 0]), Ok(vec![1]));
    assert_eq!(run(source, "either", &[0, 1]), Ok(vec![1]));
    assert_eq!(run(source, "lower", &[u64::from('q')]), Ok(vec![1]));
    assert_eq!(run(source, "lower", &[u64::from('Q')]), Ok(vec![0]));
}

#[test]
fn a_match_on_integers() {
    // MIR tests each value in turn; a jump table may come later.
    let source = "fn grade(n: i32) -> i32 {
                      match n { 0 => 10, 1 | 2 => 20, -5 => 50, _ => 0 }
                  }";
    let (_, lowered) = lowered(source);
    assert_eq!(lowered.errors, Vec::new());
    let mut vm = Vm::new(&lowered.module).expect("the bytecode verifies");
    let grade = lowered.module.function("grade").expect("lowered");
    for (n, want) in [(0, 10), (1, 20), (2, 20), (-5, 50), (7, 0)] {
        assert_eq!(vm.call(grade, &[i(n)]), Ok(vec![i(want)]), "{n}");
    }
}

#[test]
fn what_is_not_lowered_yet_says_why() {
    let source = "fn first(s: rc string) -> rc string { s }
                  fn uses_first(s: rc string) -> rc string { first(s) }
                  fn fine(n: i32) -> i32 { n + 1 }";
    let (_, lowered) = lowered(source);
    let errors: Vec<String> = lowered.errors.iter().map(ToString::to_string).collect();
    assert_eq!(
        errors,
        [
            "`first` isn't lowered to bytecode yet: it uses a value of type `rc string`",
            "`uses_first` isn't lowered to bytecode yet: it uses a value of type `rc string`",
        ]
    );
    assert!(lowered.module.function("fine").is_some());
}

#[test]
fn text_literals_are_read_only_data() {
    let source = r#"fn len_of() -> usize { "héllo".len() }
                  fn tail_is_world() -> bool { let s = "héllo, world"; &s[8..] == "world" }
                  fn differs() -> bool { "héllo" != "hello" }
                  fn second_byte() -> u8 { "héllo".as_bytes()[1] }
                  fn cut(a: usize, b: usize) -> usize { let s = "héllo"; s[a..b].len() }
                  fn boundary(i: usize) -> bool { "héllo".is_char_boundary(i) }
                  fn pair() -> [2]i64 { [2, 3] }"#;
    assert_eq!(run(source, "len_of", &[]), Ok(vec![6]));
    assert_eq!(run(source, "tail_is_world", &[]), Ok(vec![1]));
    assert_eq!(run(source, "differs", &[]), Ok(vec![1]));
    assert_eq!(run(source, "second_byte", &[]), Ok(vec![0xC3]));
    assert_eq!(run(source, "cut", &[1, 3]), Ok(vec![2]));
    assert_eq!(run(source, "cut", &[0, 6]), Ok(vec![6]));
    assert_eq!(run(source, "cut", &[2, 3]), Err(Trap::CharBoundary));
    assert_eq!(run(source, "cut", &[0, 2]), Err(Trap::CharBoundary));
    assert_eq!(run(source, "cut", &[0, 7]), Err(Trap::OutOfBounds));
    assert_eq!(run(source, "boundary", &[1]), Ok(vec![1]));
    assert_eq!(run(source, "boundary", &[2]), Ok(vec![0]));
    assert_eq!(run(source, "boundary", &[6]), Ok(vec![1]));
    assert_eq!(run(source, "boundary", &[7]), Ok(vec![0]));

    let (_, lowered) = lowered(source);
    let data = &lowered.module.data;
    // Each distinct literal is kept once.
    let distinct = ["héllo", "héllo, world", "world", "hello"];
    assert_eq!(data.len(), distinct.iter().map(|s| s.len()).sum::<usize>());
    // A result in memory is left at the bottom of the frame block, where
    // the host reads it through its address.
    let mut vm = Vm::new(&lowered.module).expect("the bytecode verifies");
    let pair = lowered.module.function("pair").expect("lowered");
    let at = vm.call(pair, &[]).expect("it runs")[0];
    assert_eq!(at % u64::from(AREA_ALIGN), 0);
    let bytes: Vec<u8> = [2i64, 3].iter().flat_map(|x| x.to_le_bytes()).collect();
    assert_eq!(vm.memory().bytes(at, 16), Ok(&bytes[..]));
}

#[test]
fn a_utf16_literal_is_kept_as_16_bit_units() {
    let source = r#"fn wide() { let s: &utf16 = "hé"; }"#;
    let (_, lowered) = lowered(source);
    assert_eq!(lowered.errors, Vec::new());
    let units: Vec<u8> = "hé".encode_utf16().flat_map(u16::to_le_bytes).collect();
    assert_eq!(*lowered.module.data, *units);
}

#[test]
fn display_writes_into_a_plain_buffer() {
    // A `fn` formats into plain data; the floats go through intrinsics.
    let source = r#"use core::fmt::{Display, Result, Write};
        const Buf = record { bytes: [64]u8, len: usize };
        impl Write for Buf {
            fn write_str(&mut self, s: &utf8) -> Result {
                for b in s.as_bytes() { self.bytes[self.len] = b.*; self.len += 1; }
                Ok(())
            }
        }
        fn shows[T: Display + ?Sized](value: &T, want: &utf8) -> bool {
            let mut buf = Buf{ bytes: [0; 64], len: 0 };
            let _ = value.fmt(&mut buf);
            match utf8::from_bytes(&buf.bytes[..buf.len]) {
                Ok(text) => text == want,
                Err(_) => false,
            }
        }
        fn ints() -> bool {
            let min: i64 = -9223372036854775807 - 1;
            shows(&-42, "-42") && shows(&0u8, "0") && shows(&min, "-9223372036854775808")
                && shows(&18446744073709551615u64, "18446744073709551615")
        }
        fn others() -> bool {
            shows(&true, "true") && shows(&'é', "é") && shows("héllo", "héllo")
        }
        fn floats() -> bool {
            shows(&1.5f64, "1.5") && shows(&0.1f32, "0.1") && shows(&-0.0f64, "-0")
                && shows(&1e20f64, "100000000000000000000")
        }
        fn too_long() -> bool { shows(&1e300f64, "") }
        fn bad_bytes() -> usize {
            let bytes: [3]u8 = [104, 0xC3, 105];
            match utf8::from_bytes(&bytes) { Ok(_) => 99, Err(e) => e.valid_up_to }
        }"#;
    assert_eq!(run(source, "ints", &[]), Ok(vec![1]));
    assert_eq!(run(source, "others", &[]), Ok(vec![1]));
    assert_eq!(run(source, "floats", &[]), Ok(vec![1]));
    // The buffer is a plain array: writing past it traps.
    assert_eq!(run(source, "too_long", &[]), Err(Trap::OutOfBounds));
    assert_eq!(run(source, "bad_bytes", &[]), Ok(vec![1]));
    // The natives of `core` it reaches are stubs of `br.call.intr`.
    let (_, lowered) = lowered(source);
    let mut intrinsics: Vec<&str> = lowered.module.intrinsics.iter().map(|p| &**p).collect();
    intrinsics.sort_unstable();
    assert_eq!(
        intrinsics,
        [
            "core::fmt::format_f32",
            "core::fmt::format_f64",
            "core::utf8::utf8::from_bytes"
        ]
    );
}

#[test]
fn a_missing_intrinsic_is_a_load_error() {
    let stub = assembled(0, |asm| {
        asm.emit(Op::BrCallIntr, &[Arg::Intrinsic(0)]);
    });
    let module = Module {
        functions: vec![stub],
        intrinsics: Box::new(["core::nowhere".into()]),
        ..Module::default()
    };
    assert!(matches!(Vm::new(&module), Err(LoadError::NoIntrinsic(p)) if &*p == "core::nowhere"));
    // A stub whose frame isn't the intrinsic's: `format_f64` takes two
    // registers and gives one.
    let stub = assembled(0, |asm| {
        asm.emit(Op::BrCallIntr, &[Arg::Intrinsic(0)]);
    });
    let module = Module {
        functions: vec![stub],
        intrinsics: Box::new(["core::fmt::format_f64".into()]),
        ..Module::default()
    };
    assert!(matches!(
        Vm::new(&module),
        Err(LoadError::IntrinsicFrame(_))
    ));
}

#[test]
fn arrays_are_built_indexed_and_written() {
    let source = "fn sum() -> i64 {
                      let xs: [4]i64 = [1, 2, 3, 4];
                      let mut total: i64 = 0;
                      let mut i: usize = 0;
                      while i < 4 { total = total + xs[i]; i = i + 1; }
                      total
                  }
                  fn bytes() -> i64 {
                      let mut xs: [5]u8 = [0; 5];
                      xs[2] = 200;
                      xs[4] = 7;
                      xs[2] as i64 + xs[4] as i64 + xs[0] as i64
                  }
                  fn grid() -> i64 {
                      let mut g: [3][2]i64 = [[1; 2]; 3];
                      g[2][1] = 40;
                      g[2][1] + g[0][0]
                  }
                  fn at(i: usize) -> i64 {
                      let xs: [3]i64 = [10, 20, 30];
                      xs[i]
                  }";
    assert_eq!(run(source, "sum", &[]), Ok(vec![10]));
    assert_eq!(run(source, "bytes", &[]), Ok(vec![207]));
    assert_eq!(run(source, "grid", &[]), Ok(vec![41]));
    assert_eq!(run(source, "at", &[2]), Ok(vec![30]));
    assert_eq!(run(source, "at", &[3]), Err(Trap::OutOfBounds));
}

#[test]
fn arrays_pass_by_value_and_by_reference() {
    let source = "fn rev(xs: [3]i64) -> [3]i64 { [xs[2], xs[1], xs[0]] }
                  fn digits() -> i64 {
                      let ys = rev([1, 2, 3]);
                      ys[0] * 100 + ys[1] * 10 + ys[2]
                  }
                  fn set(xs: &mut [3]i64, i: usize, v: i64) { xs[i] = v; }
                  fn through() -> i64 {
                      let mut xs: [3]i64 = [0; 3];
                      set(&mut xs, 1, 9);
                      xs[1] + xs[0]
                  }
                  fn untouched() -> i64 {
                      let xs: [3]i64 = [1, 2, 3];
                      let ys = rev(xs);
                      xs[0] * 10 + ys[0]
                  }";
    assert_eq!(run(source, "digits", &[]), Ok(vec![321]));
    assert_eq!(run(source, "through", &[]), Ok(vec![9]));
    assert_eq!(run(source, "untouched", &[]), Ok(vec![13]));
}

#[test]
fn slices_carry_their_length() {
    let source = "fn total(xs: &[]i64) -> i64 {
                      let mut sum: i64 = 0;
                      for x in xs.iter() { sum = sum + x.*; }
                      sum
                  }
                  fn fill(xs: &mut []i64, v: i64) {
                      let mut i: usize = 0;
                      while i < xs.len() { xs[i] = v + i.truncate_into(); i = i + 1; }
                  }
                  fn second(xs: &[]i64) -> i64 {
                      match xs.get(1) { Option::Some(x) => x.*, Option::None => -1 }
                  }
                  fn last(bs: &[]u8) -> u8 { bs[bs.len() - 1] }
                  fn rows(rs: &[][2]i64) -> i64 { rs[1][0] * 10 + rs.len().truncate_into() }
                  fn at(xs: &[]i64, i: usize) -> i64 { xs[i] }
                  fn sums() -> i64 {
                      let mut xs: [4]i64 = [0; 4];
                      fill(&mut xs, 1);
                      total(&xs) * 10 + xs.len().truncate_into()
                  }
                  fn seconds() -> i64 {
                      let xs: [2]i64 = [5, 6];
                      let none: [0]i64 = [];
                      second(&xs) * 10 + second(&none)
                  }
                  fn bytes() -> u8 { let bs: [3]u8 = [7, 8, 9]; last(&bs) }
                  fn nested() -> i64 {
                      let rs: [3][2]i64 = [[1, 2], [3, 4], [5, 6]];
                      rows(&rs)
                  }
                  fn outside() -> i64 { let xs: [2]i64 = [1, 2]; at(&xs, 2) }";
    // 1 + 2 + 3 + 4 = 10, then the length, 4.
    assert_eq!(run(source, "sums", &[]), Ok(vec![104]));
    assert_eq!(run(source, "seconds", &[]), Ok(vec![i(59)]));
    assert_eq!(run(source, "bytes", &[]), Ok(vec![9]));
    assert_eq!(run(source, "nested", &[]), Ok(vec![33]));
    assert_eq!(run(source, "outside", &[]), Err(Trap::OutOfBounds));
}

#[test]
fn slices_are_cut_by_ranges() {
    let source = "fn sum(xs: &[]i64) -> i64 {
                      let mut s: i64 = 0;
                      for x in xs { s = s + x.*; }
                      s
                  }
                  fn tail(xs: &[]u8) -> &[]u8 { &xs[1..] }
                  fn parts() -> i64 {
                      let xs: [5]i64 = [1, 2, 3, 4, 5];
                      let r = 3..5;
                      sum(&xs[1..3]) * 10000 + sum(&xs[..=1]) * 1000 + sum(&xs[r]) * 10
                          + sum(&xs[..]) - 15 + sum(&xs[2..2])
                  }
                  fn tails() -> u8 {
                      let bs: [4]u8 = [1, 2, 3, 4];
                      let t = tail(tail(&bs));
                      t[0] * 10 + t[1]
                  }
                  fn zero(xs: &mut []i64) { xs[0] = 0; }
                  fn through() -> i64 {
                      let mut xs: [3]i64 = [1, 2, 3];
                      zero(&mut xs[1..]);
                      xs[1] * 10 + xs[2]
                  }
                  fn cut(start: usize, end: usize) -> usize {
                      let xs: [3]i64 = [1, 2, 3];
                      xs[start..end].len()
                  }
                  fn through_last() -> usize {
                      let xs: [3]i64 = [1, 2, 3];
                      let last: usize = 18446744073709551615;
                      xs[..=last].len()
                  }";
    assert_eq!(run(source, "parts", &[]), Ok(vec![53090]));
    assert_eq!(run(source, "tails", &[]), Ok(vec![34]));
    assert_eq!(run(source, "through", &[]), Ok(vec![3]));
    assert_eq!(run(source, "cut", &[1, 3]), Ok(vec![2]));
    assert_eq!(run(source, "cut", &[3, 3]), Ok(vec![0]));
    assert_eq!(run(source, "cut", &[2, 4]), Err(Trap::OutOfBounds));
    assert_eq!(run(source, "cut", &[2, 1]), Err(Trap::OutOfBounds));
    assert_eq!(run(source, "through_last", &[]), Err(Trap::Overflow));
}

#[test]
fn slice_references_move_as_two_words() {
    let source = "fn S('a) -> type { record { xs: &'a []i64, k: i64 } }
                  fn scaled(v: S('_)) -> i64 { v.xs[1] * v.k }
                  fn head(o: Option(&[]i64)) -> i64 {
                      match o { Option::Some(xs) => xs[0] + xs.len().truncate_into(), Option::None => 0 }
                  }
                  fn pass(xs: &[]i64) -> &[]i64 { xs }
                  fn in_record() -> i64 {
                      let xs: [2]i64 = [40, 1];
                      let v: S('_) = .{ xs: pass(&xs), k: 5 };
                      let w = &v;
                      scaled(S{ xs: w.xs, k: w.k })
                  }
                  fn in_enum() -> i64 {
                      let xs: [2]i64 = [40, 1];
                      let mut o: Option(&[]i64) = Option::Some(&xs);
                      let r = &mut o;
                      match r {
                          Option::Some(xs) => head(Option::Some(xs)),
                          Option::None => -1,
                      }
                  }";
    assert_eq!(run(source, "in_record", &[]), Ok(vec![5]));
    assert_eq!(run(source, "in_enum", &[]), Ok(vec![42]));
}

#[test]
fn values_in_memory_keep_their_layout() {
    // An enum in an array moves its payload by variant; a borrowed
    // scalar lives in the frame area; a tuple built from itself reads
    // every part before writing any.
    let source = "fn pick(xs: [2]Option(i64), i: usize) -> i64 {
                      match xs[i] { Option::Some(v) => v, Option::None => -1 }
                  }
                  fn options(i: usize) -> i64 {
                      let xs: [2]Option(i64) = [Option::Some(5), Option::None];
                      pick(xs, i)
                  }
                  fn bump(x: &mut i32) { x.* = x.* + 1; }
                  fn borrowed() -> i32 { let mut a: i32 = 41; bump(&mut a); a }
                  fn swap() -> i64 {
                      let mut t: (i64, i64) = (1, 2);
                      t = (t.1, t.0);
                      t.0 * 10 + t.1
                  }";
    assert_eq!(run(source, "options", &[0]), Ok(vec![5]));
    assert_eq!(run(source, "options", &[1]), Ok(vec![i(-1)]));
    assert_eq!(run(source, "borrowed", &[]), Ok(vec![42]));
    assert_eq!(run(source, "swap", &[]), Ok(vec![21]));
}

#[test]
fn deep_recursion_stops_at_the_stack_limit() {
    let source = "fn down(n: i64) -> i64 { if n == 0 { 0 } else { down(n - 1) } }";
    let (_, lowered) = lowered(source);
    let down = lowered.module.function("down").expect("lowered");
    let mut vm = Vm::new(&lowered.module)
        .expect("the bytecode verifies")
        .with_stack_limit(1_000);
    assert_eq!(vm.call(down, &[10]), Ok(vec![0]));
    assert_eq!(vm.call(down, &[100_000]), Err(Trap::StackOverflow));
}

#[test]
fn only_a_loop_s_back_edge_charges_the_budget() {
    // `fib` jumps back to its shared `ret`, which is no loop; `sum`'s
    // `while` closes one (Q39.9).
    let source = "fn fib(n: i64) -> i64 { if n < 2 { n } else { fib(n - 1) + fib(n - 2) } }
                  fn sum(n: i64) -> i64 {
                      let mut t: i64 = 0;
                      let mut i: i64 = 0;
                      while i < n { t += i; i += 1; }
                      t
                  }";
    let (_, lowered) = lowered(source);
    let text = |name: &str| {
        let f = lowered.module.function(name).expect("lowered") as usize;
        cyallo_bytecode::disasm::function(&lowered.module, &lowered.module.functions[f])
    };
    assert!(!text("fib").contains("br.loop"), "{}", text("fib"));
    assert_eq!(text("sum").matches("br.loop").count(), 1, "{}", text("sum"));
}

#[test]
fn a_ranged_operation_has_only_the_checks_it_needs() {
    // For each: the check of the operation's own type, and of the range.
    for (ty, value, own, range) in [
        ("u8 in 0..=100", "a + b", false, true),
        ("u8 in 0..=100", "a - b", false, true),
        ("u8 in 0..=100", "a * b", false, true),
        ("u8 in 0..=100", "a / b", true, false),
        ("u8 in 0..=100", "a % b", true, false),
        ("u8 in 1..=100", "a % b", true, true),
        ("i32 in -9..=9", "a * b", false, true),
        ("i8 in -3..=3", "-a", true, false),
        ("i8 in -4..=3", "-a", true, true),
        ("u64 in 0..=1000", "a * b", false, true),
        // The largest plus two is 1 once cut to 64 bits.
        ("u64 in 1..", "a + b", true, true),
        // Less than 1 by at most 1, or past the last by none.
        ("u64 in 1..", "a - 1", false, true),
        ("u64 in 1..", "a * 1", false, false),
        ("u64 in 1..", "a / 1", true, false),
    ] {
        let source = format!("const R = {ty}; fn f(a: R, b: R) -> R {{ {value} }}");
        let (_, lowered) = lowered(&source);
        let f = lowered.module.function("f").expect("lowered") as usize;
        let text = cyallo_bytecode::disasm::function(&lowered.module, &lowered.module.functions[f]);
        let math = text.matches("math.").count();
        assert_eq!(math, 1, "{ty}, {value}: {text}");
        assert_eq!(!text.contains("math.wrap."), own, "{ty}, {value}: {text}");
        assert_eq!(
            text.contains("trap.outside"),
            range,
            "{ty}, {value}: {text}"
        );
    }
}

#[test]
fn enums_are_built_and_matched() {
    let source = "fn first(o: Option(i32)) -> i32 { match o { Some(n) => n, None => 0 } }
                  fn some(n: i32) -> i32 { first(Some(n)) }
                  fn none() -> i32 { first(None) }";
    assert_eq!(run(source, "some", &[i(-7)]), Ok(vec![i(-7)]));
    assert_eq!(run(source, "none", &[]), Ok(vec![0]));
}

#[test]
fn references_reach_a_caller_s_registers() {
    let source = "const Point = record { x: i64, y: i64 };
                  fn bump(n: &mut i64) { n.* += 1; }
                  fn shift(p: &mut Point) { p.x += 10; bump(&mut p.y); }
                  fn twice(n: i64) -> i64 { let mut v = n; bump(&mut v); bump(&mut v); v }
                  fn moved(x: i64, y: i64) -> i64 {
                      let mut p = Point { x: x, y: y };
                      shift(&mut p);
                      p.x * 100 + p.y
                  }";
    assert_eq!(run(source, "twice", &[40]), Ok(vec![42]));
    assert_eq!(run(source, "moved", &[1, 2]), Ok(vec![1103]));
}

#[test]
fn generic_routines_run_once_per_type() {
    let source = "fn max[T: Ord](a: T, b: T) -> T { if a > b { a } else { b } }
                  fn wide(a: i64, b: i64) -> i64 { max(a, b) }
                  fn narrow(a: u8, b: u8) -> u8 { max(a, b) }";
    let (_, lowered) = lowered(source);
    let names: Vec<&str> = lowered
        .module
        .functions
        .iter()
        .map(|f| f.name.as_str())
        .collect();
    assert!(names.contains(&"max[i64]"), "{names:?}");
    assert!(lowered.module.function("max[u8]").is_some());
    assert_eq!(run(source, "wide", &[i(-3), 4]), Ok(vec![4]));
    assert_eq!(run(source, "narrow", &[200, 7]), Ok(vec![200]));
}

#[test]
fn trait_calls_pick_the_impl() {
    let source =
        "const Shape = trait { fn area(&self) -> i64; fn twice(&self) -> i64 { self.area() * 2 } };
                  const Square = record { side: i64 };
                  const Rect = record { w: i64, h: i64 };
                  impl Shape for Square { fn area(&self) -> i64 { self.side * self.side } }
                  impl Shape for Rect { fn area(&self) -> i64 { self.w * self.h } }
                  fn doubled[S: Shape](s: &S) -> i64 { s.twice() }
                  fn both(n: i64) -> i64 {
                      let sq = Square { side: n };
                      let r = Rect { w: n, h: 3 };
                      doubled(&sq) + doubled(&r)
                  }";
    assert_eq!(run(source, "both", &[5]), Ok(vec![80]));
}

#[test]
fn trait_objects_call_through_their_vtable() {
    // `same` returns `Self`, so it isn't in the vtable, and the slots
    // after it close up.
    let source = "const Named = trait { fn same(&self) -> Self; fn id(&self) -> i64; };
                  const Shape = trait: Named {
                      fn area(&self) -> i64;
                      fn twice(&self) -> i64 { self.area() * 2 }
                      fn grow(&mut self);
                  };
                  const Square = record { side: i64 };
                  const Rect = record { w: i64, h: i64 };
                  impl Named for Square {
                      fn same(&self) -> Square { Square { side: self.side } }
                      fn id(&self) -> i64 { 1 }
                  }
                  impl Named for Rect {
                      fn same(&self) -> Rect { Rect { w: self.w, h: self.h } }
                      fn id(&self) -> i64 { 2 }
                  }
                  impl Shape for Square {
                      fn area(&self) -> i64 { self.side * self.side }
                      fn grow(&mut self) { self.side = self.side + 1; }
                  }
                  impl Shape for Rect {
                      fn area(&self) -> i64 { self.w * self.h }
                      fn grow(&mut self) { self.w = self.w * 10; }
                  }
                  fn score(s: &dyn Shape) -> i64 { s.id() * 1000 + s.twice() }
                  proc grown(s: &mut dyn Shape) -> i64 { s.grow(); s.area() }
                  proc both(n: i64) -> i64 {
                      let mut sq = Square { side: n };
                      let mut r = Rect { w: n, h: 3 };
                      let a = grown(&mut sq) + grown(&mut r);
                      score(&sq) + score(&r) + a
                  }";
    // `sq` grows to 6 (area 36), `r` to 50 by 3 (area 150).
    let want = (1000 + 72) + (2000 + 300) + (36 + 150);
    assert_eq!(run(source, "both", &[5]), Ok(vec![want]));
}

#[test]
fn as_finds_a_trait_object_s_type_again() {
    let source = "const Shape = trait { fn area(&self) -> i64; };
                  const Square = record { side: i64 };
                  const Rect = record { w: i64, h: i64 };
                  impl Shape for Square { fn area(&self) -> i64 { self.side * self.side } }
                  impl Shape for Rect { fn area(&self) -> i64 { self.w * self.h } }
                  fn side(s: &dyn Shape) -> i64 {
                      match s as? &Square { Some(sq) => sq.side, None => -1 }
                  }
                  fn sides(n: i64) -> i64 {
                      let sq = Square { side: n };
                      let r = Rect { w: n, h: 3 };
                      side(&sq) * 100 + side(&r)
                  }";
    assert_eq!(run(source, "sides", &[7]), Ok(vec![699]));
}

#[test]
fn a_call_through_a_bad_vtable_traps() {
    // r1 = an index no vtable has; then a call through slot 0 of it.
    let bad_index = assembled(0, |asm| {
        asm.load(1, 7);
        asm.emit(
            Op::BrCallDyn,
            &[Arg::Reg(1), Arg::Imm(0), Arg::Reg(2), Arg::Imm(1)],
        );
    });
    // Vtable 0's slot 0 is this function, which takes no registers; the
    // call says it takes one.
    let bad_width = assembled(0, |asm| {
        asm.load(1, 0);
        asm.emit(
            Op::BrCallDyn,
            &[Arg::Reg(1), Arg::Imm(0), Arg::Reg(2), Arg::Imm(1)],
        );
    });
    let mut target = assembled(0, |_| {});
    target.returns = 0;
    let module = Module {
        functions: vec![bad_index, bad_width, target],
        vtables: Box::new([Box::new([2])]),
        captures: Box::new([0]),
        owned: Box::new([Box::default()]),
        ..Module::default()
    };
    let mut vm = Vm::new(&module).expect("the bytecode verifies");
    assert_eq!(vm.call(0, &[]), Err(Trap::BadVtable));
    assert_eq!(vm.call(1, &[]), Err(Trap::BadVtable));
}

#[test]
fn for_loops_over_ranges() {
    let source = "fn sum(n: i64) -> i64 { let mut t = 0; for i in 0..n { t += i; } t }
                  fn count(n: u32) -> usize { (0..n).count() }";
    assert_eq!(run(source, "sum", &[10]), Ok(vec![45]));
    assert_eq!(run(source, "count", &[7]), Ok(vec![7]));
}

#[test]
fn the_question_mark_returns_early() {
    let source = "fn inc(o: Option(i64)) -> Option(i64) { let v = o?; Some(v + 1) }
                  fn get(o: Option(i64)) -> i64 { o.unwrap_or(-1) }
                  fn some(n: i64) -> i64 { get(inc(Some(n))) }
                  fn none() -> i64 { get(inc(None)) }";
    assert_eq!(run(source, "some", &[41]), Ok(vec![42]));
    assert_eq!(run(source, "none", &[]), Ok(vec![i(-1)]));
}

#[test]
fn comparisons_through_ord() {
    // A primitive's `cmp` is a built-in rule, reached through a bound.
    let source = "use core::cmp::{Ord, Ordering};
                  fn sign_of[T: Ord](a: T, b: T) -> i32 {
                      match a.cmp(&b) { Ordering::Less => -1, Ordering::Equal => 0, Ordering::Greater => 1 }
                  }
                  fn sign(a: i32, b: i32) -> i32 { sign_of(a, b) }";
    assert_eq!(run(source, "sign", &[i(1), i(2)]), Ok(vec![i(-1)]));
    assert_eq!(run(source, "sign", &[i(2), i(2)]), Ok(vec![0]));
    assert_eq!(run(source, "sign", &[i(3), i(2)]), Ok(vec![1]));
}

/// A function of `area` bytes from what `build` assembles, returning one
/// register.
fn assembled(area: u32, build: impl Fn(&mut cyallo_bytecode::encode::Assembler)) -> Function {
    let mut asm = cyallo_bytecode::encode::Assembler::new();
    build(&mut asm);
    asm.emit(Op::BrRet, &[]);
    let code = asm.finish().expect("it lays out");
    Function {
        name: "f".to_owned(),
        code: code.bytes.into_boxed_slice(),
        registers: 4,
        returns: 1,
        params: 0,
        area,
        indirect_result: 0,
        constants: code.constants.into_boxed_slice(),
        tables: code.tables.into_boxed_slice(),
        feedback_slots: 0,
        locations: Box::new([]),
        locals: Box::new([]),
        area_locals: Box::new([]),
        stack_maps: StackMaps::default(),
    }
}

/// What calling each function of a module gives.
fn results(functions: Vec<Function>) -> Vec<Result<Vec<u64>, Trap>> {
    let module = Module {
        functions,
        ..Module::default()
    };
    let mut vm = Vm::new(&module).expect("the bytecode verifies");
    (0..module.functions.len())
        .map(|f| vm.call(u32::try_from(f).expect("few functions"), &[]))
        .collect()
}

#[test]
fn references_follow_the_frame_block_when_it_moves() {
    // Each level keeps an array in its area and passes the address of its
    // `here` down, so the block grows, and moves, many times while
    // references into it wait: `r` in a register, `pad` behind the
    // frame area's address. A reference left pointing where the block was
    // reads freed memory, which a debug build traps on.
    let source = "fn deep(n: i64, r: &i64) -> i64 {
                      let pad: [32]i64 = [n; 32];
                      let here = n + 1;
                      if n == 0 { r.* + pad[31] } else { deep(n - 1, &here) + r.* + pad[0] - n }
                  }
                  fn start(n: i64) -> i64 { let top = 1000; deep(n, &top) }";
    let n = 200;
    // deep(k) adds what its caller's `here` holds, k + 2, or 1000 at the
    // top.
    let expected = (0..n).map(|k| k + 2).sum::<i64>() + 1000;
    assert_eq!(run(source, "start", &[i(n)]), Ok(vec![i(expected)]));
}

#[test]
fn every_kind_of_reference_follows_the_frame_block() {
    // `o`, an enum's payload in registers, `Some` at odd depths; `rs`, an
    // array of references passed by address, copied into the caller's
    // area; the result, an array of references passed by address into the
    // caller's `out`; and `a`, `b`, `c` and `rs` in the bottom frame's
    // area.
    let source = "fn pick['a](c: &'a i64, rs: [2]&'a i64, depth: i64) -> [2]&'a i64 {
                      let pad: [32]i64 = [depth; 32];
                      if depth == 0 { rs } else {
                          let o: Option(&i64) = if depth % 2 == 1 { Option::Some(c) } else { Option::None };
                          let out = pick(c, rs, depth - 1);
                          match o { Option::Some(v) => [out[1], v], Option::None => [out[1], out[0]] }
                      }
                  }
                  fn holders(depth: i64) -> i64 {
                      let a = 1;
                      let b = 20;
                      let c = 300;
                      let rs: [2]&i64 = [&a, &b];
                      let out = pick(&c, rs, depth);
                      out[0].* + out[1].* * 2 + rs[0].* + rs[1].*
                  }";
    // From [&a, &b]: depth 1 gives [&b, &c], 2 swaps to [&c, &b], 3 gives
    // [&b, &c], and so on.
    let both = 21;
    assert_eq!(
        run(source, "holders", &[i(63)]),
        Ok(vec![i(20 + 600 + both)])
    );
    assert_eq!(
        run(source, "holders", &[i(64)]),
        Ok(vec![i(300 + 40 + both)])
    );
}

#[test]
fn lowering_maps_where_references_are() {
    // `r` is a reference in a register; `here`, whose address is taken,
    // and `pad`, an array, live in the area, so the area's address does
    // too; `xs` holds references in the area, each in its own slot.
    let source = "fn f(r: &i64, n: i64) -> i64 {
                      let here = n;
                      let xs: [3]&i64 = [r, &here, r];
                      if n == 0 { xs[1].* } else { f(xs[0], n - 1) }
                  }";
    let (_, lowered) = lowered(source);
    assert_eq!(lowered.errors, Vec::new());
    let f = &lowered.module.functions[lowered.module.function("f").expect("lowered") as usize];
    let maps = &f.stack_maps;
    // `r` arrives in register 1, after the result's 0; MIR's temporaries
    // holding references have theirs, and the area's address is in the
    // register after every local's.
    assert!(maps.registers.contains(&Trace::Addr(1)));
    let base = f
        .locals
        .iter()
        .map(|l| l.first + l.count)
        .max()
        .unwrap_or(0);
    assert!(maps.registers.contains(&Trace::Addr(base)));
    // `n` and the result are not references.
    assert!(!maps.registers.contains(&Trace::Addr(0)));
    assert!(!maps.registers.contains(&Trace::Addr(2)));
    match &*maps.area {
        [
            Trace::Repeat {
                count: 3,
                stride: 8,
                items,
            },
        ] => assert_eq!(**items, [Trace::Addr(8)]),
        other => panic!("not the array's references: {other:?}"),
    }
    // `f` calls itself once, with nothing left to read after it.
    let [call] = &*maps.sites else {
        panic!("not one call: {:?}", maps.sites);
    };
    let site = maps.at(Some(call.offset as usize));
    assert_eq!(site.registers().count(), 0);
    assert_eq!(site.area().count(), 0);
    assert!(site.arguments.is_empty());
}

/// A host with one runtime routine, `host::add(a, b) -> a + b`, that counts
/// its calls.
#[derive(Default)]
struct Adder {
    calls: u32,
}

impl Runtime for Adder {
    fn find(&self, path: &str) -> Option<RuntimeRoutine> {
        (path == "host::add").then_some(RuntimeRoutine {
            id: 7,
            params: 2,
            returns: 1,
        })
    }

    fn call(
        &mut self,
        id: u32,
        _memory: &Memory<'_>,
        args: &[u64],
        out: &mut [u64],
    ) -> Result<(), Trap> {
        assert_eq!(id, 7, "the id `find` gave comes back");
        self.calls += 1;
        out[0] = args[0].checked_add(args[1]).ok_or(Trap::Host)?;
        Ok(())
    }
}

#[test]
fn an_impls_value_parameter_is_found_from_the_length() {
    let source = "const T = trait { fn n(&self) -> usize; fn twice(&self) -> usize; };
                  impl[N: usize] T for [N]u8 {
                      fn n(&self) -> usize { N }
                      fn twice(&self) -> usize { self.n() * 2 }
                  }
                  fn ask[X: T](x: &X) -> usize { x.n() + x.twice() }
                  fn lengths() -> usize {
                      let none: [0]u8 = [];
                      let one: [1]u8 = [0];
                      let many: [7]u8 = [0; 7];
                      ask(&none) * 10000 + ask(&one) * 100 + many.twice()
                  }";
    assert_eq!(run(source, "lengths", &[]), Ok(vec![314]));
}

#[test]
fn a_stack_too_small_for_the_first_frame_traps() {
    let (_, lowered) = lowered("fn id(x: i64) -> i64 { x }");
    let id = lowered.module.function("id").expect("lowered");
    let mut vm = Vm::new(&lowered.module)
        .expect("the bytecode verifies")
        .with_stack_limit(0);
    assert_eq!(vm.call(id, &[1]), Err(Trap::StackOverflow));
}

#[test]
fn an_enum_s_tag_is_in_its_payload_where_that_has_unused_values() {
    // Each `gc` type is as big as what it holds.
    for (ty, value, size) in [
        ("Option(u64)", "None", 16),
        ("Option(u64 in 1..)", "None", 8),
        ("Option(u8 in 0..=100)", "None", 1),
        ("Option(Option(u8 in 0..=100))", "None", 1),
        ("Option(Option(u64 in 1..))", "None", 16),
        ("Option(bool)", "None", 1),
        ("Option(char)", "None", 4),
        ("Option((u32, bool, u16))", "None", 8),
        ("Option(Box(u64))", "None", 8),
        ("Option(Vec(u64))", "None", 24),
        ("Option(rc u64)", "None", 8),
        ("Option(gc u64)", "None", 8),
        ("Option(frozen gc u64)", "None", 8),
        ("Option(weak gc u64)", "None", 16),
        ("Option(Option(Box(u64)))", "None", 16),
        ("Option((gc u64, bool))", "None", 16),
        ("enum { A: i16 in 0.., B, C: () }", "Self::B", 2),
        ("enum { A: bool, B: bool }", "Self::B(true)", 16),
    ] {
        // An enum's variants are named through a `const`, and a pointer
        // type is one only where a type is expected.
        let (decl, field) = if ty.starts_with("enum") {
            (format!("const T = {ty};"), "T")
        } else {
            (String::new(), ty)
        };
        let value = value.replace("Self", "T");
        let source = format!(
            "use core::boxed::Box; use core::collections::Vec; {decl} const Held = record {{ it: {field} }};
             proc f() -> gc Held {{ gc Held {{ it: {value} }} }}"
        );
        let (_, lowered) = lowered(&source);
        assert_eq!(lowered.errors, Vec::new(), "{source}");
        let sizes: Vec<_> = lowered.module.gc_types.iter().map(|t| t.size).collect();
        assert_eq!(sizes, [size], "{ty}");
    }
}
