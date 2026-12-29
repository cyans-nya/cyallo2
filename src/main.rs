//! The `cyallo` command line.

mod check;
mod diagnostics;
#[cfg(feature = "tracing")]
mod gc_trace;
mod pretty;
mod run;
#[cfg(test)]
mod test_sources;
mod trace;

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::str::FromStr;

use anstream::AutoStream;
use anstream::stream::RawStream;
use clap::{Parser, Subcommand, ValueEnum};
use cyallo_air::{Options, ThreadError};
use cyallo_highlight::highlight;
use cyallo_lexer::{Interner, SourceBuffer, SourceError, Span, lex};
use cyallo_lsp::{ServerError, run_stdio};
use rustfs_mimalloc::MiMalloc;

use crate::diagnostics::{Level, ShownSource, label, render_problem};
use crate::pretty::{Coloring, Underline};

/// The allocator for the whole program.
#[global_allocator]
static ALLOCATOR: MiMalloc = MiMalloc;

/// Sets the stack size, in bytes, of the threads that run the tools.
const STACK_SIZE_VAR: &str = "CYALLO_STACK_SIZE";

/// Sets how many levels deep a syntax tree may be.
const TREE_HEIGHT_VAR: &str = "CYALLO_MAX_TREE_HEIGHT";

/// Exit status when the source has problems.
const EXIT_PROBLEMS: u8 = 1;

/// Exit status when a file could not be read or the output not written.
const EXIT_IO_FAILURE: u8 = 2;

/// Exit status when a program stopped with a trap.
const EXIT_TRAPPED: u8 = 3;

#[derive(Parser)]
#[command(name = "cyallo", version, about = "The Cyallo language tools")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Print a source file with syntax highlighting, and list its lexing problems.
    Pretty {
        /// The source file, for example `foo.ya` or `foo.yas`.
        file: PathBuf,
        /// When to use colors.
        #[arg(long, value_enum, default_value_t = ColorChoice::Auto)]
        color: ColorChoice,
    },
    /// Check a program: load its module tree from its entry file, with `core`,
    /// resolve its names, and report every problem.
    Check {
        /// A file or folder of the component to check: the nearest folder
        /// above it with a `cyallo.toml`, or the file alone if there is none.
        file: PathBuf,
        /// When to use colors.
        #[arg(long, value_enum, default_value_t = ColorChoice::Auto)]
        color: ColorChoice,
    },
    /// Check a program and, if it has no problems, run `main` from its entry
    /// file on the interpreter and print what it returns.
    Run {
        /// A file or folder of the component to run, as for `check`.
        file: PathBuf,
        /// When to use colors.
        #[arg(long, value_enum, default_value_t = ColorChoice::Auto)]
        color: ColorChoice,
        /// Stop the run after this much work, in bytes of code as the
        /// interpreter counts them: a number, with `k`, `M` or `G` after it
        /// for thousands, millions or billions. `360M` is about half a
        /// second. Without it, a run goes on until it ends.
        #[arg(long, value_name = "WORK", value_parser = run::parse_work)]
        work_limit: Option<u64>,
        /// Translate functions that run long into native code, where this
        /// machine has a back end. Experimental.
        #[arg(long = "enable-jit")]
        jit: bool,
        /// With `--enable-jit`, report on stderr what it did, once `main`
        /// returns.
        #[arg(long, requires = "jit")]
        jit_stats: bool,
        /// Write what the collector does to this file, which is made, or
        /// emptied: a line for each cycle as it ends, with its pauses and
        /// what it freed, then one for the run. Needs cyallo built with the
        /// `tracing` feature.
        #[arg(long, value_name = "FILE")]
        gc_trace: Option<PathBuf>,
    },
    /// Run the language server on standard input and output, for editors.
    Lsp,
}

/// When output has colors.
#[derive(Clone, Copy, ValueEnum)]
enum ColorChoice {
    /// Only if the terminal takes colors, as `NO_COLOR`, `CLICOLOR`,
    /// `CLICOLOR_FORCE` and `TERM` say.
    Auto,
    /// Always.
    Always,
    /// Never.
    Never,
}

impl ColorChoice {
    /// Whether to color output that goes to a stream.
    fn enabled<S: RawStream>(self, stream: &S) -> bool {
        match self {
            Self::Auto => AutoStream::choice(stream) != anstream::ColorChoice::Never,
            Self::Always => true,
            Self::Never => false,
        }
    }
}

