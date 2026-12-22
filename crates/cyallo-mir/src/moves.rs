//! Move checking, the first step of borrow checking (Q37.1): on every
//! path to a use, the value used must still be there.
//!
//! Reported: a variable used after a move on some path to the use
//! ([`MirError::UseAfterMove`]); a variable read before it is set on every
//! path ([`MirError::Uninitialized`]); and a value that isn't `Copy` moved
//! out from behind a reference, a pointer or an index, which would leave a
//! hole there ([`MirError::MoveOutOfBorrow`]).
//!
//! Only variables the user named (and a closure's captures) are reported:
//! temporaries are set and used by construction.

use crate::map::{Map, Set, map_in, set_in};
use crate::mir::MirAlloc;

use cyallo_air::AnalysisRef;
use cyallo_air::program::Program;
use cyallo_lexer::Span;

use crate::dataflow::{self, Event, MovePaths, PathId, State};
use crate::error::{Behind, MirError};
use crate::mir::{Body, BodyOwner, LocalId, LocalKind, LocalName, Place, Projection};
use crate::ty::{Types, place_ty};

/// Checks the moves of `body`, adding what it finds to `errors`.
pub fn check<A: MirAlloc>(
    program: &Program,
    analysis: AnalysisRef<'_>,
    body: &Body<A>,
    errors: &mut impl Extend<MirError>,
) {
    let flow = dataflow::analyze(body);
    let types = Types {
        program,
        table: analysis.types,
    };
    let mut checker = Checker {
        program,
        types,
        body,
        paths: &flow.paths,
        moved_at: first_moves(body, &flow.paths),
        reported: set_in(body.alloc()),
        errors,
        base: body.place(LocalId(0)),
    };
    // One block's state, refilled from its entry for each block.
    let mut state = dataflow::State::new(0);
    for block in body.block_ids() {
        state.clone_from(&flow.entry[block.index()]);
        let data = body.block(block);
        for stmt in &data.statements {
            for e in dataflow::statement_events(&stmt.kind) {
                checker.event(&state, &e, stmt.span);
                state.apply(&flow.paths, &e);
            }
        }
        for e in dataflow::terminator_events(&data.terminator.kind) {
            checker.event(&state, &e, data.terminator.span);
            state.apply(&flow.paths, &e);
        }
    }
}

/// Where each path is first moved, in block order, for messages.
fn first_moves<A: MirAlloc>(body: &Body<A>, paths: &MovePaths<A>) -> Map<PathId, Span, A> {
    let mut out = map_in(body.alloc());
    let mut note = |e: &Event<'_, A>, span: Span| {
        if let Event::Read { place, moves: true } = e
            && let Some(l) = paths.lookup(place)
            && l.through.is_none()
        {
            for p in paths.with_children(l.path) {
                out.entry(p).or_insert(span);
            }
        }
    };
    for block in &body.blocks {
        for stmt in &block.statements {
            for e in dataflow::statement_events(&stmt.kind) {
                note(&e, stmt.span);
            }
        }
        for e in dataflow::terminator_events(&block.terminator.kind) {
            note(&e, block.terminator.span);
        }
    }
    out
}

struct Checker<'a, 'e, A: MirAlloc, E: Extend<MirError>> {
    program: &'a Program,
    types: Types<'a>,
    body: &'a Body<A>,
    paths: &'a MovePaths<A>,
    moved_at: Map<PathId, Span, A>,
    reported: Set<(u32, u32), A>,
    errors: &'e mut E,
    /// A prefix of the place at hand, refilled for each.
    base: Place<A>,
}

impl<A: MirAlloc, E: Extend<MirError>> Checker<'_, '_, A, E> {
    fn event(&mut self, state: &State, event: &Event<'_, A>, span: Span) {
        match event {
            Event::Read { place, moves } => {
                self.indices(state, place, span);
                let Some(lookup) = self.paths.lookup(place) else {
                    return;
                };
                match lookup.through {
                    Some(at) => {
                        let base = self.base(place, at);
                        self.read(state, &base, span);
                        if *moves {
                            self.moved_out(place, &base, at, span);
                        }
                        self.base = base;
                    }
                    None => self.read(state, place, span),
                }
            }
            Event::Write(place) => {
                self.indices(state, place, span);
                if let Some(lookup) = self.paths.lookup(place)
                    && let Some(at) = lookup.through
                {
                    let base = self.base(place, at);
                    self.read(state, &base, span);
                    self.base = base;
                }
            }
            Event::Storage(_) | Event::Drop(_) => {}
        }
    }

