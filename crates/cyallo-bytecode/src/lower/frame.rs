//! Planning a body's frame: where each local lives, in registers or in
//! the frame area (Q39.7), and where the frame holds references, for its
//! stack maps (Q43.14).

use cyallo_mir::MirAlloc;
use cyallo_mir::mir::{Body, LocalId, Projection, Rvalue, StatementKind};

use super::Unlowered;
use super::body::Failure;
use super::cty::{CTy, Types};
use super::layout::{Mem, Unlaid};
use super::ops::to_u32;
use super::place::Home;
use crate::module::{LocalArea, LocalRegs, Trace};

/// Where a frame holds references, for its [`StackMaps`].
#[derive(Default)]
pub(super) struct Traces {
    pub(super) registers: Vec<Trace>,
    pub(super) area: Vec<Trace>,
    /// The local each of `area` is of, in order. One past these is of
    /// none, and traced everywhere.
    pub(super) area_owners: Vec<LocalId>,
    pub(super) result: Vec<Trace>,
}

/// Where each local of a body lives, and the frame around them.
pub(super) struct Frame {
    pub(super) homes: Vec<Home>,
    /// The registers each result and parameter arrives or leaves in:
    /// where it starts and how many.
    pub(super) incoming: Vec<(u32, u32)>,
    pub(super) returns: u32,
    pub(super) params: u32,
    /// The register holding the frame area's address, if anything lives
    /// there.
    pub(super) base: Option<u32>,
    /// The registers the locals and the base take.
    pub(super) registers: u32,
    /// The bytes the locals living in the area take.
    pub(super) area: u64,
    pub(super) indirect_result: u32,
    pub(super) locals: Vec<LocalRegs>,
    pub(super) area_locals: Vec<LocalArea>,
    pub(super) traces: Traces,
}

/// Plans the frame: the results and parameters first, in their registers
/// or as an address, then every other local, each in registers unless
/// its address is taken or it has none, when it lives in the frame area
/// (Q39.7).
pub(super) fn plan_frame<A: MirAlloc>(
    types: Types<'_>,
    body: &Body<A>,
    tys: &[CTy],
    promoted: &std::collections::HashSet<usize>,
) -> Result<Frame, Failure> {
    let taken = address_taken(body);
    let signature = body.arg_count as usize;
    let mut next = 0u32;
    let mut area = 0u64;
    let mut frame = Frame {
        homes: Vec::with_capacity(tys.len()),
        incoming: Vec::with_capacity(signature + 1),
        returns: 0,
        params: 0,
        base: None,
        registers: 0,
        area: 0,
        indirect_result: 0,
        locals: Vec::new(),
        area_locals: Vec::new(),
        traces: Traces::default(),
    };
    for (i, (decl, ty)) in body.locals.iter().zip(tys).enumerate() {
        let local = to_u32(i);
        let in_signature = i <= signature;
        let mut in_area = |mem: Mem, frame: &mut Frame| {
            let offset = area.next_multiple_of(mem.align);
            area = offset + mem.size;
            let (offset, size) = (u32::try_from(offset).ok()?, u32::try_from(mem.size).ok()?);
            frame.area_locals.push(LocalArea {
                local,
                offset,
                size,
            });
            Some(Home::Area(offset))
        };
        let too_large = (decl.span, Unlowered::TooLarge);
        let bad_type = |t| (decl.span, Unlowered::Type(t));
        let home = match types.layout(ty) {
            Ok(scalars) => {
                let count = to_u32(scalars.len());
                if in_signature {
                    frame.incoming.push((next, count));
                }
                if taken[i] && !(promoted.contains(&i) && !in_signature) {
                    if in_signature {
                        // It arrives in registers, where it is when the
                        // frame block moves at entry, and the prologue
                        // stores it.
                        types
                            .trace_regs(ty, next, &mut frame.traces.registers)
                            .map_err(bad_type)?;
                        next += count;
                    }
                    let mem = types.mem(ty).map_err(bad_type)?;
                    let home = in_area(mem, &mut frame).ok_or(too_large)?;
                    trace_area(types, ty, home, &mut frame.traces.area).map_err(bad_type)?;
                    home
                } else {
                    types
                        .trace_regs(ty, next, &mut frame.traces.registers)
                        .map_err(bad_type)?;
                    frame.locals.push(LocalRegs {
                        local,
                        first: next,
                        count,
                    });
                    next += count;
                    Home::Regs(next - count)
                }
            }
            Err(unlaid) => {
                let mem = types
                    .mem(ty)
                    .map_err(|_| (decl.span, Unlowered::Type(unlaid)))?;
                if in_signature {
                    // Passed by address, in one register.
                    frame.incoming.push((next, 1));
                    frame.locals.push(LocalRegs {
                        local,
                        first: next,
                        count: 1,
                    });
                    if i == 0 {
                        frame.indirect_result = u32::try_from(mem.size).map_err(|_| too_large)?;
                        types
                            .trace_mem(ty, 0, &mut frame.traces.result)
                            .map_err(bad_type)?;
                    }
                    frame.traces.registers.push(Trace::Addr(next));
                    next += 1;
                    Home::Indirect(next - 1)
                } else {
                    let home = in_area(mem, &mut frame).ok_or(too_large)?;
                    trace_area(types, ty, home, &mut frame.traces.area).map_err(bad_type)?;
                    home
                }
            }
        };
        let traced = frame.traces.area.len();
        frame.traces.area_owners.resize(traced, LocalId(local));
        frame.homes.push(home);
    }
    frame.returns = frame.incoming.first().map_or(0, |&(_, n)| n);
    frame.params = frame.incoming.iter().skip(1).map(|&(_, n)| n).sum();
    if frame.homes.iter().any(|h| matches!(h, Home::Area(_))) {
        frame.base = Some(next);
        frame.traces.registers.push(Trace::Addr(next));
        next += 1;
    }
    frame.registers = next;
    frame.area = area;
    Ok(frame)
}

/// Traces a local of type `ty` living in the frame area at `home`.
fn trace_area(
    types: Types<'_>,
    ty: &CTy,
    home: Home,
    out: &mut impl Extend<Trace>,
) -> Result<(), Unlaid> {
    match home {
        Home::Area(offset) => types.trace_mem(ty, u64::from(offset), out),
        _ => Ok(()),
    }
}

/// Which locals have their own address taken: those must live in memory.
/// A reference through a `.*` points elsewhere, so it takes none; but a
/// `frozen gc ref` borrowed through is kept there too, live as long as the
/// body, for it keeps the object (B5.7).
fn address_taken<A: MirAlloc>(body: &Body<A>) -> Vec<bool> {
    let mut taken: Vec<bool> = body.locals.iter().map(|local| local.kept).collect();
    for block in &body.blocks {
        for statement in &block.statements {
            if let StatementKind::Assign(_, Rvalue::Ref { place, .. }) = &statement.kind
                && !place.projection.contains(&Projection::Deref)
            {
                taken[place.local.index()] = true;
            }
        }
    }
    taken
}
