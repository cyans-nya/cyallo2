//! The Run button: runs `main` from the source on the interpreter, within
//! the limits the page gives (Q39).

use cyallo_run::{GcEvent, Limits, Returned, RunError, run_watched};

use crate::air::load;
use crate::json::Json;

/// Runs the whole-file `source` within `limits` and writes the outcome:
/// `{ status, value, type, message, interrupts }`, where `status` is
/// `returned`, `not_run` or `stopped`. What the program prints through
/// `debug` goes to `printed` as it runs (Q43.5), and `collector` is told
/// what the collector does.
pub fn run_source(
    source: &[u8],
    limits: Limits,
    printed: &mut dyn std::io::Write,
    collector: &mut dyn FnMut(GcEvent),
) -> String {
    let mut j = Json::default();
    j.begin_object();
    let (program, analysed) = load(source);
    let outcome = match &analysed {
        Some((component, analysis)) => {
            run_watched(&program, analysis, *component, limits, printed, collector)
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
    use cyallo_run::{GcEvent, Limits};

    use super::run_source;

    /// Enough for these programs, and little enough that the one that
    /// never ends stops at once in a debug build.
    const WORK: u64 = 1_000;

    /// Runs `source` within `limits`, giving the outcome and how many
    /// collection cycles ended.
    fn run_in(source: &[u8], limits: Limits, printed: &mut dyn std::io::Write) -> (String, u64) {
        let mut cycles = 0;
        let outcome = run_source(source, limits, printed, &mut |event| {
            cycles += u64::from(matches!(event, GcEvent::Swept { .. }));
        });
        (outcome, cycles)
    }

    /// As [`run_in`], with only the work limit [`WORK`].
    fn run_briefly(source: &[u8], printed: &mut dyn std::io::Write) -> String {
        let limits = Limits {
            work: WORK,
            ..Limits::default()
        };
        run_in(source, limits, printed).0
    }

    #[test]
    fn a_run_returns_stops_or_is_not_run() {
        let returned = run_briefly(b"proc main() -> i64 { 6 * 7 }", &mut std::io::sink());
        assert!(returned.contains(r#""status":"returned""#), "{returned}");
        assert!(returned.contains(r#""value":"42""#), "{returned}");

        let stopped = run_briefly(
            b"proc main() -> i64 { let mut i: i64 = 0; loop { i = i & 1; } }",
            &mut std::io::sink(),
        );
        assert!(stopped.contains(r#""status":"stopped""#), "{stopped}");
        assert!(stopped.contains("work limit"), "{stopped}");

        let mut printed = Vec::new();
        let returned = run_briefly(
            br#"proc main() { debug::println(&7); debug::print("x"); loop {} }"#,
            &mut printed,
        );
        assert!(returned.contains("work limit"), "{returned}");
        assert_eq!(printed, b"7\nx");

        let not_run = run_briefly(b"proc main() -> i64 { true }", &mut std::io::sink());
        assert!(not_run.contains(r#""status":"not_run""#), "{not_run}");
        assert!(not_run.contains("not run"), "{not_run}");
    }

    #[test]
    fn each_limit_stops_a_run_that_passes_it() {
        let stopped = |source: &[u8], limits: Limits, why: &str| {
            let (outcome, _) = run_in(source, limits, &mut std::io::sink());
            assert!(outcome.contains(r#""status":"stopped""#), "{outcome}");
            assert!(outcome.contains(why), "{outcome}");
        };
        let keeps = b"const Link = enum { End, To: gc Node };
            const Node = record { val: i64, next: Link };
            proc main() -> i64 {
                let mut head = Link::End;
                let mut i: i64 = 0;
                while i < 100000 {
                    head = Link::To(gc Node { val: i, next: head });
                    i = i + 1;
                }
                match &head { Link::To(n) => n.val, Link::End => 0 }
            }";
        let heap = Limits {
            heap: Some(1 << 20),
            ..Limits::default()
        };
        stopped(keeps, heap, "ran out of memory");
        let deep = b"proc deep(n: i64) -> i64 {
                let xs = [n; 64];
                if n == 0 { 0 } else { deep(n - 1) + xs[0] - n }
            }
            proc main() -> i64 { deep(1000) }";
        let stack = Limits {
            stack_registers: 1 << 10,
            ..Limits::default()
        };
        stopped(deep, stack, "stack overflow");
        let area = Limits {
            area_bytes: 16 << 10,
            ..Limits::default()
        };
        stopped(deep, area, "stack overflow");
    }

    /// The page's garbage collection examples do what they say, under its
    /// default limits, and each makes the collector run.
    #[test]
    fn the_gc_examples_run_as_they_say() {
        // The page's default work budget.
        const DEFAULT_WORK: u64 = 360_000_000;
        let examples = [
            (
                include_str!("../../web/src/lib/examples/gc-churn.ya"),
                r#""value":"19999900000""#,
            ),
            (
                include_str!("../../web/src/lib/examples/gc-live-set.ya"),
                r#""value":"1249975000""#,
            ),
            (
                include_str!("../../web/src/lib/examples/gc-weak.ya"),
                r#""value":"42""#,
            ),
            (
                include_str!("../../web/src/lib/examples/gc-vec.ya"),
                r#""value":"1999900000""#,
            ),
            (
                include_str!("../../web/src/lib/examples/gc-out-of-memory.ya"),
                "ran out of memory",
            ),
        ];
        for (source, expected) in examples {
            let limits = Limits {
                work: DEFAULT_WORK,
                ..Limits::default()
            };
            let mut printed = Vec::new();
            let (outcome, cycles) = run_in(source.as_bytes(), limits, &mut printed);
            assert!(outcome.contains(expected), "{source}\n{outcome}");
            assert!(cycles >= 5, "{cycles} cycles:\n{source}");
            if source.contains("watch()") {
                let printed = String::from_utf8_lossy(&printed);
                assert_eq!(printed, "the node is still there\nthe node was collected\n");
            }
        }
    }
}
