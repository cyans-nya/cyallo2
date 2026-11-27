//! Micro-benchmark: main dispatch as a `match` on the byte versus a
//! 256-entry class table, over a generated source of a few MB.
//!
//! Run: `cargo run --release -p cyallo-lexer --example dispatch_bench`

use std::hint::black_box;
use std::time::Instant;

use cyallo_lexer::class::{Classify, MatchDispatch, TableDispatch};
use cyallo_lexer::{Interner, SourceBuffer, lex_with};

/// Target size of the generated source.
const TARGET_BYTES: usize = 8 * 1024 * 1024;

/// Timed runs per dispatcher; the best one is reported.
const RUNS: usize = 7;

/// Distinct identifier names in the generated source.
const NAME_POOL: usize = 600;

/// Bytes in a MiB, for the MB/s figure.
const MIB: f64 = 1024.0 * 1024.0;

/// Xorshift64: tiny and deterministic.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }
}

/// Builds Cyallo-looking source: items, expressions, comments, strings.
fn generate(target: usize) -> String {
    let mut rng = Rng(0x2545_F491_4F6C_DD1D);
    let names: Vec<String> = (0..NAME_POOL)
        .map(|i| format!("name_{i}_{}", i * 7919 % 1000))
        .collect();
    let mut out = String::with_capacity(target + 1024);
    while out.len() < target {
        let a = &names[rng.below(NAME_POOL)];
        let b = &names[rng.below(NAME_POOL)];
        let c = &names[rng.below(NAME_POOL)];
        let n = rng.below(100_000);
        out.push_str(&format!(
            "// computes {a} from {b}\n\
             pub fn {a}(x: i32, {b}?: gc object {{ .. }}) -> f64 {{\n\
             \x20   let {c} = 0x{n:X}u32 + {n} * 3.5e2;\n\
             \x20   /* block {c} /* nested */ done */\n\
             \x20   if x == {n} && {b} != .{{ k: \"s\\n{c}\" }} {{ return {c} as? f64; }}\n\
             \x20   for i in 0..{n} {{ {a}.{b} += i; }}\n\
             }}\n\n"
        ));
    }
    out
}

/// Best-of-`RUNS` lexing time for one dispatcher, and the token count.
fn time<C: Classify>(src: &SourceBuffer) -> (f64, usize) {
    let mut best = f64::MAX;
    let mut tokens = 0;
    for _ in 0..RUNS {
        let interner = Interner::new();
        let start = Instant::now();
        let lexed = lex_with::<C>(black_box(src), &interner);
        let seconds = start.elapsed().as_secs_f64();
        tokens = lexed.tokens.len();
        black_box(&lexed);
        best = best.min(seconds);
    }
    (best, tokens)
}

fn main() {
    let text = generate(TARGET_BYTES);
    let Ok(src) = SourceBuffer::new(text) else {
        println!("generated source too large");
        return;
    };
    let mib = src.len() as f64 / MIB;
    println!("input: {mib:.2} MiB, best of {RUNS} runs");
    // One untimed pass to warm caches and the allocator.
    let _ = time::<MatchDispatch>(&src);
    let (match_time, match_tokens) = time::<MatchDispatch>(&src);
    let (table_time, table_tokens) = time::<TableDispatch>(&src);
    println!("tokens: match {match_tokens}, table {table_tokens}");
    println!(
        "match: {:.1} ms, {:.0} MiB/s",
        match_time * 1e3,
        mib / match_time
    );
    println!(
        "table: {:.1} ms, {:.0} MiB/s",
        table_time * 1e3,
        mib / table_time
    );
    println!("table / match speed: {:.3}", match_time / table_time);
}
