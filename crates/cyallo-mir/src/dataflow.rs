//! Move paths and the initialization dataflow that move checking and drop
//! elaboration share, as rustc's `MoveData` and its maybe-init and
//! maybe-uninit analyses.
//!
//! A **move path** is a place that can be moved out of or set on its own:
//! a local, or a field or tuple element of one, never through a reference
//! or pointer (`p.*`) or an index (`a[i]`), out of which nothing moves. A
//! variant's payload is a path of its own, `x as Some`, so moving out of
//! `(x as Some).0` leaves the rest of `x` set, and drop elaboration drops
//! what is left by switching on the variant.
//!
//! For each path the analysis knows, at each point, whether it **may be
//! set**, whether it **may not be set**, and whether it **may have been
//! moved**: the last tells a use after a move from a read of a variable
//! never set. Setting a path sets the paths inside it, and moving it moves
//! them.

use crate::map::{Map, map_in};
use crate::mir::MirAlloc;
use derive_where::derive_where;

use crate::mir::{
    BlockId, Body, Callee, LocalId, LocalKind, Operand, Place, Projection, Rvalue, StatementKind,
    TerminatorKind,
};

/// A move path's index.
pub(crate) type PathId = usize;

/// One move path.
#[derive(Debug)]
pub(crate) struct PathData {
    pub parent: Option<PathId>,
    pub children: Vec<PathId>,
}

/// Every move path of a body.
pub(crate) struct MovePaths<A: MirAlloc> {
    pub paths: Vec<PathData>,
    alloc: A,
    by_place: Map<Place<A>, PathId, A>,
}

/// Where a place is, as move paths see it.
#[derive(Clone, Debug)]
pub(crate) struct Lookup {
    /// The longest move path the place starts with.
    pub path: PathId,
    /// True if the place is exactly that path.
    pub exact: bool,
    /// If the place goes through a reference, pointer or index: the
    /// position of that step in its projection.
    pub through: Option<usize>,
}

impl<A: MirAlloc> MovePaths<A> {
    /// The move paths of every place in `body`.
    pub fn build(body: &Body<A>) -> Self {
        let mut paths = Self {
            paths: Vec::new(),
            alloc: body.alloc(),
            by_place: map_in(body.alloc()),
        };
        for local in 0..body.locals.len() {
            paths.add(&body.place(LocalId(local as u32)));
        }
        visit_places(body, &mut |place| {
            paths.add(place);
        });
        paths
    }

    fn add(&mut self, place: &Place<A>) -> PathId {
        let mut current = self.root(place.local);
        let mut prefix = Place::local(place.local, place.projection.allocator().clone());
        for step in &place.projection {
            match step {
                Projection::Field(_) | Projection::TupleField(_) | Projection::Downcast { .. } => {}
                _ => break,
            }
            prefix = prefix.project(path_step(step));
            current = match self.by_place.get(&prefix) {
                Some(&p) => p,
                None => {
                    let id = self.paths.len();
                    self.paths.push(PathData {
                        parent: Some(current),
                        children: Vec::new(),
                    });
                    self.paths[current].children.push(id);
                    self.by_place.insert(prefix.clone(), id);
                    id
                }
            };
        }
        current
    }

    fn root(&mut self, local: LocalId) -> PathId {
        let place = Place::local(local, self.alloc.clone());
        if let Some(&p) = self.by_place.get(&place) {
            return p;
        }
        let id = self.paths.len();
        self.paths.push(PathData {
            parent: None,
            children: Vec::new(),
        });
        self.by_place.insert(place, id);
        id
    }

    /// The path of the local itself.
    pub fn of_local(&self, local: LocalId) -> Option<PathId> {
        self.by_place
            .get(&Place::local(local, self.alloc.clone()))
            .copied()
    }

    pub fn lookup(&self, place: &Place<A>) -> Option<Lookup> {
        let mut path = self.of_local(place.local)?;
        let mut prefix = Place::local(place.local, self.alloc.clone());
        for (i, step) in place.projection.iter().enumerate() {
            match step {
                Projection::Field(_) | Projection::TupleField(_) | Projection::Downcast { .. } => {
                    prefix = prefix.project(path_step(step));
                    match self.by_place.get(&prefix) {
                        Some(&p) => path = p,
                        None => {
                            return Some(Lookup {
                                path,
                                exact: false,
                                through: None,
                            });
                        }
                    }
                }
                Projection::Deref | Projection::Index(_) => {
                    return Some(Lookup {
                        path,
                        exact: false,
                        through: Some(i),
                    });
                }
            }
        }
        Some(Lookup {
            path,
            exact: true,
            through: None,
        })
    }

    /// `path` and every path inside it.
    pub fn with_children(&self, path: PathId) -> Vec<PathId> {
        let mut out = vec![path];
        let mut i = 0;
        while i < out.len() {
            out.extend(self.paths[out[i]].children.iter().copied());
            i += 1;
        }
        out
    }

    /// True if `inner` is `outer` or inside it.
    pub fn is_within(&self, inner: PathId, outer: PathId) -> bool {
        let mut p = Some(inner);
        while let Some(q) = p {
            if q == outer {
                return true;
            }
            p = self.paths[q].parent;
        }
        false
    }
}

