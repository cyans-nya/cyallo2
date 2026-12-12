//! What a trait `impl` owes its trait.

use super::*;

fn reports(source: &str) -> Vec<String> {
    let (program, analysis) = check(source);
    errors(&program, &analysis)
}

fn accepts(source: &str) {
    assert_eq!(reports(source), Vec::<String>::new(), "{source}");
}

#[test]
fn an_associated_type_built_with_a_lifetime_is_that_type() {
    // A value can't write `'a`; it is elided, and the type still meets the
    // trait's bound through the `impl` for it.
    let source = |args: &str| {
        format!(
            "fn W('a, const T: type) -> type {{ record {{ r: &'a T }} }} \
             const A = trait {{}}; impl['a, T] A for W('a, T) {{}} \
             const It = trait {{ const Item: A; }}; \
             impl['a, T] It for &'a T {{ const Item = W({args}); }} proc main() {{}}"
        )
    };
    accepts(&source("T"));
    for wrong in ["", "T, T"] {
        assert!(!reports(&source(wrong)).is_empty(), "{wrong:?}");
    }
}
