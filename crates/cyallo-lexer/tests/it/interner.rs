//! Interner: keywords at fixed symbols, and use from several threads.

use std::collections::HashMap;

use cyallo_lexer::syntax::{KEYWORD_COUNT, KEYWORDS};
use cyallo_lexer::{Interner, Symbol};

#[test]
fn keywords_sit_at_fixed_symbols() {
    let interner = Interner::new();
    for (number, &(name, _)) in (0..).zip(KEYWORDS) {
        let symbol = interner.intern(name).expect("keyword interns");
        assert_eq!(symbol, Symbol(number), "{name}");
        assert!(symbol.is_keyword());
        assert_eq!(interner.resolve(symbol).as_deref(), Some(name));
    }
}

#[test]
fn other_names_are_not_keywords_and_round_trip() {
    let interner = Interner::new();
    let a = interner.intern("alpha").expect("interns");
    let b = interner.intern("beta").expect("interns");
    assert_ne!(a, b);
    assert!(!a.is_keyword() && a.0 >= KEYWORD_COUNT);
    assert_eq!(interner.intern("alpha"), Ok(a));
    assert_eq!(interner.resolve(a).as_deref(), Some("alpha"));
    assert_eq!(interner.resolve(b).as_deref(), Some("beta"));
    assert_eq!(interner.resolve(Symbol(u32::MAX)), None);
}

#[test]
fn threads_agree_on_symbols() {
    const THREADS: usize = 8;
    const NAMES: usize = 2000;
    let interner = Interner::new();
    let names: Vec<String> = (0..NAMES).map(|i| format!("name_{i}")).collect();
    // Each thread interns every name, in a different order.
    let results: Vec<HashMap<&str, Symbol>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..THREADS)
            .map(|t| {
                let interner = &interner;
                let names = &names;
                scope.spawn(move || {
                    let mut seen = HashMap::new();
                    for k in 0..NAMES {
                        let name = &names[(k * (t + 1) + t) % NAMES];
                        let symbol = interner.intern(name).expect("interns");
                        seen.insert(name.as_str(), symbol);
                    }
                    for name in names {
                        let symbol = interner.intern(name).expect("interns");
                        seen.insert(name.as_str(), symbol);
                    }
                    seen
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("thread finished"))
            .collect()
    });
    let first = &results[0];
    assert_eq!(first.len(), NAMES);
    for other in &results[1..] {
        assert_eq!(other, first);
    }
    let mut numbers: Vec<u32> = first.values().map(|s| s.0).collect();
    numbers.sort_unstable();
    numbers.dedup();
    assert_eq!(numbers.len(), NAMES, "every name has its own symbol");
    for (name, &symbol) in first {
        assert_eq!(interner.resolve(symbol).as_deref(), Some(*name));
    }
}