/// A projection step as a move path keys it: a variant's name is only
/// for printing, so it is left out.
fn path_step(step: &Projection) -> Projection {
    match step {
        Projection::Downcast { index, .. } => Projection::Downcast {
            index: *index,
            name: None,
        },
        other => other.clone(),
    }
}

/// Calls `f` on every place a body names.
pub(crate) fn visit_places<'a, A: MirAlloc>(body: &'a Body<A>, f: &mut impl FnMut(&'a Place<A>)) {
    let operand = |op: &'a Operand<A>, f: &mut dyn FnMut(&'a Place<A>)| {
        if let Operand::Copy(p) | Operand::Move(p) = op {
            f(p);
        }
    };
    for block in &body.blocks {
        for stmt in &block.statements {
            match &stmt.kind {
                StatementKind::Assign(place, value) => {
                    f(place);
                    for_rvalue(value, &mut |e| {
                        if let Event::Read { place, .. } = e {
                            f(place);
                        }
                    });
                }
                StatementKind::SetProp { object, value, .. } => {
                    operand(object, f);
                    operand(value, f);
                }
                StatementKind::StorageLive(_) | StatementKind::StorageDead(_) => {}
            }
        }
        match &block.terminator.kind {
            TerminatorKind::Switch { discr, .. } => operand(discr, f),
            TerminatorKind::Call {
                callee, args, dest, ..
            } => {
                f(dest);
                if let Callee::Value(op) | Callee::Prop { object: op, .. } = callee {
                    operand(op, f);
                }
                for a in args {
                    operand(a, f);
                }
            }
            TerminatorKind::Drop { place, .. } => f(place),
            _ => {}
        }
    }
}

/// What a statement or branch does to move paths, in order.
#[derive_where(Clone)]
#[derive_where(Debug)]
pub(crate) enum Event<'a, A: MirAlloc> {
    /// Reads the place (borrows it, copies it, or moves out of it).
    Read { place: &'a Place<A>, moves: bool },
    /// Sets the place.
    Write(&'a Place<A>),
    /// Frees a local's storage, or gives it fresh storage.
    Storage(LocalId),
    /// Runs the destructor of the place, which is then not set.
    Drop(&'a Place<A>),
}

fn for_operand<'a, A: MirAlloc>(op: &'a Operand<A>, f: &mut impl FnMut(Event<'a, A>)) {
    match op {
        Operand::Copy(place) => f(Event::Read {
            place,
            moves: false,
        }),
        Operand::Move(place) => f(Event::Read { place, moves: true }),
        Operand::Constant(_) => {}
    }
}

fn for_rvalue<'a, A: MirAlloc>(value: &'a Rvalue<A>, f: &mut impl FnMut(Event<'a, A>)) {
    match value {
        Rvalue::Use(op)
        | Rvalue::Unary(_, op)
        | Rvalue::Cast { operand: op, .. }
        | Rvalue::ToDyn { operand: op, .. }
        | Rvalue::Alloc(_, op)
        | Rvalue::Specialize(op)
        | Rvalue::GetProp { object: op, .. }
        | Rvalue::DeleteProp { object: op, .. } => for_operand(op, f),
        Rvalue::Binary(_, a, b) | Rvalue::Repeat(a, b) => {
            for_operand(a, f);
            for_operand(b, f);
        }
        Rvalue::Aggregate(_, ops) => ops.iter().for_each(|o| for_operand(o, f)),
        Rvalue::Closure { captures, .. } => {
            captures.iter().for_each(|c| for_operand(&c.operand, f));
        }
        Rvalue::Ref { place, .. }
        | Rvalue::Discriminant(place)
        | Rvalue::Len(place)
        | Rvalue::GcRef { place, .. } => {
            f(Event::Read {
                place,
                moves: false,
            });
        }
    }
}

/// The events of one statement, with its span.
pub(crate) fn statement_events<'a, A: MirAlloc>(kind: &'a StatementKind<A>) -> Vec<Event<'a, A>> {
    let mut out = Vec::new();
    match kind {
        StatementKind::Assign(place, value) => {
            for_rvalue(value, &mut |e| out.push(e));
            out.push(Event::Write(place));
        }
        StatementKind::SetProp { object, value, .. } => {
            for_operand(object, &mut |e| out.push(e));
            for_operand(value, &mut |e| out.push(e));
        }
        StatementKind::StorageLive(l) | StatementKind::StorageDead(l) => {
            out.push(Event::Storage(*l));
        }
    }
    out
}

/// The events of a branch, all of which happen before it goes on.
pub(crate) fn terminator_events<'a, A: MirAlloc>(kind: &'a TerminatorKind<A>) -> Vec<Event<'a, A>> {
    let mut out = Vec::new();
    match kind {
        TerminatorKind::Switch { discr, .. } => for_operand(discr, &mut |e| out.push(e)),
        TerminatorKind::Call {
            callee, args, dest, ..
        } => {
            if let Callee::Value(op) | Callee::Prop { object: op, .. } = callee {
                for_operand(op, &mut |e| out.push(e));
            }
            for a in args {
                for_operand(a, &mut |e| out.push(e));
            }
            out.push(Event::Write(dest));
        }
        TerminatorKind::Drop { place, .. } => out.push(Event::Drop(place)),
        TerminatorKind::Goto(_) | TerminatorKind::Return | TerminatorKind::Unreachable => {}
    }
    out
}

