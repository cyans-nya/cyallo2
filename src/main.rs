//! The `cyallo` command line.

mod check;
mod diagnostics;
mod pretty;
#[cfg(test)]
mod test_sources;

use std::fmt;
use std::io::{self, BufWriter, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use cyallo_highlight::highlight;
use cyallo_lexer::{Interner, SourceBuffer, SourceError, Span, lex};
use cyallo_lsp::{ServerError, run_stdio};
use mimalloc::MiMalloc;

use crate::diagnostics::{ShownSource, render_problem};
use crate::pretty::{Style, Underline};

/// The allocator for the whole program.
#[global_allocator]
static ALLOCATOR: MiMalloc = MiMalloc;

/// Exit status when the source has problems.
const EXIT_PROBLEMS: u8 = 1;

/// Exit status when a file could not be read or the output not written.
const EXIT_IO_FAILURE: u8 = 2;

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
        /// The entry file, for example `main.ya`. Its `mod` items are found
        /// next to it.
        file: PathBuf,
        /// When to use colors.
        #[arg(long, value_enum, default_value_t = ColorChoice::Auto)]
        color: ColorChoice,
    },
    /// Run the language server on standard input and output, for editors.
    Lsp,
}

/// When output has colors.
#[derive(Clone, Copy, ValueEnum)]
enum ColorChoice {
    /// Only for a terminal, and not if `NO_COLOR` is set.
    Auto,
    /// Always.
    Always,
    /// Never.
    Never,
}

impl ColorChoice {
    /// Whether to color output that goes to a stream.
    fn enabled(self, stream_is_terminal: bool) -> bool {
        match self {
            Self::Auto => stream_is_terminal && std::env::var_os("NO_COLOR").is_none(),
            Self::Always => true,
            Self::Never => false,
        }
    }
}

/// Why a command could not run to the end.
enum CliError {
    /// The source file could not be read.
    Read { path: PathBuf, source: io::Error },
    /// The source file is too large to lex.
    TooLarge { path: PathBuf, source: SourceError },
    /// The output could not be written.
    Write(io::Error),
    /// A problem report could not be rendered.
    Render(fmt::Error),
    /// The language server stopped with an error.
    Server(ServerError),
}

impl From<check::CheckError> for CliError {
    fn from(error: check::CheckError) -> Self {
        match error {
            check::CheckError::Write(source) => Self::Write(source),
            check::CheckError::Render(source) => Self::Render(source),
        }
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read { path, source } => write!(f, "cannot read {}: {source}", path.display()),
            Self::TooLarge { path, source } => write!(f, "{}: {source}", path.display()),
            Self::Write(source) => write!(f, "cannot write output: {source}"),
            Self::Render(source) => write!(f, "cannot render a problem report: {source}"),
            Self::Server(source) => write!(f, "{source}"),
        }
    }
}

impl From<io::Error> for CliError {
    fn from(source: io::Error) -> Self {
        Self::Write(source)
    }
}

/// What a finished command found.
enum Outcome {
    /// Nothing to report.
    Clean,
    /// The source has problems, which were listed on stderr.
    HasProblems,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match cli.command {
        Command::Pretty { file, color } => pretty(&file, color),
        Command::Check { file, color } => check(&file, color),
        Command::Lsp => lsp(),
    };
    match result {
        Ok(Outcome::Clean) => ExitCode::SUCCESS,
        Ok(Outcome::HasProblems) => ExitCode::from(EXIT_PROBLEMS),
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::from(EXIT_IO_FAILURE)
        }
    }
}

/// `cyallo check`: reports every problem of the program whose entry file is
/// `file` on stderr, and a summary on stdout.
fn check(file: &Path, color: ColorChoice) -> Result<Outcome, CliError> {
    // Read once here so a missing entry file is an I/O failure, not a problem.
    std::fs::metadata(file).map_err(|source| CliError::Read {
        path: file.to_path_buf(),
        source,
    })?;
    let stderr_color = color.enabled(io::stderr().is_terminal());
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    let checked = check::check(file, stderr_color, &mut stdout, &mut stderr)?;
    Ok(if checked.problems == 0 {
        Outcome::Clean
    } else {
        Outcome::HasProblems
    })
}

/// `cyallo lsp`: serves an editor over standard input and output. Standard
/// output carries the protocol, so nothing else may be printed to it.
fn lsp() -> Result<Outcome, CliError> {
    run_stdio().map_err(CliError::Server)?;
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
    let style = if color.enabled(io::stdout().is_terminal()) {
        Style::Color(Underline::detect())
    } else {
        Style::Plain
    };
    let problem_spans: Vec<Span> = lexed.diagnostics.iter().map(|p| p.span()).collect();
    let spans = highlight(&lexed);
    let mut stdout = BufWriter::new(io::stdout().lock());
    pretty::render(src.bytes(), &spans, &problem_spans, style, &mut stdout)?;
    stdout.flush()?;

    let stderr_color = color.enabled(io::stderr().is_terminal());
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
