//! Cyallo programs, lowered from MIR to bytecode and run.

#[path = "run/owned.rs"]
mod owned;

use cyallo_air::{MemoryLoader, Options, Program, analyze, load_with_core};
use cyallo_bytecode::encode::Arg;
use cyallo_bytecode::lower::{Lowered, lower};
use cyallo_bytecode::{AREA_ALIGN, Function, Module, Op, StackMaps, Trace};
use cyallo_interp::{BUDGET_FACTOR, LoadError, Memory, Runtime, RuntimeRoutine, Trap, Vm};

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
        .map(ToString::to_string)
        .collect();
    assert_eq!(problems, Vec::<String>::new(), "the program checks");
    let mir = cyallo_mir::build(&program, &analysis).expect("a thread starts");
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
fn casts_wrap_saturate_and_convert() {
    let source = "fn to_u8(x: i64) -> u8 { x as u8 }
                  fn to_i8(x: u32) -> i8 { x as i8 }
                  fn to_i32(x: f64) -> i32 { x as i32 }
                  fn to_f64(x: i32) -> f64 { x as f64 }
                  fn widen(x: i8) -> u64 { x as u64 }";
    assert_eq!(run(source, "to_u8", &[i(-1)]), Ok(vec![255]));
    assert_eq!(run(source, "to_i8", &[200]), Ok(vec![i(-56)]));
    assert_eq!(
        run(source, "to_i32", &[1e20f64.to_bits()]),
        Ok(vec![i(i64::from(i32::MAX))])
    );
    assert_eq!(run(source, "to_i32", &[f64::NAN.to_bits()]), Ok(vec![0]));
    assert_eq!(
        run(source, "to_f64", &[i(-3)]),
        Ok(vec![(-3.0f64).to_bits()])
    );
    assert_eq!(run(source, "widen", &[i(-1)]), Ok(vec![u64::MAX]));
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
    let source = "fn first(s: gc string) -> gc string { s }
                  fn uses_first(s: gc string) -> gc string { first(s) }
                  fn fine(n: i32) -> i32 { n + 1 }";
    let (_, lowered) = lowered(source);
    let errors: Vec<String> = lowered.errors.iter().map(ToString::to_string).collect();
    assert_eq!(
        errors,
        [
            "`first` isn't lowered to bytecode yet: it uses a value of type `gc string`",
            "`uses_first` isn't lowered to bytecode yet: it uses a value of type `gc string`",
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
                      while i < xs.len() { xs[i] = v + i as i64; i = i + 1; }
                  }
                  fn second(xs: &[]i64) -> i64 {
                      match xs.get(1) { Option::Some(x) => x.*, Option::None => -1 }
                  }
                  fn last(bs: &[]u8) -> u8 { bs[bs.len() - 1] }
                  fn rows(rs: &[][2]i64) -> i64 { rs[1][0] * 10 + rs.len() as i64 }
                  fn at(xs: &[]i64, i: usize) -> i64 { xs[i] }
                  fn sums() -> i64 {
                      let mut xs: [4]i64 = [0; 4];
                      fill(&mut xs, 1);
                      total(&xs) * 10 + xs.len() as i64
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
                      match o { Option::Some(xs) => xs[0] + xs.len() as i64, Option::None => 0 }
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
    assert!(maps.calls.is_empty());
}

#[test]
fn the_data_is_read_but_never_written() {
    // r1 = the address of the data's byte 1.
    let read = assembled(0, |asm| {
        asm.emit(Op::AddrData, &[Arg::Reg(1), Arg::Imm(1)]);
        asm.emit(Op::MemLoadU8, &[Arg::Reg(0), Arg::Reg(1), Arg::Imm(0)]);
    });
    let store = assembled(0, |asm| {
        asm.emit(Op::AddrData, &[Arg::Reg(1), Arg::Imm(1)]);
        asm.emit(Op::MemStoreI8, &[Arg::Reg(1), Arg::Imm(0), Arg::Reg(1)]);
    });
    // Copies its area's first byte over the data's.
    let copy = assembled(16, |asm| {
        asm.emit(Op::AddrFrame, &[Arg::Reg(1), Arg::Imm(0)]);
        asm.emit(Op::AddrData, &[Arg::Reg(2), Arg::Imm(0)]);
        asm.emit(Op::MemCopy, &[Arg::Reg(2), Arg::Reg(1), Arg::Imm(1)]);
    });
    // Fills from the data's last byte to past its end.
    let fill = assembled(0, |asm| {
        asm.emit(Op::AddrData, &[Arg::Reg(1), Arg::Imm(2)]);
        asm.emit(Op::MemFill, &[Arg::Reg(1), Arg::Imm(1), Arg::Imm(4)]);
    });
    let module = Module {
        functions: vec![read, store, copy, fill],
        data: Box::new([7, 8, 9]),
        ..Module::default()
    };
    let mut vm = Vm::new(&module).expect("the bytecode verifies");
    assert_eq!(vm.call(0, &[]), Ok(vec![8]));
    // A write into the data traps in every build, release included.
    assert_eq!(vm.call(1, &[]), Err(Trap::BadAddress));
    assert_eq!(vm.call(2, &[]), Err(Trap::BadAddress));
    assert_eq!(vm.call(3, &[]), Err(Trap::BadAddress));
}

#[test]
fn an_addr_data_beyond_the_data_does_not_verify() {
    let past = assembled(0, |asm| {
        asm.emit(Op::AddrData, &[Arg::Reg(1), Arg::Imm(4)]);
    });
    let module = Module {
        functions: vec![past],
        data: Box::new([7, 8, 9]),
        ..Module::default()
    };
    assert!(matches!(Vm::new(&module), Err(LoadError::Verify(_))));
}

/// An address outside the frame block is checked only in a debug build
/// (Q43.14): with no heap yet, it must be in the data.
#[cfg(debug_assertions)]
#[test]
fn outside_the_frame_block_a_debug_build_checks_the_data() {
    // Reads 8 bytes from the data's byte 1, past its end.
    let past = assembled(0, |asm| {
        asm.emit(Op::AddrData, &[Arg::Reg(1), Arg::Imm(1)]);
        asm.emit(Op::MemLoadI64, &[Arg::Reg(0), Arg::Reg(1), Arg::Imm(0)]);
    });
    // Reads from an address nothing gave: 8.
    let nowhere = assembled(0, |asm| {
        asm.load(1, 8);
        asm.emit(Op::MemLoadU8, &[Arg::Reg(0), Arg::Reg(1), Arg::Imm(0)]);
    });
    // Writes there.
    let write = assembled(0, |asm| {
        asm.load(1, 8);
        asm.emit(Op::MemStoreI8, &[Arg::Reg(1), Arg::Imm(0), Arg::Reg(1)]);
    });
    let module = Module {
        functions: vec![past, nowhere, write],
        data: Box::new([7, 8, 9]),
        ..Module::default()
    };
    let mut vm = Vm::new(&module).expect("the bytecode verifies");
    for f in 0..3 {
        assert_eq!(vm.call(f, &[]), Err(Trap::BadAddress));
    }
}

#[test]
fn loads_and_stores_check_their_address() {
    // r1 = the area; store 7 there and load it back; then the same past
    // the area's end.
    let at = |offset: i64| {
        assembled(16, move |asm| {
            asm.emit(Op::AddrFrame, &[Arg::Reg(1), Arg::Imm(0)]);
            asm.load(3, 7);
            asm.emit(
                Op::MemStoreI64,
                &[Arg::Reg(1), Arg::Imm(offset), Arg::Reg(3)],
            );
            asm.emit(
                Op::MemLoadI64,
                &[Arg::Reg(0), Arg::Reg(1), Arg::Imm(offset)],
            );
        })
    };
    assert_eq!(
        results(vec![at(8), at(9)]),
        vec![Ok(vec![7]), Err(Trap::BadAddress)]
    );
}

#[test]
fn narrow_loads_extend_as_registers_hold_them() {
    // Store 0x1ff's low byte, then load it unsigned and signed.
    let load = |op: Op| {
        assembled(8, move |asm| {
            asm.emit(Op::AddrFrame, &[Arg::Reg(1), Arg::Imm(0)]);
            asm.load(2, 0x1ff);
            asm.emit(Op::MemStoreI8, &[Arg::Reg(1), Arg::Imm(0), Arg::Reg(2)]);
            asm.emit(op, &[Arg::Reg(0), Arg::Reg(1), Arg::Imm(0)]);
        })
    };
    assert_eq!(
        results(vec![load(Op::MemLoadU8), load(Op::MemLoadI8)]),
        vec![Ok(vec![0xff]), Ok(vec![u64::MAX])]
    );
}

#[test]
fn splat_copy_and_index_work_on_arrays() {
    // [5; 4] at 0, copied to 32; r0 = the element at index r2 of the copy.
    let element = |index: u64| {
        assembled(64, move |asm| {
            asm.emit(Op::AddrFrame, &[Arg::Reg(1), Arg::Imm(0)]);
            asm.load(2, 5);
            asm.emit(Op::MemStoreI64, &[Arg::Reg(1), Arg::Imm(0), Arg::Reg(2)]);
            asm.emit(Op::MemFill, &[Arg::Reg(1), Arg::Imm(8), Arg::Imm(4)]);
            asm.emit(Op::AddrFrame, &[Arg::Reg(3), Arg::Imm(32)]);
            asm.emit(Op::MemCopy, &[Arg::Reg(3), Arg::Reg(1), Arg::Imm(32)]);
            asm.load(2, index);
            asm.emit(
                Op::AddrElemN,
                &[
                    Arg::Reg(3),
                    Arg::Reg(3),
                    Arg::Reg(2),
                    Arg::Imm(8),
                    Arg::Imm(4),
                ],
            );
            asm.emit(Op::MemLoadI64, &[Arg::Reg(0), Arg::Reg(3), Arg::Imm(0)]);
        })
    };
    assert_eq!(
        results(vec![element(3), element(4)]),
        vec![Ok(vec![5]), Err(Trap::OutOfBounds)]
    );
}

#[test]
fn bounds_and_advance_cut_a_slice() {
    // r0 = 16 + r1 * 8, once `r1 <= r2 <= 3` is checked.
    let cut = |start: u64, end: u64| {
        assembled(0, move |asm| {
            asm.load(1, start);
            asm.load(2, end);
            asm.load(3, 3);
            asm.emit(Op::TrapRange, &[Arg::Reg(1), Arg::Reg(2), Arg::Reg(3)]);
            asm.load(3, 16);
            asm.emit(
                Op::AddrStep,
                &[Arg::Reg(0), Arg::Reg(3), Arg::Reg(1), Arg::Imm(8)],
            );
        })
    };
    assert_eq!(
        results(vec![cut(1, 3), cut(3, 3), cut(2, 4), cut(2, 1)]),
        vec![
            Ok(vec![24]),
            Ok(vec![40]),
            Err(Trap::OutOfBounds),
            Err(Trap::OutOfBounds)
        ]
    );
}

#[test]
fn index_len_checks_a_length_in_a_register() {
    // r0 = the address of element r2 of a 3-element slice at 16.
    let element = |index: u64| {
        assembled(0, move |asm| {
            asm.load(1, 16);
            asm.load(2, index);
            asm.load(3, 3);
            asm.emit(
                Op::AddrElem,
                &[
                    Arg::Reg(0),
                    Arg::Reg(1),
                    Arg::Reg(2),
                    Arg::Reg(3),
                    Arg::Imm(4),
                ],
            );
        })
    };
    assert_eq!(
        results(vec![element(2), element(3)]),
        vec![Ok(vec![24]), Err(Trap::OutOfBounds)]
    );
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
fn br_call_rt_runs_what_the_host_provides() {
    // `add`'s stub, and `main`, which calls it.
    let mut stub = assembled(0, |asm| {
        asm.emit(Op::BrCallRt, &[Arg::Runtime(0)]);
    });
    stub.params = 2;
    stub.registers = 3;
    let main = assembled(0, |asm| {
        asm.emit(Op::MoveImm, &[Arg::Reg(2), Arg::Imm(40)]);
        asm.emit(Op::MoveImm, &[Arg::Reg(3), Arg::Imm(2)]);
        asm.emit(Op::BrCall, &[Arg::Func(1), Arg::Reg(1)]);
        asm.emit(Op::MoveReg, &[Arg::Reg(0), Arg::Reg(1)]);
    });
    let module = Module {
        functions: vec![main, stub],
        runtime: Box::new(["host::add".into()]),
        ..Module::default()
    };
    let mut host = Adder::default();
    {
        let mut vm = Vm::with_runtime(&module, &mut host).expect("it loads");
        assert_eq!(vm.call(0, &[]), Ok(vec![42]));
    }
    assert_eq!(host.calls, 1);
    // No runtime, or one without the routine, is a load error.
    assert!(matches!(Vm::new(&module), Err(LoadError::NoRuntime(p)) if &*p == "host::add"));
    let module = Module {
        runtime: Box::new(["host::nowhere".into()]),
        ..module
    };
    let mut host = Adder::default();
    assert!(matches!(
        Vm::with_runtime(&module, &mut host),
        Err(LoadError::NoRuntime(_))
    ));
}

/// How many instructions a function lowers to, for watching what the
/// lowering emits; the text form is printed under `--nocapture`.
fn instructions(source: &str, name: &str) -> usize {
    let (_, lowered) = lowered(source);
    let at = lowered
        .module
        .function(name)
        .expect("the function is lowered");
    let function = &lowered.module.functions[at as usize];
    let text = cyallo_bytecode::disasm::function(&lowered.module, function);
    println!("{text}");
    text.lines().count()
}

#[test]
fn lowering_stays_compact() {
    // The test modes of `docs/proposal_dead_locals.md` change the counts.
    if ["CYALLO_KEEP_LOCALS", "CYALLO_POISON_LOCALS"]
        .iter()
        .any(|v| std::env::var_os(v).is_some())
    {
        return;
    }
    let count = |source, name| instructions(source, name);
    let fib = "fn fib(n: i64) -> i64 { if n < 2 { n } else { fib(n - 1) + fib(n - 2) } }";
    let sum = "fn sum(n: i64) -> i64 {
                   let mut t: i64 = 0; let mut i: i64 = 0;
                   while i < n { t = t + i; i = i + 1; }
                   t
               }";
    let consts = "fn k(x: i64) -> i64 { x + 1 + 1 + (x * 2) }";
    // Counted before: fib 21 (with a jump to each return), sum 13, k 9
    // (with `1` loaded twice).
    assert!(count(fib, "fib") <= 21);
    assert!(count(sum, "sum") <= 13);
    assert!(
        count(consts, "k") <= 8,
        "a constant already in a register is not loaded again"
    );
}

/// How many `br.call` the function `name` of `source` lowers to.
fn calls(source: &str, name: &str) -> usize {
    let (_, lowered) = lowered(source);
    let at = lowered
        .module
        .function(name)
        .expect("the function is lowered");
    let text =
        cyallo_bytecode::disasm::function(&lowered.module, &lowered.module.functions[at as usize]);
    println!("{text}");
    text.lines().filter(|l| l.contains("br.call")).count()
}

#[test]
fn a_small_callee_is_inlined() {
    let source = "fn double(x: i64) -> i64 { x + x }
                  fn quad(x: i64) -> i64 { double(double(x)) }";
    assert_eq!(calls(source, "quad"), 0);
    assert_eq!(run(source, "quad", &[i(5)]), Ok(vec![i(20)]));
}

#[test]
fn a_for_loop_over_a_range_makes_no_call() {
    let source = "fn sum(n: i64) -> i64 { let mut t: i64 = 0; for i in 0..n { t = t + i; } t }";
    assert_eq!(calls(source, "sum"), 0);
    assert_eq!(run(source, "sum", &[i(10)]), Ok(vec![i(45)]));
    assert_eq!(run(source, "sum", &[i(0)]), Ok(vec![i(0)]));
}

#[test]
fn a_callee_that_loops_or_recurses_is_called() {
    let source = "fn spin(n: i64) -> i64 { let mut t: i64 = 0; let mut k: i64 = 0; while k < n { t = t + k; k = k + 1; } t }
                  fn fact(n: i64) -> i64 { if n < 2 { 1 } else { n * fact(n - 1) } }
                  fn a(n: i64) -> i64 { spin(n) }
                  fn b(n: i64) -> i64 { fact(n) }";
    assert_eq!(calls(source, "a"), 1);
    assert_eq!(calls(source, "b"), 1);
    assert_eq!(run(source, "a", &[i(5)]), Ok(vec![i(10)]));
    assert_eq!(run(source, "b", &[i(5)]), Ok(vec![i(120)]));
}

#[test]
fn an_inlined_callee_still_traps_as_it_should() {
    let source = "fn div(a: i64, b: i64) -> i64 { a / b }
                  fn go(a: i64) -> i64 { div(a, 0) }";
    assert!(run(source, "go", &[i(1)]).is_err());
}

#[test]
fn a_range_loop_keeps_its_iterator_in_registers() {
    let source = "fn sum(n: i64) -> i64 { let mut t: i64 = 0; for i in 0..n { t = t + i; } t }";
    let (_, lowered) = lowered(source);
    let at = lowered.module.function("sum").expect("lowered");
    let f = &lowered.module.functions[at as usize];
    assert_eq!(f.area, 0, "no frame area for the iterator");
    let text = cyallo_bytecode::disasm::function(&lowered.module, f);
    assert!(!text.contains("mem."), "{text}");
}

#[test]
fn a_reference_that_escapes_sends_its_target_back_to_memory() {
    // `bump` is called, not inlined (it loops), so the reference to `n`
    // needs an address.
    let source =
        "fn bump(x: &mut i64) { let mut k: i64 = 0; while k < 3 { x.* = x.* + 1; k = k + 1; } }
                  fn go(a: i64) -> i64 { let mut n: i64 = a; bump(&mut n); n }";
    assert_eq!(run(source, "go", &[i(10)]), Ok(vec![i(13)]));
}

#[test]
fn a_reference_to_a_field_is_followed_through_an_inlined_callee() {
    let source = "const P = record { a: i64, b: i64 };
                  fn inc(x: &mut i64) { x.* = x.* + 1; }
                  fn go(a: i64) -> i64 { let mut p = P { a: a, b: 5 }; inc(&mut p.b); inc(&mut p.b); p.a + p.b }";
    assert_eq!(run(source, "go", &[i(1)]), Ok(vec![i(8)]));
}

#[test]
fn an_array_of_one_value_is_filled_not_stored_one_by_one() {
    let source = "fn f(i: usize) -> u8 { let a: [6]u8 = [7, 7, 7, 7, 7, 7]; a[i] }
                  fn g(i: usize) -> u8 { let a: [3]u8 = [1, 2, 1]; a[i] }";
    let (_, lowered) = lowered(source);
    let text = |name: &str| {
        let f = lowered.module.function(name).expect("lowered") as usize;
        cyallo_bytecode::disasm::function(&lowered.module, &lowered.module.functions[f])
    };
    assert_eq!(text("f").matches("mem.store").count(), 1, "{}", text("f"));
    assert_eq!(text("f").matches("mem.fill").count(), 1, "{}", text("f"));
    assert_eq!(text("g").matches("mem.store").count(), 3, "{}", text("g"));
    assert_eq!(run(source, "f", &[5]), Ok(vec![7]));
    assert_eq!(run(source, "g", &[1]), Ok(vec![2]));
}

#[test]
fn an_index_keeps_the_value_it_had_when_it_was_read() {
    let source = "fn read() -> i64 {
                      let a: [3]i64 = [10, 20, 30];
                      let mut i: usize = 0;
                      a[i] + { i = 2; 0 }
                  }
                  fn write() -> i64 {
                      let mut a: [3]i64 = [0, 0, 0];
                      let mut i: usize = 0;
                      a[i] = { i = 1; 7 };
                      a[0] * 10 + a[1]
                  }";
    assert_eq!(run(source, "read", &[]), Ok(vec![10]));
    assert_eq!(run(source, "write", &[]), Ok(vec![7]));
}
