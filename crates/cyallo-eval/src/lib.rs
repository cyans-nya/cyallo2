//! Compile-time code run as bytecode on the interpreter (Q44).
//!
//! Checking asks for a value through
//! [`cyallo_air::types::comptime::Evaluate`], pausing the body it checks
//! (Q44.2): a `const`'s, an expression's written in a type, or what a
//! type-building `fn` gives for a call's arguments (Q44.8). [`Evaluator`]
//! answers: it builds the MIR of what is to run and of every routine it
//! calls, lowers them to bytecode, and runs it on the interpreter with
//! Q17.5's fuel (Q44.5), then reads the value back from the result
//! registers or the memory they point to. What it can't build yet it asks
//! checking for: bodies to check and `const`s to evaluate first. An integer
//! literal nothing types runs as `core::Int`, read back with every digit
//! (Q44.7). A type is a word ([`cyallo_bytecode::lower::type_value`]);
//! comparing two is a host routine, [`host::Host`], that reads the type
//! table.
//!
//! [`analyze`] is [`cyallo_air::analyze`] with this evaluator.

mod host;
mod read;

use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::alloc::Global;

use cyallo_air::prim::Prim;
use cyallo_air::types::comptime::{Arg, Evaluate, Evaluated, Request, Target};
use cyallo_air::types::{ConstValue, GivenUp, TyId, Value};
use cyallo_air::{Analysis, DefId, FileId, Program, ThreadError};
use cyallo_bytecode::lower::type_value::{TypeWord, decode, given_up as given_up_bits};
use cyallo_bytecode::lower::{
    CArg, CTy, Layouts, Lowered, Root, Subst, Types, Unlowered, lower_roots,
};
use cyallo_hir::ExprId;
use cyallo_interp::{Trap, Vm};
use cyallo_mir::Mir;

/// Analyzes `program` as [`cyallo_air::analyze`] does, running
/// compile-time code as bytecode.
pub fn analyze(program: &Program) -> Result<Analysis, ThreadError> {
    cyallo_air::analyze_with(program, &mut Evaluator::default())
}

/// Runs code as bytecode for one analysis. It keeps the MIR it built,
/// since a body checked once doesn't change while checking goes on.
#[derive(Debug, Default)]
pub struct Evaluator {
    /// The bodies built so far.
    /// They live as long as the analysis, in the global heap.
    mir: Mir<Global>,
    /// The routines and `const`s whose bodies are in `mir`.
    built: HashMap<DefId, usize>,
    /// The expressions written in types whose bodies are in `mir`.
    anon: HashMap<(FileId, ExprId), usize>,
    /// Those whose MIR has a problem: what calls them doesn't run.
    bad: HashSet<DefId>,
    /// The bodies one lowering found missing that checking has ready,
    /// refilled each time.
    to_build: Vec<DefId>,
}

/// What a run starts in, and the type of what it gives.
struct Start {
    root: Root,
    ty: TyId,
}

impl Evaluate for Evaluator {
    fn run(&mut self, request: Request<'_>) -> Evaluated {
        let start = match self.start(request) {
            Ok(start) => start,
            Err(stop) => return stop,
        };
        let lowered = match self.lower(request, &start.root) {
            Ok(lowered) => lowered,
            Err(stop) => return stop,
        };
        let Some(&Some(function)) = lowered.roots.first() else {
            return Evaluated::Cannot;
        };
        let indirect = lowered.module.functions[function as usize].indirect_result > 0;
        let mut host = host::Host::new(request.analysis);
        let Ok(vm) = Vm::with_runtime(&lowered.module, &mut host) else {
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
        let registers = match vm.call(function, &[]) {
            Ok(registers) => registers,
            Err(trap) => return self.trapped(trap, vm.trap_trace(), &lowered, &start.root),
        };
        let memory = vm.memory();
        let layouts = Layouts::default();
        let types = Types {
            program: request.program,
            analysis: request.analysis,
            layouts: &layouts,
            checking: true,
        };
        // Its type may name the parameters the run had filled.
        let no_subst = Subst::default();
        let subst = match &start.root {
            Root::Instance { subst, .. } | Root::Body { subst, .. } => subst,
            Root::Item(_) => &no_subst,
        };
        let ty = types.concrete(start.ty, subst);
        if let (CTy::Prim(Prim::Type | Prim::Constraint), &[word]) = (&ty, registers.as_slice()) {
            let given_up = GivenUp::from_bits(given_up_bits(word));
            return match decode(word) {
                TypeWord::Handle(ty) if given_up.is_empty() => Evaluated::Value(Value::Type(ty)),
                // A type AIR has, with markers given up: one with no
                // parameters to put in.
                TypeWord::Handle(template) => Evaluated::Built { template, given_up },
                TypeWord::Built(at) => {
                    read::template(&memory, at).map_or(Evaluated::Cannot, |template| {
                        Evaluated::Built { template, given_up }
                    })
                }
            };
        }
        read::value(types, &ty, &registers, &memory, indirect)
            .map_or(Evaluated::Cannot, Evaluated::Value)
    }
}

/// `args` in the parameters of `def`.
fn arg_subst(def: DefId, args: &[Arg]) -> Subst {
    let mut subst = Subst::default();
    for (i, arg) in (0u32..).zip(args) {
        let arg = match arg {
            Arg::Type(ty) => CArg::Type(*ty),
            Arg::Value(value) => CArg::Const(ConstValue::new(value.clone())),
            Arg::Region => CArg::Region,
        };
        subst.consts.insert((def, i), arg);
    }
    subst
}

impl Evaluator {
    /// Builds what `request` runs, and finds where its run starts.
    fn start(&mut self, request: Request<'_>) -> Result<Start, Evaluated> {
        let types = request.analysis.types;
        match request.target {
            Target::Const(def) => {
                self.build(request, &[def])?;
                let ty = *types.const_types.get(&def).ok_or(Evaluated::Cannot)?;
                Ok(Start {
                    root: Root::Item(def),
                    ty,
                })
            }
            Target::Expr {
                file,
                expr,
                owner,
                args,
            } => {
                let ty = types.expr_type(file, expr).ok_or(Evaluated::Cannot)?;
                let body = match self.anon.get(&(file, expr)) {
                    Some(&body) => body,
                    None => {
                        let errors = self.mir.errors.len();
                        let range = cyallo_mir::build_anon_for_checking(
                            request.program,
                            request.analysis,
                            &mut self.mir,
                            owner,
                            expr,
                        );
                        if self.mir.errors.len() > errors {
                            return Err(Evaluated::Cannot);
                        }
                        let body = range.start;
                        self.anon.insert((file, expr), body);
                        body
                    }
                };
                Ok(Start {
                    root: Root::Body {
                        owner,
                        body,
                        subst: arg_subst(owner, args),
                    },
                    ty,
                })
            }
            Target::TypeFn { def, args } => {
                self.build(request, &[def])?;
                let subst = arg_subst(def, args);
                let ty = types.routines.get(&def).ok_or(Evaluated::Cannot)?.ret;
                Ok(Start {
                    root: Root::Instance { def, subst },
                    ty,
                })
            }
        }
    }

