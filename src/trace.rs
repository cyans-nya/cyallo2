//! `CYALLO_TRACE`: which trace events to print on stderr, with the
//! `tracing` feature.
//!
//! It is a comma-separated list of targets, `<feature>:<what>`, where a
//! feature alone names all of its targets: `jit` is `jit:compile`,
//! `jit:enter` and `jit:exit`. `CYALLO_TRACE_TARGET` names a file to write
//! them to in place of stderr; it is created, or emptied.
//!
//! Each line is the target and its fields, the target colored by feature on
//! a terminal. A file gets no color, nor does anything with `NO_COLOR` set.
//!
//! A build without the feature refuses either variable: nobody asking for a
//! trace should get silence for it.

#[cfg(feature = "tracing")]
use anstyle::AnsiColor;
use std::ffi::OsString;
use std::fmt;

/// The variable saying what to trace.
pub const TRACE_VAR: &str = "CYALLO_TRACE";

/// The variable saying where to.
pub const TARGET_VAR: &str = "CYALLO_TRACE_TARGET";

/// Why what was asked for can't be traced.
#[derive(Debug)]
pub enum TraceError {
    /// The binary was built without the feature.
    #[cfg(not(feature = "tracing"))]
    Built { variable: &'static str },
    /// The file asked for couldn't be opened.
    #[cfg(feature = "tracing")]
    File {
        path: std::path::PathBuf,
        source: std::io::Error,
    },
    /// Stderr couldn't be opened again.
    #[cfg(feature = "tracing")]
    Stderr(std::io::Error),
    /// Something else listens already.
    #[cfg(feature = "tracing")]
    Subscriber(tracing_subscriber::util::TryInitError),
}

impl fmt::Display for TraceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            #[cfg(not(feature = "tracing"))]
            Self::Built { variable } => write!(
                f,
                "{variable} is set, but cyallo was built without the `tracing` feature"
            ),
            #[cfg(feature = "tracing")]
            Self::File {
                ref path,
                ref source,
            } => write!(f, "cannot write a trace to {}: {source}", path.display()),
            #[cfg(feature = "tracing")]
            Self::Stderr(ref error) => write!(f, "cannot open stderr to trace on: {error}"),
            #[cfg(feature = "tracing")]
            Self::Subscriber(ref error) => write!(f, "cannot start tracing: {error}"),
        }
    }
}

/// True if `wanted`, as the variable holds it, names `target`.
#[cfg(any(feature = "tracing", test))]
fn names(wanted: &str, target: &str) -> bool {
    wanted.split(',').map(str::trim).any(|name| {
        !name.is_empty()
            && target
                .strip_prefix(name)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(':'))
    })
}

/// Writes the events `wanted` names from now on, to `path` if there is one.
/// Traces nothing if neither variable is set.
#[cfg(feature = "tracing")]
pub fn start(wanted: Option<OsString>, path: Option<OsString>) -> Result<(), TraceError> {
    use std::sync::Arc;

    use tracing_subscriber::filter::filter_fn;
    use tracing_subscriber::layer::{Layer as _, SubscriberExt as _};
    use tracing_subscriber::util::SubscriberInitExt as _;

    let Some(wanted) = wanted else {
        return Ok(());
    };
    let wanted: Box<str> = wanted.to_string_lossy().into();
    let color = path.is_none()
        && anstream::AutoStream::choice(&std::io::stderr()) != anstream::ColorChoice::Never;
    let writer = match path {
        Some(path) => std::fs::File::create(&path).map_err(|source| TraceError::File {
            path: path.into(),
            source,
        })?,
        None => stderr().map_err(TraceError::Stderr)?,
    };
    let layer = tracing_subscriber::fmt::layer()
        .with_ansi(color)
        .event_format(Line)
        .with_writer(Arc::new(writer))
        .with_filter(filter_fn(move |event| names(&wanted, event.target())));
    tracing_subscriber::registry()
        .with(layer)
        .try_init()
        .map_err(TraceError::Subscriber)
}

/// An event's line: its target, then its fields.
#[cfg(feature = "tracing")]
struct Line;

/// The color of each feature's targets.
#[cfg(feature = "tracing")]
const COLORS: [(&str, AnsiColor); 4] = [
    ("jit", AnsiColor::Cyan),
    ("gc", AnsiColor::Green),
    ("interp", AnsiColor::Yellow),
    ("lower", AnsiColor::Blue),
];

#[cfg(feature = "tracing")]
impl<S, N> tracing_subscriber::fmt::FormatEvent<S, N> for Line
where
    S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
    N: for<'a> tracing_subscriber::fmt::FormatFields<'a> + 'static,
{
    fn format_event(
        &self,
        context: &tracing_subscriber::fmt::FmtContext<'_, S, N>,
        mut writer: tracing_subscriber::fmt::format::Writer<'_>,
        event: &tracing::Event<'_>,
    ) -> fmt::Result {
        use tracing_subscriber::fmt::FormatFields as _;

        let target = event.metadata().target();
        if writer.has_ansi_escapes() {
            let color = COLORS
                .iter()
                .find(|(feature, _)| names(feature, target))
                .map_or(AnsiColor::Magenta, |&(_, color)| color);
            let style = color.on_default();
            write!(writer, "{style}{target:<16}{style:#} ")?;
        } else {
            write!(writer, "{target:<16} ")?;
        }
        context.format_fields(writer.by_ref(), event)?;
        writeln!(writer)
    }
}

/// Stderr, to write to without `std`'s lock: a command holds that for its
/// whole run, while events come from the thread it runs on and others.
#[cfg(all(feature = "tracing", unix))]
fn stderr() -> std::io::Result<std::fs::File> {
    use std::os::fd::AsFd as _;

    Ok(std::io::stderr().as_fd().try_clone_to_owned()?.into())
}

#[cfg(all(feature = "tracing", windows))]
fn stderr() -> std::io::Result<std::fs::File> {
    use std::os::windows::io::AsHandle as _;

    Ok(std::io::stderr().as_handle().try_clone_to_owned()?.into())
}

/// Refuses either variable.
#[cfg(not(feature = "tracing"))]
pub fn start(wanted: Option<OsString>, path: Option<OsString>) -> Result<(), TraceError> {
    match (wanted, path) {
        (Some(_), _) => Err(TraceError::Built {
            variable: TRACE_VAR,
        }),
        (None, Some(_)) => Err(TraceError::Built {
            variable: TARGET_VAR,
        }),
        (None, None) => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::names;

    #[test]
    fn a_feature_names_its_targets_and_no_others() {
        assert!(names("jit", "jit:enter"));
        assert!(names("gc, jit:exit", "jit:exit"));
        assert!(names("jit:exit", "jit:exit"));
        assert!(!names("jit:exit", "jit:enter"));
        assert!(!names("ji", "jit:enter"));
        assert!(!names("", "jit:enter"));
        assert!(!names(",", "jit:enter"));
    }
}
