//! The hook through which checking runs code as bytecode (Q44).
//!
//! Crates go air ← mir ← bytecode ← interp, so AIR can't build MIR or run
//! the interpreter itself. A higher crate implements [`Evaluate`], and
//! checking calls it whenever it needs a `const`'s value, pausing the body
//! it is checking (Q44.2). An integer literal nothing types runs as
//! `core::Int` (Q44.7). What the evaluator can't run yet (a value in
//! memory, a type value) falls back to the HIR evaluator, until types as
//! data replace it (Q44.6).

use rustc_hash::FxHashSet as HashSet;

use crate::AnalysisRef;
use crate::program::{FileId, Program};
use crate::res::DefId;
use cyallo_lexer::Span;

use super::value::MAX_CALL_DEPTH;
use super::{Builder, ConstClass, FUEL, Value};
use crate::error::AirError;

/// The most bytes the frame areas of code run while checking may take: its
/// memory limit (Q17.5, Q44.5), a placeholder, as the fuel is, for the
/// host to set. One word for each value the HIR evaluator's limit counts.
pub const EVAL_AREA_BYTES: usize = super::MAX_VALUES as usize * size_of::<u64>();

/// The most bytes the heap of code run while checking may take, for its
/// `rc` values and big `Int`s (Q44.7): as much as the frame areas.
pub const EVAL_HEAP_BYTES: usize = EVAL_AREA_BYTES;

/// The most registers the stack of code run while checking may hold: a
/// frame of up to this many per call [`super::MAX_CALL_DEPTH`] deep.
pub const EVAL_REGISTERS: usize = (super::MAX_CALL_DEPTH as usize) << REGISTERS_PER_CALL_LOG2;

/// Each nested call's share of [`EVAL_REGISTERS`], as a power of two.
const REGISTERS_PER_CALL_LOG2: u32 = 12;

/// What checking asks an [`Evaluate`] to run.
#[derive(Clone, Copy)]
pub struct ConstRequest<'a> {
    /// The program.
    pub program: &'a Program,
    /// The analysis so far: `def`'s body is checked, and so is every body
    /// in `ready`.
    pub analysis: AnalysisRef<'a>,
    /// The `const` item whose value is wanted.
    pub def: DefId,
    /// The routines and `const`s checked without an error: those whose
    /// MIR may be built. Ask for any other in [`Evaluated::Needs`].
    pub ready: &'a HashSet<DefId>,
    /// Units of fuel: one per call and per loop back edge (Q17.5).
    pub fuel: u64,
    /// How deeply calls may nest.
    pub depth: u32,
    /// How many bytes the frame areas may take.
    pub area: usize,
    /// How many bytes the heap may take.
    pub heap: usize,
    /// How many registers the stack may hold.
    pub registers: usize,
}

/// What running a `const` gave.
#[derive(Clone, Debug, PartialEq)]
pub enum Evaluated {
    /// Its value.
    Value(Value),
    /// What has to happen first: routines whose bodies aren't checked yet,
    /// and `const`s not evaluated yet. Checking does that and asks again.
    Needs {
        /// Routines to check.
        bodies: Vec<DefId>,
        /// `const`s to evaluate.
        consts: Vec<DefId>,
    },
    /// It can't run as bytecode yet; the HIR evaluator runs it instead.
    Cannot,
    /// It panicked, at `span` in `file`, or at the `const` if `None`.
    Panic {
        /// Where, when known.
        place: Option<(FileId, Span)>,
        /// Why.
        message: String,
    },
    /// It ran out of fuel.
    Fuel,
    /// Calls nested too deeply.
    TooDeep,
    /// It took more memory than allowed.
    Memory,
}

/// Runs `const` items as bytecode while checking.
pub trait Evaluate {
    /// Runs the `const` `request.def`.
    fn run_const(&mut self, request: ConstRequest<'_>) -> Evaluated;
}

/// What running a `const` as bytecode came to.
pub(super) enum Attempt {
    /// It ran: its value, or `None` once what stopped it is reported.
    Ran(Option<Value>),
    /// It can't run as bytecode; the HIR evaluator runs it.
    Fallback,
}

impl Builder<'_> {
    /// Runs the `const` `def` as bytecode through the evaluator (Q44.2):
    /// its body is checked first, and whatever the run needs, other bodies
    /// to check and `const`s to evaluate, is done in turn before it is
    /// asked again.
    pub(super) fn const_by_bytecode(&mut self, def: DefId) -> Attempt {
        if self.on_demand.is_none()
            || self.evaluator.is_none()
            || self.table.consts.get(&def) != Some(&ConstClass::Value)
        {
            return Attempt::Fallback;
        }
        self.check_item(def);
        if !self.ready.contains(&def) {
            return Attempt::Fallback;
        }
        loop {
            let Some(evaluator) = self.evaluator.take() else {
                return Attempt::Fallback;
            };
            let request = ConstRequest {
                program: self.program,
                analysis: crate::AnalysisRef {
                    scopes: self.scopes,
                    resolution: self.resolution,
                    lang: self.lang,
                    jumps: self.jumps,
                    types: &self.table,
                    errors: &[],
                },
                def,
                ready: &self.ready,
                fuel: u64::from(FUEL),
                depth: MAX_CALL_DEPTH,
                area: EVAL_AREA_BYTES,
                heap: EVAL_HEAP_BYTES,
                registers: EVAL_REGISTERS,
            };
            let result = evaluator.run_const(request);
            self.evaluator = Some(evaluator);
            let span = self.const_span(def);
            let stop = match result {
                Evaluated::Value(value) => return Attempt::Ran(Some(value)),
                Evaluated::Cannot => return Attempt::Fallback,
                Evaluated::Needs { bodies, consts } => {
                    let mut progress = false;
                    for body in bodies {
                        progress |= !self.checked.contains(&body);
                        self.check_item(body);
                        if !self.ready.contains(&body) {
                            return Attempt::Fallback;
                        }
                    }
                    for needed in consts {
                        progress |= !self.const_values.contains_key(&needed);
                        // What stopped it was reported where it happened.
                        if self.const_value(needed).is_none() {
                            return Attempt::Ran(None);
                        }
                    }
                    if !progress {
                        return Attempt::Fallback;
                    }
                    continue;
                }
                Evaluated::Panic { place, message } => {
                    let (file, span) = place.unwrap_or((def.file, span));
                    AirError::EvalPanic {
                        file,
                        span,
                        message,
                    }
                }
                Evaluated::Fuel => AirError::EvalFuel {
                    file: def.file,
                    span,
                },
                Evaluated::TooDeep => AirError::EvalTooDeep {
                    file: def.file,
                    span,
                },
                Evaluated::Memory => AirError::EvalMemory {
                    file: def.file,
                    span,
                },
            };
            self.report_once(stop);
            return Attempt::Ran(None);
        }
    }
}
