//! What lowering inlines, and how compact the code stays.

use super::*;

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
fn a_reborrow_written_through_keeps_its_target_in_registers() {
    let source = "const P = record { a: i64, b: i64 };
                  fn go(a: i64) -> i64 {
                      let mut p = P { a: a, b: 5 };
                      let r = &mut p;
                      let s = &mut r.*.a;
                      let mut k: i64 = 0;
                      while k < 2 { let t = &mut s.*; t.* = t.* + 1; s.* = s.* * 2; k = k + 1; }
                      p.a + p.b
                  }";
    let (_, lowered) = lowered(source);
    let at = lowered.module.function("go").expect("lowered");
    let f = &lowered.module.functions[at as usize];
    assert_eq!(f.area, 0, "no frame area for what is borrowed");
    // ((1 + 1) * 2 + 1) * 2 + 5
    assert_eq!(run(source, "go", &[i(1)]), Ok(vec![i(15)]));
}

#[test]
fn a_reborrow_that_cant_be_virtual_sends_its_target_back_to_memory() {
    // `s` is assigned twice, so it holds an address, though each `&` of `n`
    // itself is given to a local assigned once.
    let source = "fn go(a: i64) -> i64 {
                      let mut n: i64 = a;
                      let r = &mut n;
                      let mut s = &mut r.*;
                      s.* = s.* + 1;
                      s = &mut r.*;
                      s.* = s.* * 2;
                      n
                  }";
    assert_eq!(run(source, "go", &[i(4)]), Ok(vec![i(10)]));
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