    /// `place`'s first `at` steps, in the buffer kept for them: the caller
    /// gives it back to `self.base` when done.
    fn base(&mut self, place: &Place<A>, at: usize) -> Place<A> {
        let mut base = std::mem::replace(&mut self.base, self.body.place(place.local));
        base.local = place.local;
        base.projection.clear();
        base.projection.extend_from_slice(&place.projection[..at]);
        base
    }

    /// The index locals a place reads.
    fn indices(&mut self, state: &State, place: &Place<A>, span: Span) {
        for step in &place.projection {
            if let Projection::Index(local) = step {
                self.read(state, &self.body.place(*local), span);
            }
        }
    }

    /// Reports a read of `place` (no step through a pointer) if part of
    /// it may not be set here.
    fn read(&mut self, state: &State, place: &Place<A>, span: Span) {
        let Some(lookup) = self.paths.lookup(place) else {
            return;
        };
        let missing = self
            .paths
            .with_children(lookup.path)
            .into_iter()
            .find(|&p| state.maybe_uninit.contains(p));
        let Some(missing) = missing else {
            return;
        };
        let Some(name) = self.name(place) else {
            return;
        };
        if !self.reported.insert((span.start, span.end)) {
            return;
        }
        let file = self.body.file;
        let moved = state.maybe_moved.contains(missing);
        self.errors
            .extend([match (moved, self.moved_at.get(&missing)) {
                (true, Some(&at)) => MirError::UseAfterMove {
                    file,
                    span,
                    name: name.into(),
                    moved: at,
                },
                _ => MirError::Uninitialized {
                    file,
                    span,
                    name: name.into(),
                },
            }]);
    }

    /// Reports a move out of `place`, which goes through a reference,
    /// pointer or index at step `at` of `base`.
    fn moved_out(&mut self, place: &Place<A>, base: &Place<A>, at: usize, span: Span) {
        let behind = match place.projection[at] {
            Projection::Index(_) => Behind::Index,
            _ => match self
                .types
                .is_reference(place_ty(self.types, self.body, base))
            {
                Some(false) => Behind::Pointer,
                _ => Behind::Reference,
            },
        };
        if !self.reported.insert((span.start, span.end)) {
            return;
        }
        let ty = place_ty(self.types, self.body, place);
        self.errors.extend([MirError::MoveOutOfBorrow {
            file: self.body.file,
            span,
            behind,
            ty: if ty == cyallo_air::types::TyId::NONE {
                "?".into()
            } else {
                self.types.table.display(self.program, ty).into()
            },
        }]);
    }

    /// The variable a place is part of, as written, if the user named it:
    /// `x`, `p.x`, or a closure's capture.
    fn name(&self, place: &Place<A>) -> Option<String> {
        let local = self.body.local(place.local);
        let mut steps = place.projection.iter();
        let mut text = match (local.kind, local.name) {
            (LocalKind::User | LocalKind::Arg, Some(LocalName::Ident(sym))) => {
                self.program.name(sym)
            }
            (LocalKind::Arg, Some(LocalName::SelfValue)) => "self".to_owned(),
            (LocalKind::User, Some(LocalName::Generated(_))) => "$".to_owned(),
            (LocalKind::Arg, None)
                if place.local == LocalId(1)
                    && matches!(self.body.owner, BodyOwner::Closure { .. }) =>
            {
                match steps.next() {
                    Some(Projection::Field(f)) => LocalName::shown(self.program.name(*f)),
                    _ => return None,
                }
            }
            _ => return None,
        };
        for step in steps {
            match step {
                Projection::Field(f) => {
                    text.push('.');
                    text.push_str(&self.program.name(*f));
                }
                Projection::TupleField(i) => {
                    text.push('.');
                    text.push_str(&i.to_string());
                }
                _ => break,
            }
        }
        Some(text)
    }
}
