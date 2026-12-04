//! The Run button: runs `main` from the source on the interpreter, within
//! the work limit the page gives (Q39).

use cyallo_run::{Limits, Returned, RunError, run};

use crate::air::load;
use crate::json::Json;

/// Runs the whole-file `source`, doing at most `work` ([`Limits::work`]),
/// and writes the outcome: `{ status, value, type, message, interrupts }`,
/// where `status` is `returned`, `not_run` or `stopped`. What the program
/// prints through `debug` goes to `printed` as it runs (Q43.5).
pub fn run_source(source: &[u8], work: u64, printed: &mut dyn std::io::Write) -> String {
    let mut j = Json::default();
    j.begin_object();
    let (program, analysed) = load(source);
    let outcome = match &analysed {
        Some((component, analysis)) => {
            let limits = Limits {
                work,
                ..Limits::default()
            };
            run(&program, analysis, *component, limits, printed)
        }
        None => Err(RunError::NoMain),
    };
    match outcome {
        Ok(ran) => {
            j.field_str("status", "returned");
            let (value, ty) = match &ran.result {
                Returned::Unit => (Some("()"), None),
                Returned::Value(value) => (Some(value.as_str()), None),
                Returned::Unshown { ty } => (None, Some(ty.as_str())),
            };
            j.key("value");
            optional(&mut j, value);
            j.key("type");
            optional(&mut j, ty);
            j.key("message");
            j.null();
            j.field_num("interrupts", ran.interrupts);
        }
        Err(error) => {
            let status = match error {
                RunError::Trap(_) => "stopped",
                _ => "not_run",
            };
            j.field_str("status", status);
            j.key("value");
            j.null();
            j.key("type");
            j.null();
            j.field_str("message", &error.to_string());
            j.key("interrupts");
            j.null();
        }
    }
    j.end_object();
    j.finish()
}

/// A string, or `null`.
fn optional(j: &mut Json, value: Option<&str>) {
    match value {
        Some(value) => j.string(value),
        None => j.null(),
    }
}

#[cfg(test)]
mod tests {
    use super::run_source;

    /// Enough for these programs, and little enough that the one that
    /// never ends stops at once in a debug build.
    const WORK: u64 = 1_000;

    #[test]
    fn a_run_returns_stops_or_is_not_run() {
        let returned = run_source(b"proc main() -> i64 { 6 * 7 }", WORK, &mut std::io::sink());
        assert!(returned.contains(r#""status":"returned""#), "{returned}");
        assert!(returned.contains(r#""value":"42""#), "{returned}");

        let stopped = run_source(
            b"proc main() -> i64 { let mut i: i64 = 0; loop { i = i & 1; } }",
            WORK,
            &mut std::io::sink(),
        );
        assert!(stopped.contains(r#""status":"stopped""#), "{stopped}");
        assert!(stopped.contains("work limit"), "{stopped}");

        let mut printed = Vec::new();
        let returned = run_source(
            br#"proc main() { debug::println(&7); debug::print("x"); loop {} }"#,
            WORK,
            &mut printed,
        );
        assert!(returned.contains("work limit"), "{returned}");
        assert_eq!(printed, b"7\nx");

        let not_run = run_source(b"proc main() -> i64 { true }", WORK, &mut std::io::sink());
        assert!(not_run.contains(r#""status":"not_run""#), "{not_run}");
        assert!(not_run.contains("not run"), "{not_run}");
    }
}
