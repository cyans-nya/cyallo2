//! AIR, the analyzed IR: HIR with names resolved, and types.
//!
//! This first part covers what comes before type checking, and its first
//! stage:
//!
//! 1. **Loading** ([`program`]): a component's module tree, from its entry
//!    file through `mod` items, each file lexed, parsed and lowered.
//! 2. **Name resolution** ([`scope`], [`resolve`]): module scopes and `use`
//!    items, then every path, local and parameter inside items.
//! 3. **Lang items** ([`lang`]): `#[lang = ".."]` items in `core`, bound to
//!    the lang items desugared code names.
//! 4. **Jumps** ([`flow`]): which loop or block each `break` and `continue`
//!    leaves, with Rust's rules for them.
//! 5. **Types, stage 1** ([`types`]): every type written, in one table, and
//!    every routine's signature, without evaluating anything.
//! 6. **Types, stage 2**: each call of a type-building `fn` expanded, with
//!    its arguments put into the type its body ends with.
//! 7. **Types, stage 3**: every body checked, with inference: each
//!    expression's and local's type. Method calls, operators on other types,
//!    indexing, the desugared `for` and `?`, closures and initializers go
//!    through trait `impl`s, and the value evaluator runs pure code: type
//!    bodies that branch, array lengths, and `const` values. Given an
//!    evaluator ([`analyze_with`]), a `const` runs as bytecode instead,
//!    checked on demand with the body that needs it paused (Q44).
//! 8. **Types, stage 4**: the markers (`Plain`, `Owned`, `Send`, `Sync`
//!    computed, `Copy` checked), the bounds of generic routines at each use,
//!    purity in `fn` bodies and `const` values, calls of `unsafe proc`s,
//!    and hidden fields.
//!
//! [`analyze`] checks every declaration, which is what tools want. AIR knows
//! no entry point. A host that runs a program keeps an [`Analyzer`] and asks
//! it for the declarations it will run, such as `main`: only what they reach
//! is analysed, once, and goes on to the next stage.
//!
//! Moves are checked on MIR (`cyallo-mir`), which reads what stage 3 keeps
//! for it: each method call's routine, and which types are `Copy`.

pub mod analyzer;
pub mod core_lib;
pub mod debug_lib;
pub mod describe;
pub mod error;
pub mod fields;
pub mod flow;
pub mod int_range;
pub mod interface;
pub mod lang;
pub mod literal;
pub mod loader;
pub mod native;
pub mod options;
pub mod paths;
pub mod prim;
pub mod program;
mod reach;
pub mod reasons;
pub mod res;
pub mod resolve;
pub mod scope;
mod sink;
pub mod types;
pub mod words;

pub use analyzer::{Analyzer, RequireError, Required};
pub use cyallo_parser::DEFAULT_MAX_HEIGHT;
pub use error::{AirError, Unassignable};
pub use lang::{LangItems, LangTarget};
pub use loader::{DirLoader, Loader, MemoryLoader};
pub use options::{DEFAULT_STACK_SIZE, Options, ThreadError};
pub use program::{ComponentId, FileId, ModuleId, Program};
pub use res::{DefId, Local, Res};
pub use resolve::{Reference, Resolution};
pub use scope::Scopes;

/// The result of analysing a program.
#[derive(Debug)]
pub struct Analysis {
    /// Every module's names.
    pub scopes: Scopes,
    /// Every resolved name.
    pub resolution: Resolution,
    /// The lang-item table.
    pub lang: LangItems,
    /// Where each `break` and `continue` goes.
    pub jumps: flow::Jumps,
    /// Every type written, and every item's signature: the first stage of
    /// type checking.
    pub types: types::TypeTable,
    /// Problems found by the analysis. Loading problems are in
    /// [`Program::errors`], and each file keeps its own syntax problems.
    pub errors: Vec<AirError>,
}

