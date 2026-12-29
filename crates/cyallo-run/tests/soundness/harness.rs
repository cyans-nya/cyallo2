//! What the fuzzer's test and its command line share: judging a program,
//! making a run repeatable from a seed, and keeping a failure's source.

use std::path::PathBuf;

use cyallo_air::{MemoryLoader, Options, load_with_core};
use cyallo_eval::analyze;
use cyallo_interp::Trap;
use cyallo_run::{GcStress, Limits, RunError, run, run_rejected};
use proptest::test_runner::{Config, RngSeed, TestRunner};

/// What came of one program.
#[derive(Debug)]
pub enum Verdict {
    /// The checker accepted it and it ran clean.
    Clean,
    /// The checker rejected it.
    Rejected,
    /// Something before the checker did: the generator made a program that
    /// doesn't type.
    IllTyped,
    /// It ran, and was found unsound, or didn't run when it should have.
    Fails(String),
}

/// Loads `source` as `main.ya` and runs it in shadow mode; `through` runs
/// it past what the borrow checker rejects.
pub fn judge(source: &str, through: bool) -> Verdict {
    let loader = MemoryLoader::new().file("main.ya", source);
    let (program, root) = load_with_core(&loader, "main.ya", Options::default());
    let Some(component) = root else {
        return Verdict::Fails("the entry file doesn't load".to_owned());
    };
    let Ok(analysis) = analyze(&program) else {
        return Verdict::Fails("a thread to analyse on doesn't start".to_owned());
    };
    // A bad workaround, for Q58: a reference to a frame held in a `Vec` is
    // not shifted when the frame block moves, which a call deeper than any
    // before it makes it do, and shadow mode inlines nothing. So the block
    // stays where it is here, and what the fuzzer finds is what the
    // checker lets through, not that.
    // Collecting at every `gc` allocation finds a reference the collector
    // misses at the first chance it has to free its object.
    let limits = Limits {
        shadow: true,
        stable_frames: true,
        gc_stress: GcStress::Full,
        ..Limits::default()
    };
    let sink = &mut std::io::sink();
    let ran = if through {
        run_rejected(&program, &analysis, component, limits, sink)
    } else {
        run(&program, &analysis, component, limits, sink)
    };
    match ran {
        // Again as programs are run, where a `gc` object may stay in its
        // frame and native code allocates, neither of which shadow mode
        // does. When a weak pointer is cleared may differ, so what it
        // gives is compared only without one.
        // Outside shadow mode, collecting at every allocation, and then
        // marking a slice at a time, which fails at a write with no
        // barrier.
        Ok(checked) if !through => [GcStress::Full, GcStress::Incremental]
            .into_iter()
            .map(|gc_stress| {
                let limits = Limits {
                    shadow: false,
                    jit: true,
                    gc_stress,
                    ..limits
                };
                match run(&program, &analysis, component, limits, &mut std::io::sink()) {
                    Ok(plain) if plain.result == checked.result || source.contains("upgrade") => {
                        Verdict::Clean
                    }
                    Ok(plain) => Verdict::Fails(format!(
                        "gives {:?} in shadow mode and {:?} outside it, {gc_stress:?}",
                        checked.result, plain.result
                    )),
                    // Lowering says so where it can't do something yet, and
                    // more can be asked of it here, where it inlines.
                    Err(RunError::NotLowered(_)) => Verdict::Clean,
                    Err(why) => Verdict::Fails(format!("not run outside shadow mode: {why}")),
                }
            })
            .find(|verdict| !matches!(verdict, Verdict::Clean))
            .unwrap_or(Verdict::Clean),
        Ok(_) => Verdict::Clean,
        Err(RunError::Mir(_)) => Verdict::Rejected,
        Err(RunError::Unchecked { .. }) => Verdict::IllTyped,
        Err(RunError::Trap(Trap::Unsound(why))) => Verdict::Fails(format!("unsound: {why}")),
        Err(other) => Verdict::Fails(format!("not run: {other}")),
    }
}

/// A seed for a run that has none given: the clock's, which only has to
/// differ from run to run, since it is printed.
pub fn fresh_seed() -> u64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    // Keep the low bits, which change fastest.
    (nanos & u128::from(u64::MAX)) as u64
}

/// The seed a run uses: `PROPTEST_RNG_SEED` if it is set, else a new one.
pub fn seed_of_run() -> u64 {
    std::env::var("PROPTEST_RNG_SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(fresh_seed)
}

/// A runner that makes the same programs for the same `seed`, in the same
/// order, whoever runs it: the test, or the command line.
pub fn runner(config: Config, seed: u64) -> TestRunner {
    let config = Config {
        rng_seed: RngSeed::Fixed(seed),
        ..config
    };
    TestRunner::new(config)
}

/// Where the source of a program that failed under `seed` is kept.
pub fn failure_path(seed: u64) -> PathBuf {
    PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../target/soundness"
    ))
    .join(format!("failure-{seed}.ya"))
}

/// Keeps `source`, and says where.
pub fn keep_failure(seed: u64, source: &str) -> Option<PathBuf> {
    let path = failure_path(seed);
    std::fs::create_dir_all(path.parent()?).ok()?;
    std::fs::write(&path, source).ok()?;
    Some(path)
}

/// How to make the run again, as the command line writes it.
pub fn replay_hint(seed: u64, case: usize) -> String {
    format!(
        "to make it again: cargo run -p cyallo-run --example soundness -- source {seed} {case}\n\
         to run it:        cargo run -p cyallo-run --example soundness -- check {}",
        failure_path(seed).display()
    )
}
