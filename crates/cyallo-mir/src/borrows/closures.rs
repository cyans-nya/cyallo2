//! What borrow checking knows of closures across bodies (B4.8): the type
//! of each capture, read where the closure is made, and what each
//! closure's body needs of its captures, proven there.
//!
//! A closure's body is checked before the body it is written in. Inside,
//! each region of a capture, and each lifetime of the routine around it
//! that the body names, is a universal region of its own; one that must
//! outlive another, both from outside, is a need: `(a, i)` must outlive
//! `(b, j)`, where `i` is a region's position in `a`'s layout. Where the
//! closure is made, its captures' layouts are known, and each need is
//! proven between the regions at those positions.

use crate::map::{Map, map_in};
use crate::mir::MirAlloc;

use cyallo_air::program::Program;
use cyallo_air::types::TyId;
use cyallo_air::{AnalysisRef, DefId};
use cyallo_hir::hir::CaptureMode;
use cyallo_lexer::Symbol;

use crate::mir::{
    Body, BodyId, BodyOwner, LocalId, LocalName, Operand, Projection, Rvalue, StatementKind,
};
use crate::ty::{Types, steps_ty};

/// The name of the field a closure captures `self` in.
pub(super) const SELF: &str = "self";

/// A capture's type, as the closure's body sees it.
#[derive(Clone, Copy, Debug)]
pub(super) struct Captured {
    /// What is captured, or what a `&` or `&mut` capture points to;
    /// [`TyId::NONE`] if it isn't known.
    pub ty: TyId,
    /// `Some(mutable)` if it is captured by reference.
    pub by_ref: Option<bool>,
}

/// A region of a closure's body that is one of the body it is written
/// in, as needs name it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Slot {
    /// A region of a capture: its position among its layout's regions,
    /// and how many there are.
    Capture {
        name: Symbol,
        index: usize,
        of: usize,
    },
    /// A lifetime of the routine around the closure, by name.
    Lifetime(Symbol),
}

/// What a closure's body needs: `longer` outlives `shorter`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Need {
    pub longer: Slot,
    pub shorter: Slot,
}

/// What a closure's body puts in its result.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Flows {
    /// Lifetimes of its parameters: the parameter, the lifetime's place in
    /// its layout, and the place in the result's layout it goes to.
    pub params: Vec<(usize, usize, usize)>,
    /// Regions of its captures, and lifetimes of the routine around it.
    pub leaks: Vec<Slot>,
}

/// Each closure's captures and needs, by its body.
#[derive(Debug)]
pub struct Closures<A: MirAlloc> {
    captured: Map<BodyId, Map<Symbol, Captured, A>, A>,
    needs: Map<BodyId, Vec<Need>, A>,
    flows: Map<BodyId, Flows, A>,
    /// The routine each closure is written in, however deep.
    routines: Map<BodyId, DefId, A>,
}

impl<A: MirAlloc> Closures<A> {
    /// Reads each closure's captures where it is made, in `bodies`,
    /// whose closures come after the bodies they are written in.
    pub fn find(
        program: &Program,
        analysis: AnalysisRef<'_>,
        bodies: &[Body<A>],
        alloc: A,
    ) -> Self {
        let types = Types {
            program,
            table: analysis.types,
        };
        let mut out = Self {
            captured: map_in(alloc.clone()),
            needs: map_in(alloc.clone()),
            flows: map_in(alloc.clone()),
            routines: map_in(alloc.clone()),
        };
        for (index, body) in bodies.iter().enumerate() {
            let id = BodyId(index as u32);
            // A body comes before the closures written in it.
            if let BodyOwner::Closure { parent, .. } = body.owner {
                let routine = match bodies.get(parent.0 as usize).map(|b| b.owner) {
                    Some(BodyOwner::Routine(def)) => Some(def),
                    _ => out.routines.get(&parent).copied(),
                };
                out.routines.extend(routine.map(|def| (id, def)));
            }
            for block in &body.blocks {
                for stmt in &block.statements {
                    let StatementKind::Assign(
                        _,
                        Rvalue::Closure {
                            body: inner,
                            captures,
                        },
                    ) = &stmt.kind
                    else {
                        continue;
                    };
                    let mut found = map_in(alloc.clone());
                    for c in captures {
                        let name = match c.name {
                            LocalName::Ident(sym) => Some(sym),
                            LocalName::SelfValue => program.intern(SELF),
                            LocalName::Generated(n) => {
                                program.intern(&LocalName::generated_field(n))
                            }
                        };
                        let Some(name) = name else { continue };
                        let captured = match (c.mode, &c.operand) {
                            (
                                CaptureMode::Ref | CaptureMode::RefMut,
                                Operand::Move(p) | Operand::Copy(p),
                            ) => out.referent(types, id, body, p.local),
                            (_, Operand::Move(p) | Operand::Copy(p)) => {
                                out.place(types, id, body, p.local, &p.projection)
                            }
                            (_, Operand::Constant(_)) => None,
                        };
                        if let Some(captured) = captured {
                            found.insert(name, captured);
                        }
                    }
                    out.captured.insert(*inner, found);
                }
            }
        }
        out
    }

