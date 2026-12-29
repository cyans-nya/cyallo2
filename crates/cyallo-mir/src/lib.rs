//! MIR, the mid-level IR: a control-flow graph for every body, built from
//! typed AIR.
//!
//! 1. **Building** ([`build`](mod@build)): each routine body, `const` value
//!    and closure becomes basic blocks of statements, with every
//!    intermediate result in a local. Whether an operand is `copy` or
//!    `move` comes from AIR's types, and so does whether `.f` is a field at
//!    a fixed offset or a property looked up at runtime. MIR stays generic
//!    (Q37.4): a trait member is called as the trait's.
//! 2. **Exhaustiveness** ([`exhaustive`]): while building, each `match`
//!    and each `let` pattern is checked with Rust's usefulness algorithm
//!    (Q37.5).
//! 3. **Moves** ([`moves`]): a use after a move, a read before a variable
//!    is set, and a move out from behind a reference or pointer (Q37.1,
//!    the first step).
//! 4. **Drop elaboration** ([`drops`]): each `drop` stays, goes, or runs
//!    only if a drop flag says the value is still there (Q37.3).
//! 5. **Borrows** ([`borrows`]): loans, and the accesses that conflict with
//!    them, inside each body, as `docs/borrow_check.md` writes them: step
//!    1 of Q45.1. Signatures and the gc-effect rule come next.
//!
//! [`print`] writes MIR as text, for people to read.

pub mod bits;
pub mod borrows;
pub mod build;
mod dataflow;
pub mod drops;
pub mod error;
pub mod exhaustive;
pub mod inline;
pub mod liveness;
pub mod map;
pub mod mir;
pub mod moves;
pub mod opt;
pub mod print;
mod ty;

use cyallo_air::program::FileId;
use cyallo_air::{AnalysisRef, DefId, Program};
use cyallo_hir::ExprId;
use derive_where::derive_where;

pub use error::{
    Access, Behind, BuildError, Change, GcEffect, Immutable, LoanKind, MirError, RegionName,
    listed, to_fix,
};
pub use mir::{Body, BodyId, BodyOwner, MirAlloc};

/// The MIR of a program, and the problems found building and checking it.
/// The bodies live in the heap the `Mir` is made with; the problems don't,
/// so they can outlive it.
#[derive_where(Debug)]
pub struct Mir<A: MirAlloc> {
    /// Every body, closures after the body they are written in.
    pub bodies: Vec<Body<A>, A>,
    /// Problems found, in source order within each file.
    pub errors: Vec<MirError>,
}

impl<A: MirAlloc + Default> Default for Mir<A> {
    fn default() -> Self {
        Self::new_in(A::default())
    }
}

impl<A: MirAlloc> Mir<A> {
    /// A `Mir` with no bodies yet, which will live in `heap`.
    pub fn new_in(alloc: A) -> Self {
        Self {
            bodies: Vec::new_in(alloc),
            errors: Vec::new(),
        }
    }

    /// The heap the bodies live in.
    pub fn alloc(&self) -> A {
        self.bodies.allocator().clone()
    }

    /// The bodies written in `file`.
    pub fn bodies_in(&self, file: FileId) -> impl Iterator<Item = (BodyId, &Body<A>)> {
        self.bodies
            .iter()
            .enumerate()
            .filter(move |(_, b)| b.file == file)
            .map(|(i, b)| (BodyId(i as u32), b))
    }
}

/// Builds and checks the MIR of every body in `program`: every routine
/// with a body (but type-building ones, which run while checking), every
/// `const` value, and every closure in them.
///
/// MIR is built only from a checked program: if the analysis found an
/// error (a warning doesn't count), nothing is built, as Rust stops after
/// type checking. Runs on a thread with the stack the program's options
/// ask for.
pub fn build<'a, A: MirAlloc + Send>(
    program: &'a Program,
    analysis: impl Into<AnalysisRef<'a>>,
    alloc: A,
) -> Result<Mir<A>, BuildError> {
    let analysis = analysis.into();
    checked(analysis)?;
    Ok(program
        .options()
        .run(|| build_here(program, analysis, None, alloc))?)
}

