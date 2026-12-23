//! Virtual references: a reference that is only ever dereferenced, to a
//! value that lives in registers, is never made.
//!
//! `for i in 0..n` takes `&mut` of its iterator and hands it to `next`.
//! Once `next` is inlined the reference only reaches into the iterator, so
//! the iterator can stay in registers and `self.*` can mean those registers.
//!
//! A local is *promoted*, kept in registers though its address is taken,
//! if every `&` of it (or of a field of it) is assigned to a local nothing
//! else assigns. Such a reference local, and a parameter of an inlined
//! callee that is given one, is *virtual*: it holds no register and
//! stands for [`Vref::at`]. A virtual reference used in any way but
//! `r.*` (passed to a call that isn't inlined, stored, compared, cast)
//! *escapes*: it needs an address, so its root is denied promotion and the
//! body is lowered again. Returning one is such a use, so a result is
//! never virtual: the caller reads it after the body, inlined or not.
//! `&r.*` of a virtual `r`, given to what can't be virtual, escapes too.

use cyallo_mir::MirAlloc;
use std::collections::HashSet;

use cyallo_mir::mir::{
    Body, LocalId, Operand, Place, Projection, Rvalue, StatementKind, TerminatorKind,
};

use super::Unlowered;
use super::body::BodyLowerer;
use super::cty::{CTy, Types};
use super::place::{At, Home};

/// What a virtual reference stands for.
#[derive(Clone, Debug)]
pub(super) struct Vref {
    /// The value it points to, in registers.
    pub(super) at: At,
    /// The promoted local of the instance's own body it points into.
    pub(super) root: usize,
}

/// How many times each local is assigned: by a statement, or as a call's
/// destination. A write through a reference (`r.* = x`) assigns what it
/// points to, not the local.
pub(super) fn def_counts<A: MirAlloc>(body: &Body<A>) -> Vec<u32> {
    let mut counts = vec![0u32; body.locals.len()];
    let mut assign = |place: &Place<A>| {
        if !place.projection.contains(&Projection::Deref) {
            counts[place.local.index()] += 1;
        }
    };
    for block in &body.blocks {
        for statement in &block.statements {
            if let StatementKind::Assign(place, _) = &statement.kind {
                assign(place);
            }
        }
        if let TerminatorKind::Call { dest, .. } = &block.terminator.kind {
            assign(dest);
        }
    }
    counts
}

/// True if every step is a field of something that is where it is.
fn only_fields<A: MirAlloc>(place: &Place<A>) -> bool {
    place.projection.iter().all(|p| {
        matches!(
            p,
            Projection::Field(_) | Projection::TupleField(_) | Projection::Downcast { .. }
        )
    })
}

/// The locals whose address is taken but that may live in registers: not
/// a result or parameter, laid out in registers, and with each `&` of
/// them (or of a field) assigned to a local with no other assignment.
pub(super) fn promotable<A: MirAlloc>(
    types: Types<'_>,
    body: &Body<A>,
    tys: &[CTy],
) -> HashSet<usize> {
    let defs = def_counts(body);
    let mut taken = HashSet::new();
    let mut blocked = HashSet::new();
    for block in &body.blocks {
        for statement in &block.statements {
            let StatementKind::Assign(dest, Rvalue::Ref { place, .. }) = &statement.kind else {
                continue;
            };
            if place.projection.contains(&Projection::Deref) {
                continue;
            }
            let root = place.local.index();
            taken.insert(root);
            if !(only_fields(place) && dest.projection.is_empty() && defs[dest.local.index()] == 1)
            {
                blocked.insert(root);
            }
        }
    }
    taken
        .into_iter()
        .filter(|&i| {
            i > body.arg_count as usize && !blocked.contains(&i) && types.layout(&tys[i]).is_ok()
        })
        .collect()
}

impl<A: MirAlloc> BodyLowerer<'_, '_, A> {
    /// Gives up a virtual reference: its root must live in memory.
    pub(super) fn escape(&mut self, root: usize) -> Unlowered {
        self.denied.insert(root);
        Unlowered::Place
    }

    /// Gives up keeping `place` in registers, as its address goes where no
    /// virtual reference can stand for it: `&r.*` to a local assigned more
    /// than once, say.
    pub(super) fn needs_address(&mut self, place: &Place<A>) -> Unlowered {
        let local = place.local.index();
        let root = match &self.vrefs[local] {
            Some(v) => Some(v.root),
            None => (self.inline_depth == 0 && self.promoted.contains(&local)).then_some(local),
        };
        match root {
            Some(root) => self.escape(root),
            None => Unlowered::Place,
        }
    }

    /// The virtual reference an operand is, if it is one.
    pub(super) fn vref_arg(&self, operand: &Operand<A>) -> Option<Vref> {
        match operand {
            Operand::Copy(p) | Operand::Move(p) if p.projection.is_empty() => {
                self.vrefs[p.local.index()].clone()
            }
            _ => None,
        }
    }

    /// Finds the virtual references of the body being lowered: the locals
    /// given a `&` of a promoted local, of what a virtual reference points
    /// to, or a copy of a virtual reference.
    pub(super) fn resolve_vrefs(&mut self) {
        let body = self.body;
        loop {
            let mut found = false;
            for block in &body.blocks {
                for statement in &block.statements {
                    let StatementKind::Assign(dest, rvalue) = &statement.kind else {
                        continue;
                    };
                    let d = dest.local.index();
                    if !dest.projection.is_empty()
                        || dest.local == LocalId::RETURN
                        || self.defs[d] != 1
                        || self.vrefs[d].is_some()
                    {
                        continue;
                    }
                    let vref = match rvalue {
                        Rvalue::Ref { place, .. } => self.vref_of_place(place),
                        Rvalue::Use(operand) => self.vref_arg(operand),
                        _ => None,
                    };
                    if let Some(vref) = vref {
                        self.vrefs[d] = Some(vref);
                        found = true;
                    }
                }
            }
            if !found {
                break;
            }
        }
    }

    /// What `&place` is, if it needs no address.
    fn vref_of_place(&mut self, place: &Place<A>) -> Option<Vref> {
        let local = place.local.index();
        let root = match place.projection.first() {
            Some(Projection::Deref) => {
                let v = self.vrefs[local].as_ref()?;
                if !only_fields_after_deref(place) {
                    return None;
                }
                v.root
            }
            _ => {
                if self.inline_depth != 0
                    || !self.promoted.contains(&local)
                    || self.denied.contains(&local)
                    || !only_fields(place)
                    || !matches!(self.homes[local], Home::Regs(_))
                {
                    return None;
                }
                local
            }
        };
        let at = self.place(place).ok()?;
        matches!(at.loc, super::place::Loc::Regs(_)).then_some(Vref { at, root })
    }
}

/// True if `place` is `r.*` and then only fields.
fn only_fields_after_deref<A: MirAlloc>(place: &Place<A>) -> bool {
    place.projection[1..].iter().all(|p| {
        matches!(
            p,
            Projection::Field(_) | Projection::TupleField(_) | Projection::Downcast { .. }
        )
    })
}