    /// The routine the closure whose body is `body` is written in.
    pub(super) fn routine_of(&self, body: BodyId) -> Option<DefId> {
        self.routines.get(&body).copied()
    }

    /// The capture `name` of the closure whose body is `body`.
    pub(super) fn captured(&self, body: BodyId, name: Symbol) -> Option<Captured> {
        self.captured.get(&body)?.get(&name).copied()
    }

    /// What the closure whose body is `body` needs of its captures;
    /// nothing if it hasn't been checked.
    pub(super) fn needs(&self, body: BodyId) -> &[Need] {
        self.needs.get(&body).map_or(&[], Vec::as_slice)
    }

    /// What the closure whose body is `body` returns of what it is given;
    /// nothing if it hasn't been checked.
    pub(super) fn flows(&self, body: BodyId) -> &Flows {
        static NOTHING: Flows = Flows {
            params: Vec::new(),
            leaks: Vec::new(),
        };
        self.flows.get(&body).unwrap_or(&NOTHING)
    }

    /// Keeps what the closure whose body is `body` needs and returns.
    pub(super) fn record(&mut self, body: BodyId, needs: Vec<Need>, flows: Flows) {
        if flows != Flows::default() {
            self.flows.insert(body, flows);
        }
        if !needs.is_empty() {
            self.needs.insert(body, needs);
        }
    }

    /// What a temporary `&place` points to: the capture by reference
    /// whose operand is `temp`.
    fn referent(
        &self,
        types: Types<'_>,
        id: BodyId,
        body: &Body<A>,
        temp: LocalId,
    ) -> Option<Captured> {
        let place = body
            .blocks
            .iter()
            .flat_map(|b| &b.statements)
            .find_map(|s| match &s.kind {
                StatementKind::Assign(dest, Rvalue::Ref { mutable, place, .. })
                    if dest.local == temp && dest.projection.is_empty() =>
                {
                    Some((*mutable, place))
                }
                _ => None,
            });
        let (mutable, place) = place?;
        let inner = self.place(types, id, body, place.local, &place.projection)?;
        // A reference to a reference captured by reference isn't laid out.
        inner.by_ref.is_none().then_some(Captured {
            ty: inner.ty,
            by_ref: Some(mutable),
        })
    }

    /// The type at `place` in the body `id`, through its own captures if
    /// it is a closure's.
    ///
    /// The place is `local` then `steps`, so a prefix of one is typed with
    /// no place built for it.
    pub(super) fn place(
        &self,
        types: Types<'_>,
        id: BodyId,
        body: &Body<A>,
        local: LocalId,
        steps: &[Projection],
    ) -> Option<Captured> {
        let start = match (&body.owner, steps.first()) {
            (BodyOwner::Closure { .. }, Some(Projection::Field(name))) if local == LocalId(1) => {
                Some(self.captured(id, *name)?)
            }
            _ => None,
        };
        let Some(start) = start else {
            return Some(Captured {
                ty: steps_ty(types, body, local, steps),
                by_ref: None,
            });
        };
        let mut rest = &steps[1..];
        let mut ty = start.ty;
        match (start.by_ref, rest.first()) {
            (Some(_), Some(Projection::Deref)) => rest = &rest[1..],
            (Some(_), None) => return Some(start),
            (Some(_), Some(_)) => return None,
            (None, _) => {}
        }
        for step in rest {
            ty = match step {
                Projection::Deref => types.deref(ty),
                Projection::Field(name) => types.field(ty, *name),
                Projection::TupleField(i) => types.element(ty, *i),
                Projection::Index(_) => types.elem(ty),
                Projection::Downcast { index, .. } => types.payload(ty, *index),
            }
            .unwrap_or(TyId::NONE);
        }
        Some(Captured { ty, by_ref: None })
    }
}