/// [`build`], for the bodies written in `file` only.
pub fn build_file<'a, A: MirAlloc + Send>(
    program: &'a Program,
    analysis: impl Into<AnalysisRef<'a>>,
    file: FileId,
    alloc: A,
) -> Result<Mir<A>, BuildError> {
    let analysis = analysis.into();
    checked(analysis)?;
    Ok(program
        .options()
        .run(|| build_here(program, analysis, Some(file), alloc))?)
}

/// Builds the bodies of `defs`, routines and `const` items, and their
/// closures, onto `mir`, for code run while checking (Q44.2): the caller
/// checked them, while checking goes on. Moves are checked and drops
/// elaborated; borrows are checked when the whole program's MIR is built.
/// Gives what was built's range in `mir.bodies`, and the problems found in
/// it are added to `mir.errors`.
pub fn build_for_checking<A: MirAlloc>(
    program: &Program,
    analysis: AnalysisRef<'_>,
    mir: &mut Mir<A>,
    defs: &[DefId],
) -> std::ops::Range<usize> {
    let start = mir.bodies.len();
    for &def in defs {
        build::build_item(program, analysis, mir, def, true);
    }
    finish_for_checking(program, analysis, mir, start)
}

/// Builds the body of `expr`, written in a type in the item `owner`, onto
/// `mir`, as a `const` of its own run while checking (Q44.8), as
/// [`build_for_checking`] builds an item's.
pub fn build_anon_for_checking<A: MirAlloc>(
    program: &Program,
    analysis: AnalysisRef<'_>,
    mir: &mut Mir<A>,
    owner: DefId,
    expr: ExprId,
) -> std::ops::Range<usize> {
    let start = mir.bodies.len();
    build::build_anon(program, analysis, mir, owner, expr);
    finish_for_checking(program, analysis, mir, start)
}

/// Checks moves in and elaborates the drops of the bodies built from
/// `start` on, for code run while checking.
fn finish_for_checking<A: MirAlloc>(
    program: &Program,
    analysis: AnalysisRef<'_>,
    mir: &mut Mir<A>,
    start: usize,
) -> std::ops::Range<usize> {
    let end = mir.bodies.len();
    let destructors = borrows::Destructors::find(program, analysis, mir.alloc());
    for body in &mut mir.bodies[start..end] {
        moves::check(program, analysis, body, &mut mir.errors);
        drops::elaborate(program, analysis, body);
        drops::forget_inert(program, analysis, &destructors, body);
        summarize(body);
    }
    start..end
}

/// Works out what lowering asks of a body once it is final.
fn summarize<A: MirAlloc>(body: &mut Body<A>) {
    body.inline = inline::analyze(body);
    body.live_in = liveness::analyze(body);
}

/// Fails if the analysis found an error.
fn checked(analysis: AnalysisRef<'_>) -> Result<(), BuildError> {
    let errors = analysis.errors.iter().filter(|e| !e.is_warning()).count();
    if errors == 0 {
        Ok(())
    } else {
        Err(BuildError::Unchecked { errors })
    }
}

/// [`build`], on the caller's stack.
fn build_here<A: MirAlloc>(
    program: &Program,
    analysis: AnalysisRef<'_>,
    only: Option<FileId>,
    alloc: A,
) -> Mir<A> {
    let mut mir = build::build_all(program, analysis, only, alloc);
    let destructors = borrows::Destructors::find(program, analysis, mir.alloc());
    for body in &mut mir.bodies {
        moves::check(program, analysis, body, &mut mir.errors);
        drops::elaborate(program, analysis, body);
    }
    // A closure's body comes after the body it is written in; it is
    // checked first, so what it needs is proven where it is made (B4.8).
    let mut closures = borrows::Closures::find(program, analysis, &mir.bodies, mir.alloc());
    for (index, body) in mir.bodies.iter().enumerate().rev() {
        let id = BodyId(index as u32);
        borrows::check(
            program,
            analysis,
            &destructors,
            (id, body),
            &mut closures,
            &mut mir.errors,
        );
    }
    for body in &mut mir.bodies {
        drops::forget_inert(program, analysis, &destructors, body);
        summarize(body);
    }
    mir.errors
        .sort_by_key(|e| e.place().map(|(file, span)| (file, span.start, span.end)));
    mir.errors.dedup();
    mir
}