    /// Builds the MIR of those of `defs` not built yet. Fails with
    /// [`Evaluated::Cannot`] if one has a problem MIR finds.
    fn build(&mut self, request: Request<'_>, defs: &[DefId]) -> Result<(), Evaluated> {
        if defs.iter().any(|d| self.bad.contains(d)) {
            return Err(Evaluated::Cannot);
        }
        for &def in defs {
            if self.built.contains_key(&def) {
                continue;
            }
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
            // Nothing built for it: asking again would build nothing again.
            let Some(first) = range.clone().next() else {
                self.bad.insert(def);
                return Err(Evaluated::Cannot);
            };
            self.built.insert(def, first);
        }
        Ok(())
    }

    /// Lowers `root` and what it calls, building the bodies checking has
    /// ready as lowering finds them missing. Fails with what checking must
    /// do first, or with [`Evaluated::Cannot`].
    fn lower(&mut self, request: Request<'_>, root: &Root) -> Result<Lowered, Evaluated> {
        loop {
            let lowered = lower_roots(
                request.program,
                request.analysis,
                &self.mir,
                std::slice::from_ref(root),
            );
            let mut build = std::mem::take(&mut self.to_build);
            build.clear();
            let mut bodies = Vec::new();
            let mut consts = Vec::new();
            for error in &lowered.errors {
                match &error.what {
                    Unlowered::Unbuilt { def, .. } if request.ready.contains(def) => {
                        build.push(*def);
                    }
                    Unlowered::Unbuilt { def, .. } => bodies.push(*def),
                    Unlowered::Unevaluated(def) => consts.push(*def),
                    // A frame too large to address takes more memory than
                    // a run while checking may have.
                    Unlowered::TooLarge => return Err(Evaluated::Memory),
                    _ => {}
                }
            }
            if !build.is_empty() {
                // A body built already that lowering still finds missing
                // won't be found by building again.
                if build.iter().all(|d| self.built.contains_key(d)) {
                    return Err(Evaluated::Cannot);
                }
                let built = self.build(request, &build);
                self.to_build = build;
                built?;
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

    /// What a run from `root` that trapped with `trap` comes to.
    fn trapped(
        &self,
        trap: Trap,
        trace: &[(u32, u32)],
        lowered: &Lowered,
        root: &Root,
    ) -> Evaluated {
        match trap {
            Trap::Fuel => Evaluated::Fuel,
            Trap::TooDeep => Evaluated::TooDeep,
            Trap::StackOverflow | Trap::OutOfMemory => Evaluated::Memory,
            Trap::Undecided => Evaluated::Stuck,
            Trap::Overflow
            | Trap::DivideByZero
            | Trap::ShiftOverflow
            | Trap::OutOfBounds
            | Trap::CharBoundary
            | Trap::Refused(_)
            | Trap::Unreachable => Evaluated::Panic {
                // A helper lowering made has no source: where its caller
                // called it is the place.
                place: trace.iter().find_map(|&at| self.place(at, lowered, root)),
                message: trap.to_string(),
            },
            // A bug in lowering, or what code run while checking can't do.
            _ => Evaluated::Cannot,
        }
    }

    /// The source of the instruction at `offset` in `function`, in a run
    /// from `root`; `None` if `function` has no MIR body.
    fn place(
        &self,
        (function, offset): (u32, u32),
        lowered: &Lowered,
        root: &Root,
    ) -> Option<(FileId, cyallo_lexer::Span)> {
        let body = match root {
            // An anonymous body is the root's function, and no routine's.
            Root::Body { body, .. } if lowered.roots.first() == Some(&Some(function)) => *body,
            _ => *self.built.get(lowered.routines.get(function as usize)?)?,
        };
        let body = &self.mir.bodies[body];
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