/// Why a command could not run to the end.
#[derive(Debug, thiserror::Error)]
enum CliError {
    /// The source file could not be read.
    #[error("cannot read {}: {source}", .path.display())]
    Read { path: PathBuf, source: io::Error },
    /// The file `--gc-trace` names couldn't be written.
    #[cfg(feature = "tracing")]
    #[error("cannot write a GC trace to {}: {source}", .path.display())]
    GcTrace { path: PathBuf, source: io::Error },
    /// The source file is too large to lex.
    #[error("{}: {source}", .path.display())]
    TooLarge { path: PathBuf, source: SourceError },
    /// The output could not be written.
    #[error("cannot write output: {0}")]
    Write(#[from] io::Error),
    /// A problem report could not be rendered.
    #[error("cannot render a problem report: {0}")]
    Render(fmt::Error),
    /// The language server stopped with an error.
    #[error(transparent)]
    Server(ServerError),
    /// [`STACK_SIZE_VAR`] is not a size.
    #[error("{STACK_SIZE_VAR} must be a number of bytes above zero, not {value:?}")]
    StackSize { value: OsString },
    /// [`TREE_HEIGHT_VAR`] is not a height.
    #[error("{TREE_HEIGHT_VAR} must be a number of levels above zero, not {value:?}")]
    TreeHeight { value: OsString },
    /// A thread with the asked-for stack could not be started.
    #[error(transparent)]
    Thread(ThreadError),
    /// The trace asked for can't be given.
    #[error(transparent)]
    Trace(trace::TraceError),
}

impl From<check::CheckError> for CliError {
    fn from(error: check::CheckError) -> Self {
        match error {
            check::CheckError::Write(source) => Self::Write(source),
            check::CheckError::Render(source) => Self::Render(source),
            check::CheckError::Thread(source) => Self::Thread(source),
            #[cfg(feature = "tracing")]
            check::CheckError::GcTrace { path, source } => Self::GcTrace { path, source },
        }
    }
}

/// What a finished command found.
enum Outcome {
    /// Nothing to report.
    Clean,
    /// The source has problems, which were listed on stderr.
    HasProblems,
    /// The program stopped with a trap, which was reported on stderr.
    Trapped,
}

/// The number above zero written in `value`, if it is one.
fn positive<T: FromStr + Default + PartialOrd>(value: &OsStr) -> Option<T> {
    let number = value.to_str()?.parse::<T>().ok()?;
    (number > T::default()).then_some(number)
}

/// The options asked for by the contents of [`STACK_SIZE_VAR`] and
/// [`TREE_HEIGHT_VAR`]. An unset variable leaves the default.
fn options_from(
    stack_size: Option<OsString>,
    tree_height: Option<OsString>,
) -> Result<Options, CliError> {
    let mut options = Options::default();
    if let Some(value) = stack_size {
        match positive(&value) {
            Some(size) => options.stack_size = size,
            None => return Err(CliError::StackSize { value }),
        }
    }
    if let Some(value) = tree_height {
        match positive(&value) {
            Some(height) => options.max_tree_height = height,
            None => return Err(CliError::TreeHeight { value }),
        }
    }
    Ok(options)
}

impl Command {
    /// When the command colors its output.
    fn color(&self) -> ColorChoice {
        match *self {
            Self::Pretty { color, .. } | Self::Check { color, .. } | Self::Run { color, .. } => {
                color
            }
            Self::Lsp => ColorChoice::Auto,
        }
    }
}

/// Runs one command, on the caller's stack.
fn run(command: Command, options: Options) -> Result<Outcome, CliError> {
    match command {
        Command::Pretty { file, color } => pretty(&file, color),
        Command::Check { file, color } => check(&file, color, options),
        Command::Run {
            file,
            color,
            work_limit,
            jit,
            jit_stats,
            gc_trace,
        } => {
            #[cfg(not(feature = "tracing"))]
            if gc_trace.is_some() {
                let asked = "--gc-trace";
                return Err(CliError::Trace(trace::TraceError::Built { asked }));
            }
            let how = run::Execution {
                work_limit,
                jit,
                jit_stats,
                #[cfg(feature = "tracing")]
                gc_trace,
            };
            run_program(&file, color, how, options)
        }
        Command::Lsp => lsp(options),
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let color = cli.command.color();
    // The environment is read here, once: the whole run uses these options.
    let from_environment = options_from(
        std::env::var_os(STACK_SIZE_VAR),
        std::env::var_os(TREE_HEIGHT_VAR),
    );
    let traced = trace::start(
        std::env::var_os(trace::TRACE_VAR),
        std::env::var_os(trace::TARGET_VAR),
    )
    .map_err(CliError::Trace);
    let result = traced.and(from_environment).and_then(|options| {
        // On a thread of our own: the main thread's stack size is the
        // platform's choice, as little as 1 MiB.
        options
            .run(|| run(cli.command, options))
            .map_err(CliError::Thread)?
    });
    match result {
        Ok(Outcome::Clean) => ExitCode::SUCCESS,
        Ok(Outcome::HasProblems) => ExitCode::from(EXIT_PROBLEMS),
        Ok(Outcome::Trapped) => ExitCode::from(EXIT_TRAPPED),
        Err(error) => {
            let label = label(Level::Error, color.enabled(&io::stderr()));
            eprintln!("{label} {error}");
            ExitCode::from(EXIT_IO_FAILURE)
        }
    }
}

/// Fails if `path` is neither a folder with a manifest in it or above it
/// nor a file that can be read: an I/O failure, not a problem of the
/// program.
fn readable(path: &Path) -> Result<(), CliError> {
    let folder = path.is_dir()
        && !cyallo_manifest::locate(path, &cyallo_manifest::Disk)
            .is_ok_and(|root| root.manifest.is_none());
    if folder {
        return Ok(());
    }
    std::fs::read(path)
        .map(|_| ())
        .map_err(|source| CliError::Read {
            path: path.to_path_buf(),
            source,
        })
}

/// `cyallo check`: reports every problem of the program whose entry file is
/// `file` on stderr, and a summary on stdout.
fn check(file: &Path, color: ColorChoice, options: Options) -> Result<Outcome, CliError> {
    readable(file)?;
    let stderr_color = color.enabled(&io::stderr());
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    let checked = check::check(file, stderr_color, &mut stdout, &mut stderr, options)?;
    Ok(if checked.problems == 0 {
        Outcome::Clean
    } else {
        Outcome::HasProblems
    })
}

/// `cyallo run`: reports the program's problems on stderr as `check` does
/// and, if there are none, runs it and prints what `main` returns on
/// stdout.
fn run_program(
    file: &Path,
    color: ColorChoice,
    how: run::Execution,
    options: Options,
) -> Result<Outcome, CliError> {
    readable(file)?;
    let stderr_color = color.enabled(&io::stderr());
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    Ok(
        match run::run(file, stderr_color, how, &mut stdout, &mut stderr, options)? {
            run::RunOutcome::Returned => Outcome::Clean,
            run::RunOutcome::NotRun => Outcome::HasProblems,
            run::RunOutcome::Stopped => Outcome::Trapped,
        },
    )
}

/// `cyallo lsp`: serves an editor over standard input and output. Standard
/// output carries the protocol, so nothing else may be printed to it.
fn lsp(options: Options) -> Result<Outcome, CliError> {
    run_stdio(options).map_err(CliError::Server)?;
    Ok(Outcome::Clean)
}

/// `cyallo pretty`: highlights `file` on stdout and lists its lexing
/// problems on stderr.
fn pretty(file: &Path, color: ColorChoice) -> Result<Outcome, CliError> {
    let bytes = std::fs::read(file).map_err(|source| CliError::Read {
        path: file.to_path_buf(),
        source,
    })?;
    let src = SourceBuffer::new(bytes).map_err(|source| CliError::TooLarge {
        path: file.to_path_buf(),
        source,
    })?;
    let lexed = lex(&src, &Interner::new());

    // The text is shown even when it has problems: they are underlined in it,
    // and explained on stderr.
    let coloring = if color.enabled(&io::stdout()) {
        Coloring::Color(Underline::detect())
    } else {
        Coloring::Plain
    };
    let problem_spans: Vec<Span> = lexed.diagnostics.iter().map(|p| p.span()).collect();
    let spans = highlight(&lexed);
    let mut stdout = BufWriter::new(io::stdout().lock());
    pretty::render(src.bytes(), &spans, &problem_spans, coloring, &mut stdout)?;
    stdout.flush()?;

    let stderr_color = color.enabled(&io::stderr());
    let shown = ShownSource::new(
        file.display().to_string(),
        src.bytes(),
        &spans,
        stderr_color,
    );
    let mut stderr = io::stderr().lock();
    for problem in &lexed.diagnostics {
        let report = render_problem(&shown, problem, stderr_color).map_err(CliError::Render)?;
        writeln!(stderr, "{report}")?;
    }
    Ok(if lexed.diagnostics.is_empty() {
        Outcome::Clean
    } else {
        Outcome::HasProblems
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(stack_size: Option<&str>, tree_height: Option<&str>) -> Option<Options> {
        options_from(stack_size.map(Into::into), tree_height.map(Into::into)).ok()
    }

    #[test]
    fn the_options_come_from_the_environment() {
        assert_eq!(options(None, None), Some(Options::default()));
        let asked = Options {
            stack_size: 1_048_576,
            max_tree_height: 200,
        };
        assert_eq!(options(Some("1048576"), Some("200")), Some(asked));
        for bad in ["", "0", "-1", "8MiB", " 4096"] {
            assert_eq!(options(Some(bad), None), None, "{bad:?}");
            assert_eq!(options(None, Some(bad)), None, "{bad:?}");
        }
    }
}
