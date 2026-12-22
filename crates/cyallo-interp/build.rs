//! Picks the dispatch backend (Q39.6) and names it in the `dispatch` cfg.
//!
//! A feature picks one by name. Without one, every build gets the handler
//! table with `become`, which guarantees each tail call is a jump, so the
//! native stack doesn't grow in a debug build either. It needs nightly, as
//! the lexer already does, and, on WebAssembly, the tail-call proposal,
//! which the playground's build turns on. `dispatch-match` gives the
//! portable `match` loop instead.
//!
//! It sets the `inline_handlers` cfg in an optimized build, where each
//! handler takes in the body of every instruction and keeps only its own.
//! Unoptimized, nothing is dropped: each handler would keep them all, which
//! costs most of a minute to build and hundreds of megabytes of code.
//!
//! It also sets the `baseline_jit` cfg where the baseline JIT has a back
//! end: unix on x86-64 or AArch64.

use std::env;

/// The backends, by the value of the `dispatch` cfg.
const LOOP: &str = "loop";
const BECOME: &str = "become";

/// The features that pick a backend, and what each picks.
const CHOICES: [(&str, &str); 2] = [
    ("CARGO_FEATURE_DISPATCH_MATCH", LOOP),
    ("CARGO_FEATURE_DISPATCH_BECOME", BECOME),
];

fn main() {
    println!("cargo::rustc-check-cfg=cfg(inline_handlers)");
    if env::var("OPT_LEVEL").is_ok_and(|level| level != "0") {
        println!("cargo::rustc-cfg=inline_handlers");
    }
    println!("cargo::rustc-check-cfg=cfg(baseline_jit)");
    let target = |key: &str| env::var(key).unwrap_or_default();
    let unix = target("CARGO_CFG_TARGET_FAMILY")
        .split(',')
        .any(|family| family == "unix");
    let arch = target("CARGO_CFG_TARGET_ARCH");
    if unix && (arch == "x86_64" || arch == "aarch64") {
        println!("cargo::rustc-cfg=baseline_jit");
    }
    println!("cargo::rustc-check-cfg=cfg(dispatch, values(\"{LOOP}\", \"{BECOME}\"))");
    let picked: Vec<&str> = CHOICES
        .iter()
        .filter(|(feature, _)| env::var_os(feature).is_some())
        .map(|&(_, backend)| backend)
        .collect();
    let backend = match picked.as_slice() {
        [] => BECOME,
        [backend] => backend,
        _ => panic!("choose one of the features `dispatch-match` and `dispatch-become`"),
    };
    println!("cargo::rustc-cfg=dispatch=\"{backend}\"");
}
