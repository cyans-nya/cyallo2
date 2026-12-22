//! What may be lowered: only a program no earlier stage found an error in.
//!
//! The lexer, the parser, HIR lowering, AIR and MIR each recover from an
//! error and go on, so that one run reports as much as it can. Bytecode is
//! where that stops: what was recovered is a guess, and a body MIR rejects
//! may not be sound to run. [`lower`](super::lower) asks [`gate`] itself,
//! so no caller can skip it.

use cyallo_mir::MirAlloc;
use std::fmt;

use cyallo_air::{AnalysisRef, Program};
use cyallo_mir::{Mir, MirError};

/// Why a program isn't lowered. A warning is not an error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rejected {
    /// Loading, lexing, parsing, HIR lowering or analysis found this many
    /// errors.
    Earlier { errors: usize },
    /// MIR's checks found these.
    Mir(Vec<MirError>),
}

impl fmt::Display for Rejected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Earlier { errors: 1 } => f.write_str("the program has an error to fix first"),
            Self::Earlier { errors } => {
                write!(f, "the program has {errors} errors to fix first")
            }
            Self::Mir(errors) => {
                f.write_str("the program has problems to fix first")?;
                for error in errors {
                    write!(f, "\n  {error}")?;
                }
                Ok(())
            }
        }
    }
}

/// Fails if any stage before bytecode found an error in `program`.
pub fn gate<'a, A: MirAlloc>(
    program: &'a Program,
    analysis: impl Into<AnalysisRef<'a>>,
    mir: &Mir<A>,
) -> Result<(), Rejected> {
    let analysis = analysis.into();
    gate_earlier(program, analysis)?;
    gate_mir(mir)
}

/// Fails if any stage before MIR found an error in `program`: what stops
/// a program even when [`MirChecks::LetThrough`](super::MirChecks) lets
/// MIR's problems pass.
pub fn gate_earlier<'a>(
    program: &'a Program,
    analysis: impl Into<AnalysisRef<'a>>,
) -> Result<(), Rejected> {
    let analysis = analysis.into();
    let syntax: usize = program
        .files
        .iter()
        .map(|f| f.lex_errors.len() + f.parse_errors.len() + f.lower_errors.len())
        .sum();
    let errors = syntax
        + program
            .errors
            .iter()
            .chain(analysis.errors)
            .filter(|e| !e.is_warning())
            .count();
    if errors > 0 {
        return Err(Rejected::Earlier { errors });
    }
    Ok(())
}

/// Fails if MIR's checks found a problem.
fn gate_mir<A: MirAlloc>(mir: &Mir<A>) -> Result<(), Rejected> {
    let found: Vec<MirError> = mir
        .errors
        .iter()
        .filter(|e| !e.is_warning())
        .cloned()
        .collect();
    if found.is_empty() {
        Ok(())
    } else {
        Err(Rejected::Mir(found))
    }
}