/// A borrowed view of an [`Analysis`], for the stages after it: MIR and
/// lowering read it. Checking hands one out while it is still running, to
/// run compile-time code on demand (Q44.2), so its `types` may be a table
/// still being filled.
#[derive(Clone, Copy, Debug)]
pub struct AnalysisRef<'a> {
    /// Every module's names.
    pub scopes: &'a Scopes,
    /// Every resolved name.
    pub resolution: &'a Resolution,
    /// The lang-item table.
    pub lang: &'a LangItems,
    /// Where each `break` and `continue` goes.
    pub jumps: &'a flow::Jumps,
    /// The types known so far.
    pub types: &'a types::TypeTable,
    /// Problems found so far.
    pub errors: &'a [AirError],
}

impl Analysis {
    /// This analysis, borrowed.
    pub fn view(&self) -> AnalysisRef<'_> {
        AnalysisRef {
            scopes: &self.scopes,
            resolution: &self.resolution,
            lang: &self.lang,
            jumps: &self.jumps,
            types: &self.types,
            errors: &self.errors,
        }
    }
}

impl<'a> From<&'a Analysis> for AnalysisRef<'a> {
    fn from(analysis: &'a Analysis) -> Self {
        analysis.view()
    }
}

/// The name `core` is known and bound by.
const CORE: &str = "core";

/// The name `debug` is known and bound by.
const DEBUG: &str = "debug";

/// Loads the component at `entry` as the initial component, with `core`
/// bound as `core` and the built-in `debug` component as `debug` (Q43.4).
pub fn load_with_core(
    loader: &dyn Loader,
    entry: &str,
    options: Options,
) -> (Program, Option<ComponentId>) {
    let mut program = Program::new(options);
    let core = program.load_component(&core_lib::loader(), core_lib::ENTRY);
    let debug = program.load_component(&debug_lib::loader(), debug_lib::ENTRY);
    let root = program.load_component(loader, entry);
    let names = (program.intern(CORE), program.intern(DEBUG));
    if let Some(core) = core {
        program.mark_builtin(CORE, core);
    }
    if let (Some(debug), Some(core), (Some(core_name), _)) = (debug, core, names) {
        program.mark_builtin(DEBUG, debug);
        program.bind_extern(debug, core_name, core);
    }
    if let Some(root) = root {
        for (other, name) in [(core, names.0), (debug, names.1)] {
            if let (Some(other), Some(name)) = (other, name) {
                program.bind_extern(root, name, other);
            }
        }
    }
    (program, root)
}

/// Checks every declaration of every loaded component: resolves names, binds
/// lang items and matches jumps. `core` is the component bound under the
/// name `core`: only it binds lang items, and they are required if it is
/// there.
///
/// Runs on a thread with the stack the program's [`Options`] ask for, and
/// fails only if that thread cannot be started.
pub fn analyze(program: &Program) -> Result<Analysis, ThreadError> {
    program.options().run(|| analyze_here(program, None))
}

/// [`analyze`], running compile-time code as bytecode through `evaluator`
/// (Q44): `cyallo-eval` gives one.
pub fn analyze_with(
    program: &Program,
    evaluator: &mut (dyn types::comptime::Evaluate + Send + 'static),
) -> Result<Analysis, ThreadError> {
    program
        .options()
        .run(|| analyze_here(program, Some(evaluator)))
}

/// [`analyze`], on the caller's stack.
fn analyze_here(
    program: &Program,
    evaluator: Option<&mut (dyn types::comptime::Evaluate + 'static)>,
) -> Analysis {
    let mut errors = Vec::new();
    let scopes = Scopes::build(program, &mut errors);
    let resolution = resolve::resolve(program, &scopes, &mut errors);
    let lang = lang::bind(program, &resolution, core_of(program), &mut errors);
    native::check(program, &mut errors);
    fields::check(program, &mut errors);
    interface::check(program, &resolution, &mut errors);
    let jumps = flow::check(program, &mut errors);
    let types = types::build(
        program,
        &scopes,
        &resolution,
        &lang,
        &jumps,
        evaluator,
        &mut errors,
    );
    Analysis {
        scopes,
        resolution,
        lang,
        jumps,
        types,
        errors,
    }
}

/// The component bound under the name `core`, if one is.
pub(crate) fn core_of(program: &Program) -> Option<ComponentId> {
    program.components.iter().find_map(|c| {
        c.externs
            .iter()
            .find(|&&(name, _)| program.name_is(name, CORE))
            .map(|&(_, core)| core)
    })
}