/// A set of move paths.
pub(crate) type Set = crate::bits::BitSet;

/// What may be true of every move path at one point.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct State {
    pub maybe_init: Set,
    pub maybe_uninit: Set,
    pub maybe_moved: Set,
}

impl Clone for State {
    fn clone(&self) -> Self {
        Self {
            maybe_init: self.maybe_init.clone(),
            maybe_uninit: self.maybe_uninit.clone(),
            maybe_moved: self.maybe_moved.clone(),
        }
    }

    /// Refills `self` in place, keeping its sets' storage.
    fn clone_from(&mut self, source: &Self) {
        self.maybe_init.clone_from(&source.maybe_init);
        self.maybe_uninit.clone_from(&source.maybe_uninit);
        self.maybe_moved.clone_from(&source.maybe_moved);
    }
}

impl State {
    pub(crate) fn new(len: usize) -> Self {
        Self {
            maybe_init: Set::new(len),
            maybe_uninit: Set::new(len),
            maybe_moved: Set::new(len),
        }
    }

    fn join(&mut self, other: &Self) -> bool {
        let a = self.maybe_init.union(&other.maybe_init);
        let b = self.maybe_uninit.union(&other.maybe_uninit);
        let c = self.maybe_moved.union(&other.maybe_moved);
        a || b || c
    }

    pub fn set<A: MirAlloc>(&mut self, paths: &MovePaths<A>, path: PathId) {
        for p in paths.with_children(path) {
            self.maybe_init.insert(p);
            self.maybe_uninit.remove(p);
            self.maybe_moved.remove(p);
        }
    }

    pub fn unset<A: MirAlloc>(&mut self, paths: &MovePaths<A>, path: PathId, moved: bool) {
        for p in paths.with_children(path) {
            self.maybe_init.remove(p);
            self.maybe_uninit.insert(p);
            if moved {
                self.maybe_moved.insert(p);
            } else {
                self.maybe_moved.remove(p);
            }
        }
    }

    /// Applies one event.
    pub fn apply<A: MirAlloc>(&mut self, paths: &MovePaths<A>, event: &Event<'_, A>) {
        match event {
            Event::Read { place, moves: true } => {
                if let Some(l) = paths.lookup(place)
                    && l.through.is_none()
                {
                    self.unset(paths, l.path, true);
                }
            }
            Event::Read { .. } => {}
            Event::Write(place) => {
                if let Some(l) = paths.lookup(place)
                    && l.through.is_none()
                    && l.exact
                {
                    self.set(paths, l.path);
                }
            }
            Event::Storage(local) => {
                if let Some(p) = paths.of_local(*local) {
                    self.unset(paths, p, false);
                }
            }
            Event::Drop(place) => {
                if let Some(l) = paths.lookup(place)
                    && l.through.is_none()
                {
                    self.unset(paths, l.path, false);
                }
            }
        }
    }
}

/// The state at the start of each block.
pub(crate) struct Flow<A: MirAlloc> {
    pub paths: MovePaths<A>,
    pub entry: Vec<State>,
}

/// Runs the analysis to a fixed point.
pub(crate) fn analyze<A: MirAlloc>(body: &Body<A>) -> Flow<A> {
    let paths = MovePaths::build(body);
    let len = paths.paths.len();
    let mut start = State::new(len);
    for p in 0..len {
        start.maybe_uninit.insert(p);
    }
    for (i, local) in body.locals.iter().enumerate() {
        if local.kind == LocalKind::Arg
            && let Some(p) = paths.of_local(LocalId(i as u32))
        {
            start.set(&paths, p);
        }
    }
    let mut entry: Vec<Option<State>> = vec![None; body.blocks.len()];
    entry[BlockId::START.index()] = Some(start);
    let mut work: Vec<BlockId> = vec![BlockId::START];
    // One block's state, refilled from its entry for each block.
    let mut state = State::new(0);
    while let Some(block) = work.pop() {
        let Some(at_entry) = &entry[block.index()] else {
            continue;
        };
        state.clone_from(at_entry);
        let data = body.block(block);
        for stmt in &data.statements {
            for e in statement_events(&stmt.kind) {
                state.apply(&paths, &e);
            }
        }
        for e in terminator_events(&data.terminator.kind) {
            state.apply(&paths, &e);
        }
        for next in data.terminator.kind.successors() {
            let changed = match &mut entry[next.index()] {
                Some(s) => s.join(&state),
                slot @ None => {
                    *slot = Some(state.clone());
                    true
                }
            };
            if changed && !work.contains(&next) {
                work.push(next);
            }
        }
    }
    let entry = entry
        .into_iter()
        .map(|s| s.unwrap_or_else(|| State::new(len)))
        .collect();
    Flow { paths, entry }
}
