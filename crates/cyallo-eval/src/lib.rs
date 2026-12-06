//! Compile-time code run as bytecode on the interpreter (Q44).
//!
//! Checking asks for a `const`'s value through
//! [`cyallo_air::types::comptime::Evaluate`], pausing the body it checks
//! (Q44.2). [`Evaluator`] answers: it builds the MIR of the `const` and of
//! every routine it calls, lowers them to bytecode, and runs the `const`
//! on the interpreter with Q17.5's fuel (Q44.5), then reads its value back
//! from the result registers. What it can't build yet it asks checking for:
//! bodies to check and `const`s to evaluate first. An integer literal
//! nothing types runs as `core::Int`, read back with every digit (Q44.7).
//! What it can't run yet (a value in memory, a type value) it hands back,
//! and the HIR evaluator runs that until stage 3 of Q44.6 replaces it.
//!
//! [`analyze`] is [`cyallo_air::analyze`] with this evaluator.

mod read;

use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use cyallo_air::types::comptime::{ConstRequest, Evaluate, Evaluated};
use cyallo_air::{Analysis, DefId, Program, ThreadError};
use cyallo_bytecode::lower::{Lowered, Unlowered, lower_roots};
use cyallo_interp::{Trap, Vm};
use cyallo_mir::Mir;

/// Analyzes `program` as [`cyallo_air::analyze`] does, running
/// compile-time code as bytecode.
pub fn analyze(program: &Program) -> Result<Analysis, ThreadError> {
    cyallo_air::analyze_with(program, &mut Evaluator::default())
}

/// Runs `const`s as bytecode for one analysis. It keeps the MIR it built,
/// since a body checked once doesn't change while checking goes on.
#[derive(Debug, Default)]
pub struct Evaluator {
    /// The bodies built so far.
    mir: Mir,
    /// The routines and `const`s whose bodies are in `mir`.
    built: HashMap<DefId, usize>,
    /// Those whose MIR has a problem: what calls them doesn't run.
    bad: HashSet<DefId>,
}

impl Evaluate for Evaluator {
    fn run_const(&mut self, request: ConstRequest<'_>) -> Evaluated {
        if let Err(stop) = self.build(request, &[request.def]) {
            return stop;
        }
        let lowered = match self.lower(request) {
            Ok(lowered) => lowered,
            Err(stop) => return stop,
        };
        let Some(function) = lowered.routines.iter().position(|&d| d == request.def) else {
            return Evaluated::Cannot;
        };
        let Ok(function) = u32::try_from(function) else {
            return Evaluated::Cannot;
        };
        if lowered.module.functions[function as usize].indirect_result > 0 {
            // A value in memory isn't read back yet.
            return Evaluated::Cannot;
        }
        let Ok(vm) = Vm::new(&lowered.module) else {
            return Evaluated::Cannot;
        };
        // The call that starts the run is charged one unit, as a call is,
        // but evaluating a `const` isn't a call of it.
        let fuel = request.fuel.saturating_add(1);
        let mut vm = vm
            .with_fuel(fuel, request.depth as usize)
            .with_area_limit(request.area)
            .with_heap_limit(request.heap)
            .with_stack_limit(request.registers);
        match vm.call(function, &[]) {
            Ok(registers) => read::value(request, &registers, &vm.memory())
                .map_or(Evaluated::Cannot, Evaluated::Value),
            Err(trap) => self.trapped(trap, vm.trap_location(), &lowered),
        }
    }
}

impl Evaluator {
    /// Builds the MIR of those of `defs` not built yet. Fails with
    /// [`Evaluated::Cannot`] if one has a problem MIR finds.
    fn build(&mut self, request: ConstRequest<'_>, defs: &[DefId]) -> Result<(), Evaluated> {
        if defs.iter().any(|d| self.bad.contains(d)) {
            return Err(Evaluated::Cannot);
        }
        let new: Vec<DefId> = defs
            .iter()
            .copied()
            .filter(|d| !self.built.contains_key(d))
            .collect();
        for &def in &new {
            let errors = self.mir.errors.len();
            let range = cyallo_mir::build_for_checking(
                request.program,
                request.analysis,
                &mut self.mir,
                &[def],
            );
            if self.mir.errors.len() > errors {
                self.bad.insert(def);
                return Err(Evaluated::Cannot);
            }
            if let Some(first) = range.clone().next() {
                self.built.insert(def, first);
            }
        }
        Ok(())
    }

    /// Lowers `request.def` and what it calls, building the bodies checking
    /// has ready as lowering finds them missing. Fails with what checking
    /// must do first, or with [`Evaluated::Cannot`].
    fn lower(&mut self, request: ConstRequest<'_>) -> Result<Lowered, Evaluated> {
        loop {
            let lowered = lower_roots(request.program, request.analysis, &self.mir, &[request.def]);
            let mut build = Vec::new();
            let mut bodies = Vec::new();
            let mut consts = Vec::new();
            for error in &lowered.errors {
                match &error.what {
                    Unlowered::Unbuilt { def, .. } if request.ready.contains(def) => {
                        build.push(*def);
                    }
                    Unlowered::Unbuilt { def, .. } => bodies.push(*def),
                    Unlowered::Unevaluated(def) => consts.push(*def),
                    _ => {}
                }
            }
            if !build.is_empty() {
                self.build(request, &build)?;
                continue;
            }
            if !bodies.is_empty() || !consts.is_empty() {
                bodies.sort_by_key(|d| (d.file.0, d.item.index()));
                bodies.dedup();
                consts.sort_by_key(|d| (d.file.0, d.item.index()));
                consts.dedup();
                return Err(Evaluated::Needs { bodies, consts });
            }
            return Ok(lowered);
        }
    }

    /// What a run that trapped with `trap` comes to.
    fn trapped(&self, trap: Trap, at: Option<(u32, u32)>, lowered: &Lowered) -> Evaluated {
        match trap {
            Trap::Fuel => Evaluated::Fuel,
            Trap::TooDeep => Evaluated::TooDeep,
            Trap::StackOverflow | Trap::OutOfMemory => Evaluated::Memory,
            Trap::Overflow
            | Trap::DivideByZero
            | Trap::ShiftOverflow
            | Trap::OutOfBounds
            | Trap::CharBoundary
            | Trap::Unreachable => Evaluated::Panic {
                place: at.and_then(|at| self.place(at, lowered)),
                message: trap.to_string(),
            },
            // A bug in lowering, or what a `const` can't do: the HIR
            // evaluator says what it can.
            _ => Evaluated::Cannot,
        }
    }

    /// The source of the instruction at `offset` in `function`.
    fn place(
        &self,
        (function, offset): (u32, u32),
        lowered: &Lowered,
    ) -> Option<(cyallo_air::FileId, cyallo_lexer::Span)> {
        let def = lowered.routines.get(function as usize)?;
        let body = &self.mir.bodies[*self.built.get(def)?];
        let locations = &lowered.module.functions.get(function as usize)?.locations;
        let index = locations.partition_point(|&(at, _)| at <= offset);
        let (_, location) = locations.get(index.checked_sub(1)?)?;
        let block = body.blocks.get(location.block as usize)?;
        let span = match block.statements.get(location.statement as usize) {
            Some(statement) => statement.span,
            None => block.terminator.span,
        };
        Some((body.file, span))
    }
}
