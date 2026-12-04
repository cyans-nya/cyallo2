//! Picks the dispatch backend (Q39.6) and names it in the `dispatch` cfg.
//!
//! A feature picks one by name. Without one, every build gets the handler
//! table with `become`, which guarantees each tail call is a jump, so the
//! native stack doesn't grow in a debug build either. It needs nightly, as
//! the lexer already does, and, on WebAssembly, the tail-call proposal,
//! which the playground's build turns on. `dispatch-match` gives the
//! portable `match` loop instead.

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
        [] => BECOME,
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
