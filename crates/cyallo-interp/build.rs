//! Picks the dispatch backend (Q39.6) and names it in the `dispatch` cfg.
//!
//! A feature picks one by name. Without one, an optimized build for x86-64
//! or ARM64 gets the handler table with `become`, which guarantees each
//! tail call is a jump, and any other build gets the `match` loop: it is
//! portable, the playground's WebAssembly included, and it keeps debug
//! builds simple to step through.

use std::env;

/// The backends, by the value of the `dispatch` cfg.
const LOOP: &str = "loop";
const TAIL: &str = "tail";
const BECOME: &str = "become";

/// The features that pick a backend, and what each picks.
const CHOICES: [(&str, &str); 3] = [
    ("CARGO_FEATURE_DISPATCH_MATCH", LOOP),
    ("CARGO_FEATURE_DISPATCH_TAIL", TAIL),
    ("CARGO_FEATURE_DISPATCH_BECOME", BECOME),
];

/// The targets where the table is the default.
const TABLE_ARCHES: [&str; 2] = ["x86_64", "aarch64"];

/// Cargo's optimization level for a build without optimizations.
const UNOPTIMIZED: &str = "0";

fn main() {
    println!("cargo::rustc-check-cfg=cfg(dispatch, values(\"{LOOP}\", \"{TAIL}\", \"{BECOME}\"))");
    let optimized = env::var("OPT_LEVEL").is_ok_and(|level| level != UNOPTIMIZED);
    let picked: Vec<&str> = CHOICES
        .iter()
        .filter(|(feature, _)| env::var_os(feature).is_some())
        .map(|&(_, backend)| backend)
        .collect();
    let backend = match picked.as_slice() {
        [] => default_backend(optimized),
        [backend] => backend,
        _ => panic!(
            "choose one of the features `dispatch-match`, `dispatch-tail` and `dispatch-become`"
        ),
    };
    assert!(
        backend != TAIL || optimized,
        "`dispatch-tail` needs an optimized build: without one, each instruction grows the native \
         stack; use `dispatch-become` to tail-call in debug builds"
    );
    println!("cargo::rustc-cfg=dispatch=\"{backend}\"");
}

/// The backend when no feature picks one.
fn default_backend(optimized: bool) -> &'static str {
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    if optimized && TABLE_ARCHES.contains(&arch.as_str()) {
        BECOME
    } else {
        LOOP
    }
}
