//! Analysis on demand: what a lookup reaches, and what it shares.

use super::*;

#[test]
fn only_what_main_reaches_is_reachable() {
    let files = [(
        "main.ya",
        "const Point = record { x: f64 };
         impl Point { fn len(&self) -> f64 { helper() } }
         fn helper() -> f64 { 1.0 }
         fn unused() { never() }
         fn never() {}
         proc main() { let p: Point = .{ x: 1.0 }; }",
    )];
    let (program, _, analysis) = check(&files);
    assert_eq!(errors(&program, &analysis), Vec::<String>::new());
    assert_eq!(reached(&files), ["main", "Point", "impl", "helper"]);
}

/// A host that looks up two handlers, which share a check.
const HANDLERS: &str = "proc check_precond() {}
     pub proc fetch() { check_precond(); only_fetch(); }
     pub proc websocket() { check_precond(); }
     proc only_fetch() {}
     proc unused() {}";

#[test]
fn what_two_lookups_share_is_analyzed_once() {
    let (mut analyzer, entry) = host(&[("main.ya", HANDLERS)]);
    let fetch = require(&mut analyzer, entry, "fetch");
    let websocket = require(&mut analyzer, entry, "websocket");
    assert_eq!(
        names(analyzer.program(), &fetch.new),
        ["fetch", "check_precond", "only_fetch"]
    );
    assert_eq!(names(analyzer.program(), &websocket.new), ["websocket"]);
    assert_eq!(fetch.errors, []);
    assert_eq!(websocket.errors, []);
    // Asking again finds nothing new.
    assert_eq!(require(&mut analyzer, entry, "fetch").new, []);
    // No entry point is asked for: `main` is a name like any other.
    assert_eq!(
        analyzer.require(entry, "main").err(),
        Some(RequireError::Missing)
    );
}

#[test]
fn a_lookup_goes_through_imports_and_says_why_it_fails() {
    let ask = |main: &str| {
        let (mut analyzer, entry) = host(&[
            ("main.ya", main),
            (
                "fetcher.ya",
                "pub proc fetch() {} pub const E = enum { V };",
            ),
        ]);
        let found = analyzer.require(entry, "fetch");
        found.map(|r| names(analyzer.program(), &r.new))
    };
    for main in [
        "mod fetcher; use fetcher::fetch;",
        "mod fetcher; use fetcher::fetch as h; use h as fetch;",
        "mod fetcher; use fetcher::*;",
    ] {
        assert_eq!(ask(main), Ok(vec!["fetch".to_owned()]), "{main}");
    }
    assert_eq!(ask("mod fetcher;"), Err(RequireError::Missing));
    for main in [
        "mod fetcher; use fetcher as fetch;",
        "mod fetcher; use fetcher::E::V as fetch;",
    ] {
        assert!(
            matches!(ask(main), Err(RequireError::NotAnItem(_))),
            "{main}"
        );
    }
    assert_eq!(
        ask("mod fetcher; mod b { pub proc fetch() {} } use fetcher::*; use b::*;"),
        Err(RequireError::Ambiguous)
    );
    for main in [
        "mod fetcher; use fetcher::fetsh as fetch;",
        "use gone::fetch;",
        "use gone::*;",
        "mod fetcher; use fetcher::fetch::*;",
    ] {
        assert!(
            matches!(
                ask(main),
                Err(RequireError::Import(AirError::Unresolved { .. }))
            ),
            "{main}: {:?}",
            ask(main)
        );
    }
}

#[test]
fn errors_are_those_of_what_a_lookup_reaches() {
    let text = "proc shared() { in_shared; }
         pub proc fetch() { shared(); in_fetch; }
         pub proc websocket() { shared(); loop {} break; }
         proc unused() { in_unused; return; }";
    let files = [("main.ya", text)];
    // A tool sees them all.
    let (program, _, analysis) = check(&files);
    assert_eq!(errors(&program, &analysis).len(), 4);

    let (mut analyzer, entry) = host(&files);
    let fetch = require(&mut analyzer, entry, "fetch");
    let websocket = require(&mut analyzer, entry, "websocket");
    let found = |r: &Required| {
        let mut found = placed(analyzer.program(), &analyzer.analysis().types, &r.errors);
        found.sort();
        found
    };
    let missing = |name: &str| format!("main.ya `{name}`: cannot find this name");
    assert_eq!(found(&fetch), [missing("in_fetch"), missing("in_shared")]);
    // `shared` was walked for `fetch`, and still counts here.
    assert_eq!(
        found(&websocket),
        [
            "main.ya `break`: `break` outside a loop".to_owned(),
            missing("in_shared"),
        ]
    );
}

#[test]
fn an_impl_waits_for_both_of_its_sides() {
    let (mut analyzer, entry) = host(&[(
        "main.ya",
        "const S = record {};
         const Show = trait { proc show(&self); };
         impl Show for S { proc show(&self) { in_impl(); } }
         proc in_impl() {}
         pub proc makes() { let s = S{}; }
         pub proc shows(x: &dyn Show) {}",
    )]);
    let makes = require(&mut analyzer, entry, "makes");
    assert_eq!(names(analyzer.program(), &makes.new), ["makes", "S"]);
    let shows = require(&mut analyzer, entry, "shows");
    assert_eq!(
        names(analyzer.program(), &shows.new),
        ["shows", "Show", "impl", "in_impl"]
    );
}

#[test]
fn problems_on_an_unused_impl_are_not_a_runs() {
    let files = [(
        "main.ya",
        "const S = record {};
         impl Missing for S { proc f(&self) { nope; } }
         impl Gone { proc g(&self) {} }
         proc main() {}
         #[lang = \"Range\"] const Mine = record {};
         pub proc uses_mine() { let m = Mine{}; }",
    )];
    let (program, _, analysis) = check(&files);
    assert_eq!(errors(&program, &analysis).len(), 4);
    let (mut analyzer, entry) = host(&files);
    let main = require(&mut analyzer, entry, "main");
    assert_eq!(
        placed(analyzer.program(), &analyzer.analysis().types, &main.errors),
        Vec::<String>::new()
    );
    let mine = require(&mut analyzer, entry, "uses_mine");
    assert_eq!(
        placed(analyzer.program(), &analyzer.analysis().types, &mine.errors),
        ["main.ya `#[lang = \"Range\"]`: only `core` can bind lang items"]
    );
}
