//! Lowering one instance's body, block by block.

use cyallo_mir::MirAlloc;
use std::collections::HashSet;

use cyallo_air::DefId;
use cyallo_air::int_range::IntRange;
use cyallo_air::prim::Prim;
use cyallo_air::types::ConstValue;
use cyallo_hir::hir::{AllocKind, BinaryOp, CastKind, UnaryOp};
use cyallo_lexer::Span;
use cyallo_mir::mir::{
    Aggregate, BlockId, Body, Callee, Constant, LocalId, LocalKind, Operand, Place, Projection,
    Rvalue, StatementKind, TerminatorKind,
};

use super::cty::{CArg, CTy, Subst, Types};
use super::frame::plan_frame;
use super::instance::{Resolved, const_positions, param_ty, signature_params};
use super::layout::{Scalar, Scalars};
use super::ops::{
    binary_op, emit_convert, emit_negated_in_range, emit_ranged, literal, literal_value,
    range_values, scalar_values, to_u32, unary_op,
};
use super::place::{At, Dir, Home, Loc, Regs};
use super::unlowered::{Built, CallKind};
use super::{Driver, Instance, Unlowered};
use crate::encode::{Arg, Assembler, Label};
use crate::interval::Interval;
use crate::module::{AREA_ALIGN, Function, MirLocation, StackMap, StackMaps, Trace, TrapCode};
use crate::op::Op;

pub(in crate::lower) mod typing;

use typing::{has_unknown, is_comparison};
pub(super) use typing::{
    local_types, operand_ty, place_ty, resolve, signature_types, trait_path_member,
};

/// Why a body doesn't lower, and where.
pub(super) type Failure = (Span, Unlowered);

/// Lowers one instance.
pub(super) fn lower_instance<A: MirAlloc>(
    driver: &mut Driver<'_, A>,
    instance: &Instance,
    body: usize,
) -> Result<Function, Failure> {
    let mir = driver.mir;
    let body = &mir.bodies[body];
    let tys = local_types(driver, body, instance.def, &instance.subst);
    let types = driver.types;
    // Registers for inlined callees sit below every call window, which
    // stack maps need; the first pass finds how many, the second keeps
    // them. Both inline the same calls. A promoted local that a virtual
    // reference to it gives up goes back to memory, and the body is
    // lowered again.
    let candidates = if driver.shadow {
        HashSet::new()
    } else {
        super::vref::promotable(types, body, &tys)
    };
    let mut denied: HashSet<usize> = HashSet::new();
    let mut reserve = 0u32;
    // The `gc` objects that stay in the frame, those of inlined callees
    // included, lie below the area's scratch part, and are counted by the
    // first pass too.
    let mut objects = 0u64;
    // Shadow mode checks how `gc` objects are used, so there each is one.
    let mut stays = if driver.shadow {
        Vec::new()
    } else {
        super::escape::staying(body, &tys)
    };
    let (mut lowerer, mut frame, area_start) = loop {
        let promoted: HashSet<usize> = candidates.difference(&denied).copied().collect();
        let frame = plan_frame(types, body, &tys, &promoted)?;
        let area_start = (frame.area + objects).next_multiple_of(u64::from(AREA_ALIGN));
        let mut lowerer = BodyLowerer {
            types,
            driver: &mut *driver,
            body,
            def: instance.def,
            subst: instance.subst.clone(),
            tys: tys.clone(),
            asm: Assembler::new(),
            homes: frame.homes.clone(),
            base: frame.base,
            region: frame.registers + reserve,
            region_size: 0,
            scratch: 0,
            area_start,
            area_scratch: 0,
            area_scratch_size: 0,
            labels: Vec::new(),
            back_edges: back_edges(body),
            call_area: Vec::new(),
            call_maps: Vec::new(),
            inline_depth: 0,
            inline_exit: None,
            inline_cost: 0,
            vrefs: vec![None; body.locals.len()],
            defs: super::vref::def_counts(body),
            promoted,
            denied: denied.clone(),
            inline_next: frame.registers,
            inline_traces: Vec::new(),
            stays: std::mem::take(&mut stays),
            object_next: frame.area,
            object_traces: Vec::new(),
        };
        lowerer.labels = body.block_ids().map(|_| lowerer.asm.label()).collect();
        lowerer.resolve_vrefs();
        let mut lowered = lowerer
            .prologue(&frame.incoming)
            .map_err(|what| (body.span, what));
        if lowered.is_ok() {
            for block in body.block_ids() {
                lowered = lowerer.block(block);
                if lowered.is_err() {
                    break;
                }
            }
        }
        stays = std::mem::take(&mut lowerer.stays);
        if lowerer.denied.len() > denied.len() {
            denied = lowerer.denied.clone();
            continue;
        }
        lowered?;
        let used = lowerer.inline_next - frame.registers;
        if used > reserve {
            reserve = used;
            continue;
        }
        let used = lowerer.object_next - frame.area;
        if used > objects {
            objects = used;
            continue;
        }
        break (lowerer, frame, area_start);
    };
    let area = area_start + lowerer.area_scratch_size;
    let too_large = || (body.span, Unlowered::TooLarge);
    let area = u32::try_from(area)
        .ok()
        .filter(|&a| i32::try_from(a).is_ok())
        .ok_or_else(too_large)?;
    frame
        .traces
        .registers
        .extend(std::mem::take(&mut lowerer.inline_traces));
    frame
        .traces
        .area
        .extend(std::mem::take(&mut lowerer.object_traces));
    // The registers each point must keep, from the locals live there; and
    // every local's registers.
    let regs_of = |local: usize| -> Option<(u32, u32)> {
        frame
            .locals
            .iter()
            .find(|l| l.local as usize == local)
            .map(|l| (l.first, l.count))
    };
    let live_in = &body.live_in;
    let needs = |at: MirLocation, each: &mut dyn FnMut(u32)| {
        let live = live_in
            .get(at.block as usize)
            .and_then(|b| b.get(at.statement as usize));
        for local in live.into_iter().flatten() {
            if let Some((first, count)) = regs_of(local.index()) {
                (first..first + count).for_each(&mut *each);
            }
        }
    };
    // An address a result or parameter is passed by is no value to lose.
    let all: Vec<u32> = frame
        .locals
        .iter()
        .filter(|l| matches!(lowerer.homes[l.local as usize], Home::Regs(_)))
        .flat_map(|l| l.first..l.first + l.count)
        .collect();
    let analyzed = !live_in.is_empty();
    let known = analyzed && std::env::var_os("CYALLO_KEEP_LOCALS").is_none();
    let poison = known && std::env::var_os("CYALLO_POISON_LOCALS").is_some();
    let limits = crate::peephole::Limits {
        registers: lowerer.region + lowerer.region_size,
        returns: frame.returns,
        temps_from: frame.registers,
        needs: known.then_some(&needs),
        locals: &all,
        traces: &frame.traces.registers,
        poison,
    };
    // Shadow mode keeps every instruction: the checks follow the values
    // the peephole would fold away.
    if !lowerer.driver.shadow {
        lowerer.asm.optimize(limits);
    }
    // Whether the local an area trace is of may be read from a safepoint
    // on, by MIR: the code reaches it by address. A call has copied its
    // arguments when it is made, so there it is what is live after, and
    // its destination, which may be written and read during it. A local
    // the callee may reach has its address taken, and is live everywhere.
    let owners = &frame.traces.area_owners;
    let area_live = |at: Option<MirLocation>, trace: usize| {
        let (Some(at), Some(&local), true) = (at, owners.get(trace), analyzed) else {
            return true;
        };
        let (index, statement) = (at.block as usize, at.statement as usize);
        let block = body.block(BlockId(at.block));
        match &block.terminator.kind {
            TerminatorKind::Call {
                dest,
                target: Some(target),
                ..
            } if statement == block.statements.len() => {
                dest.local == local || live_in[target.index()][0].contains(&local)
            }
            _ => live_in[index][statement].contains(&local),
        }
    };
    // MIR's liveness also has the local a point sets, so that what is
    // written early in it is kept. What that local held before isn't read
    // again, unless an instruction does.
    let kept = |at: MirLocation, each: &mut dyn FnMut(u32)| {
        let set = set_whole(body, at).and_then(|l| regs_of(l.index()));
        needs(at, &mut |r| {
            if set.is_none_or(|(first, count)| !(first..first + count).contains(&r)) {
                each(r);
            }
        });
    };
    let limits = crate::peephole::Limits {
        needs: analyzed.then_some(&kept),
        ..limits
    };
    let points = lowerer
        .asm
        .safepoints(limits, frame.traces.area.len(), &area_live);
    let code = lowerer
        .asm
        .finish()
        .map_err(|e| (body.span, Unlowered::Encode(e)))?;
    let mut arguments = lowerer.call_maps;
    let sites = code
        .marks
        .iter()
        .zip(&points.marks)
        .map(|(&offset, mark)| StackMap {
            offset,
            area: mark.map_or_else(Box::default, |m| std::mem::take(&mut arguments[m])),
        })
        .collect();
    Ok(Function {
        name: instance.name.clone(),
        code: code.bytes.into_boxed_slice(),
        registers: lowerer.region + lowerer.region_size,
        returns: frame.returns,
        params: frame.params,
        area,
        indirect_result: frame.indirect_result,
        constants: code.constants.into_boxed_slice(),
        tables: code.tables.into_boxed_slice(),
        feedback_slots: 0,
        locations: code.locations.into_boxed_slice(),
        locals: frame.locals.into_boxed_slice(),
        area_locals: frame.area_locals.into_boxed_slice(),
        stack_maps: StackMaps {
            registers: frame.traces.registers.into_boxed_slice(),
            area: frame.traces.area.into_boxed_slice(),
            sites,
            live: points.live.into_boxed_slice(),
            result: frame.traces.result.into_boxed_slice(),
        },
    })
}

/// The local the statement or call at `at` sets, if it sets a whole one.
fn set_whole<A: MirAlloc>(body: &Body<A>, at: MirLocation) -> Option<LocalId> {
    let block = body.block(BlockId(at.block));
    let place = match (
        block.statements.get(at.statement as usize).map(|s| &s.kind),
        &block.terminator.kind,
    ) {
        (Some(StatementKind::Assign(place, _)), _) => place,
        (None, TerminatorKind::Call { dest, .. }) => dest,
        _ => return None,
    };
    place.projection.is_empty().then_some(place.local)
}

pub(super) struct BodyLowerer<'d, 'a, A: MirAlloc> {
    pub(super) types: Types<'a>,
    pub(super) driver: &'d mut Driver<'a, A>,
    pub(super) body: &'a Body<A>,
    /// The routine the body is written in.
    pub(super) def: DefId,
    /// What fills the instance's parameters.
    pub(super) subst: Subst,
    /// Each local's type.
    pub(super) tys: Vec<CTy>,
    pub(super) asm: Assembler,
    /// Where each local lives.
    pub(super) homes: Vec<Home>,
    /// The register holding the frame area's address.
    pub(super) base: Option<u32>,
    /// The first register of the scratch and call region.
    pub(super) region: u32,
    /// How many registers the region needs, at most.
    pub(super) region_size: u32,
    /// Scratch registers in use in the current statement.
    pub(super) scratch: u32,
    /// Where the frame area's scratch part starts, after the locals.
    pub(super) area_start: u64,
    /// Scratch bytes in use in the current statement.
    pub(super) area_scratch: u64,
    /// How many scratch bytes the area needs, at most.
    pub(super) area_scratch_size: u64,
    /// Each block's label.
    pub(super) labels: Vec<Label>,
    /// The edges that close a loop, as (from, to) blocks.
    pub(super) back_edges: HashSet<(u32, u32)>,
    /// How many callee bodies deep the code being lowered is inlined.
    pub(super) inline_depth: u32,
    /// Where a `return` goes while a callee is inlined.
    pub(super) inline_exit: Option<Label>,
    /// What each local stands for if it is a virtual reference.
    pub(super) vrefs: Vec<Option<super::vref::Vref>>,
    /// How many times each local is assigned.
    pub(super) defs: Vec<u32>,
    /// The locals of the instance's own body kept in registers though
    /// their address is taken.
    pub(super) promoted: HashSet<usize>,
    /// The promoted locals that had to go back to memory.
    pub(super) denied: HashSet<usize>,
    /// The next register an inlined callee's locals take.
    pub(super) inline_next: u32,
    /// The cost of everything inlined into this body so far.
    pub(super) inline_cost: u32,
    /// Where the registers of inlined callees hold references.
    pub(super) inline_traces: Vec<Trace>,
    /// For each local, whether the `gc` objects assigned to it stay in the
    /// frame area; empty if none does.
    pub(super) stays: Vec<bool>,
    /// Where the next such object goes in the area.
    pub(super) object_next: u64,
    /// Where those objects hold references.
    pub(super) object_traces: Vec<Trace>,
    /// Where the arguments the call being lowered copied into the area's
    /// scratch hold references.
    pub(super) call_area: Vec<Trace>,
    /// For each call marked in the assembler, in order, its
    /// [`Self::call_area`].
    pub(super) call_maps: Vec<Box<[Trace]>>,
}

impl<'a, A: MirAlloc> BodyLowerer<'_, 'a, A> {
    /// The MIR body being lowered.
    pub(super) fn body(&self) -> &'a Body<A> {
        self.body
    }
}

/// True if a block's statements emit nothing: storage markers only. In
/// shadow mode the end of storage is an instruction.
fn only_markers<A: MirAlloc>(block: &cyallo_mir::mir::BlockData<A>, shadow: bool) -> bool {
    block.statements.iter().all(|s| match s.kind {
        StatementKind::StorageLive(_) => true,
        StatementKind::StorageDead(_) => !shadow,
        _ => false,
    })
}

impl<A: MirAlloc> BodyLowerer<'_, '_, A> {
    pub(super) fn block(&mut self, block: BlockId) -> Result<(), Failure> {
        self.asm.bind(self.labels[block.index()]);
        let data = self.body.block(block);
        // Code inlined from a callee stays at its call's location.
        let located = self.inline_depth == 0;
        for (i, statement) in data.statements.iter().enumerate() {
            if located {
                self.asm.at(MirLocation {
                    block: block.0,
                    statement: to_u32(i),
                });
            }
            self.scratch = 0;
            self.area_scratch = 0;
            self.statement(&statement.kind)
                .map_err(|what| (statement.span, what))?;
        }
        if located {
            self.asm.at(MirLocation {
                block: block.0,
                statement: to_u32(data.statements.len()),
            });
        }
        self.scratch = 0;
        self.area_scratch = 0;
        self.terminator(block, &data.terminator.kind)
            .map_err(|what| (data.terminator.span, what))
    }

    fn statement(&mut self, kind: &StatementKind<A>) -> Result<(), Unlowered> {
        match kind {
            StatementKind::StorageLive(_) => Ok(()),
            StatementKind::StorageDead(local) => self.shadow_dead(*local),
            StatementKind::SetProp { .. } => Err(Unlowered::SetProp),
            StatementKind::Assign(place, rvalue) => {
                self.assign_place(place, rvalue)?;
                let mut result = Ok(());
                super::shadow::each_operand(rvalue, &mut |operand| {
                    if result.is_ok() {
                        result = self.shadow_moves([operand], Some(place));
                    }
                });
                result
            }
        }
    }

    /// `place = rvalue`. A value is built where it goes unless what it is
    /// built from may be there too, as in `t = (t.1, t.0)`: then it is
    /// built apart and moved in.
    fn assign_place(&mut self, place: &Place<A>, rvalue: &Rvalue<A>) -> Result<(), Unlowered> {
        // A virtual reference is made by nothing.
        if place.projection.is_empty() && self.vrefs[place.local.index()].is_some() {
            return Ok(());
        }
        let gc = match rvalue {
            Rvalue::Alloc(AllocKind::Gc | AllocKind::FrozenGc, operand) => Some(operand),
            _ => None,
        };
        let stays = place.projection.is_empty()
            && self.stays.get(place.local.index()) == Some(&true)
            && !self.owns_memory(&place_ty(self.types, &self.tys, place).0);
        if let Some(operand) = gc
            && !stays
        {
            return self.assign_gc(place, operand);
        }
        let at = self.place(place)?;
        let apart = may_overlap(place, rvalue);
        if self.types.layout(&at.ty).is_ok() {
            let dest = if apart {
                let scalars = self.types.layout(&at.ty).map_err(Unlowered::Type)?;
                Regs {
                    first: self.scratch(scalars.len()),
                    scalars,
                }
            } else {
                self.target(&at)?
            };
            match gc {
                Some(operand) => self.gc_in_frame(&dest, &at.ty, operand)?,
                None => self.rvalue(&dest, &at.ty, rvalue)?,
            }
            match at.loc {
                Loc::Regs(first) if apart => self.copy(first, dest.first, dest.scalars.len()),
                _ => self.commit(&at, &dest)?,
            }
            self.barrier(&at);
            return Ok(());
        }
        let Loc::Mem { ptr, offset } = at.loc else {
            return Err(Unlowered::Place);
        };
        if !apart {
            self.rvalue_in_memory(ptr, offset, &at.ty, rvalue)?;
            self.barrier(&at);
            return Ok(());
        }
        let mem = self.types.mem(&at.ty).map_err(Unlowered::Type)?;
        let slot = self.area_slot(mem);
        let built = self.scratch(1);
        self.asm
            .emit(Op::AddrFrame, &[Arg::Reg(built), Arg::Imm(slot)]);
        self.rvalue_in_memory(built, 0, &at.ty, rvalue)?;
        let built = At {
            loc: Loc::Mem {
                ptr: built,
                offset: 0,
            },
            ty: at.ty.clone(),
            len: None,
            barrier: None,
        };
        self.copy_memory(ptr, offset, &built, &at.ty)?;
        self.barrier(&at);
        Ok(())
    }

    /// Follows a write to `at` with `gc.barrier` if it lies in a `gc`
    /// object (Q60.7).
    pub(super) fn barrier(&mut self, at: &At) {
        if let Some(object) = at.barrier {
            self.asm.emit(Op::GcBarrier, &[Arg::Reg(object)]);
        }
    }

    /// Before the first block: the frame area's address into its register,
    /// and each parameter whose address is taken from its registers into
    /// the area.
    fn prologue(&mut self, incoming: &[(u32, u32)]) -> Result<(), Unlowered> {
        let Some(base) = self.base else {
            return Ok(());
        };
        self.asm.emit(Op::AddrFrame, &[Arg::Reg(base), Arg::Imm(0)]);
        for (i, &(first, _)) in incoming.iter().enumerate().skip(1) {
            if let Home::Area(offset) = self.homes[i] {
                let ty = self.tys[i].clone();
                self.transfer(Dir::Store, first, base, i64::from(offset), &ty)?;
            }
        }
        Ok(())
    }

    /// What an operand's registers hold, if its type shows it.
    fn operand_scalars(&self, operand: &Operand<A>) -> Option<Scalars> {
        let ty = operand_ty(self.types, &self.tys, operand);
        if has_unknown(&ty) {
            return None;
        }
        self.types.layout(&ty).ok()
    }

    /// The layout of a constant nothing around it types.
    fn default_scalars(&self, operand: &Operand<A>) -> Option<Scalars> {
        let ty = typing::default_ty(self.types, operand);
        if has_unknown(&ty) {
            return None;
        }
        self.types.layout(&ty).ok()
    }

    // ---- Values ----

    fn rvalue(&mut self, dest: &Regs, ty: &CTy, rvalue: &Rvalue<A>) -> Result<(), Unlowered> {
        match rvalue {
            Rvalue::Use(operand) => self.assign(dest, operand),
            Rvalue::Binary(op, left, right) => {
                let range = (!is_comparison(*op))
                    .then(|| self.result_range([Some(left), Some(right)], ty))
                    .flatten();
                self.binary(dest, *op, left, right, range)
            }
            Rvalue::Unary(op, operand) => {
                self.unary(dest, *op, operand)?;
                match self.result_range([Some(operand), None], ty) {
                    Some(range) => self.check_negated(dest, range),
                    None => Ok(()),
                }
            }
            Rvalue::Cast {
                kind: CastKind::As,
                operand,
                ..
            } => self.cast(dest, operand),
            Rvalue::Cast {
                kind: CastKind::Checked,
                operand,
                ..
            } => self.downcast(dest, ty, operand),
            Rvalue::ToDyn { operand, .. } => self.coerce_dyn(dest, ty, operand),
            Rvalue::Aggregate(kind, operands) => self.aggregate(dest, ty, kind, operands),
            Rvalue::Ref {
                place,
                mutable,
                two_phase,
            } => {
                let at = self.address(dest, place)?;
                self.shadow_borrow(dest, &at, *mutable, *two_phase)
            }
            Rvalue::Discriminant(place) => {
                let ty = place_ty(self.types, &self.tys, place).0;
                let at = self.place(place)?.loc;
                let temp = self.scratch(1);
                let tag = self.types.tag(&ty).map_err(Unlowered::Type)?;
                let shadow = self.shadow();
                tag.load(&mut self.asm, dest.first, &at, temp, shadow)
            }
            Rvalue::Repeat(..) => Err(Unlowered::Rvalue(Built::Array)),
            Rvalue::Len(place) => {
                let ty = place_ty(self.types, &self.tys, place).0;
                if let CTy::Slice(_) = ty {
                    let len = self.place(place)?.len.ok_or(Unlowered::Place)?;
                    self.copy(dest.first, len, 1);
                    return Ok(());
                }
                let array = self.types.array(&ty).map_err(Unlowered::Type)?;
                self.asm.load(dest.first, array.len);
                Ok(())
            }
            Rvalue::Alloc(AllocKind::Rc, operand) => self.alloc_rc(dest, ty, operand),
            Rvalue::Alloc(AllocKind::Gc | AllocKind::FrozenGc, _) => {
                unreachable!("`assign_place` makes `gc` objects itself")
            }
            Rvalue::GetProp { .. } | Rvalue::DeleteProp { .. } => {
                Err(Unlowered::Rvalue(Built::Property))
            }
            Rvalue::Closure { body, captures } => self.closure_value(dest, *body, captures),
            Rvalue::Specialize(_) => Err(Unlowered::Rvalue(Built::Specialization)),
        }
    }

    fn aggregate(
        &mut self,
        dest: &Regs,
        ty: &CTy,
        kind: &Aggregate<A>,
        operands: &[Operand<A>],
    ) -> Result<(), Unlowered> {
        let types = self.types;
        let mut parts = Vec::new();
        match kind {
            Aggregate::Tuple => {
                for (i, operand) in operands.iter().enumerate() {
                    let (offset, t) = types.element(ty, to_u32(i)).map_err(Unlowered::Type)?;
                    parts.push((offset, t, operand));
                }
            }
            Aggregate::Record { fields, rest, .. } => {
                if *rest {
                    return Err(Unlowered::Rvalue(Built::BareRest));
                }
                for (name, operand) in fields.iter().zip(operands) {
                    let (offset, t) = types.field(ty, *name).map_err(Unlowered::Type)?;
                    parts.push((offset, t, operand));
                }
            }
            Aggregate::Variant { index, .. } => {
                let tag = types.tag(ty).map_err(Unlowered::Type)?;
                tag.set_registers(&mut self.asm, dest.first, *index)?;
                if let Some(operand) = operands.first() {
                    let (offset, t) = types.payload(ty, *index).map_err(Unlowered::Type)?;
                    parts.push((offset, t, operand));
                }
            }
            Aggregate::Array => return Err(Unlowered::Rvalue(Built::Array)),
        }
        for (offset, t, operand) in parts {
            let scalars = types.layout(&t).map_err(Unlowered::Type)?;
            let regs = Regs {
                first: dest.first + to_u32(offset),
                scalars,
            };
            self.assign(&regs, operand)?;
        }
        Ok(())
    }

    fn binary(
        &mut self,
        dest: &Regs,
        op: BinaryOp,
        left: &Operand<A>,
        right: &Operand<A>,
        range: Option<IntRange>,
    ) -> Result<(), Unlowered> {
        // The operands' type: from whichever has one; else, for one whose
        // result is of that type, the result's; else their default.
        let like = self
            .operand_scalars(left)
            .or_else(|| self.operand_scalars(right))
            .or_else(|| (!is_comparison(op)).then(|| dest.scalars.clone()))
            .or_else(|| self.default_scalars(left))
            .or_else(|| self.default_scalars(right))
            .ok_or(Unlowered::Rvalue(Built::UntypedOperand))?;
        let [scalar] = like[..] else {
            return Err(Unlowered::Rvalue(Built::CompoundOperator));
        };
        if scalar == Scalar::Int {
            return self.int_binary(dest, op, left, right);
        }
        if self.types.checking && (self.is_type_value(left) || self.is_type_value(right)) {
            return self.type_binary(dest, op, left, right);
        }
        let a = self.operand(left, &like)?;
        let b = self.operand(right, &like)?;
        let Some(range) = range else {
            return self.emit_binary(dest.first, op, scalar, a.first, b.first);
        };
        let operands = [
            (a.first, self.operand_values(left, scalar)),
            (b.first, self.operand_values(right, scalar)),
        ];
        emit_ranged(&mut self.asm, dest.first, op, scalar, operands, range)
            .ok_or(Unlowered::Rvalue(Built::Operator))
    }

    /// What `operand`, a `scalar`, may hold, as far as its type or its
    /// being a literal says.
    pub(super) fn operand_values(&self, operand: &Operand<A>, scalar: Scalar) -> Interval {
        if let Operand::Constant(Constant::Lit { kind, text, .. }) = operand
            && let Some(value) = literal_value(*kind, text, scalar)
        {
            return value;
        }
        if let CTy::Ranged(range) = operand_ty(self.types, &self.tys, operand) {
            range_values(*range, scalar)
        } else {
            scalar_values(scalar)
        }
    }

    /// The ranged integer type arithmetic on `operands` gives, if it gives
    /// one (Q61.5): an operand's, or `ty`, the type it is written to.
    fn result_range(&self, operands: [Option<&Operand<A>>; 2], ty: &CTy) -> Option<IntRange> {
        let ranged = |ty: &CTy| match ty {
            CTy::Ranged(range) => Some(**range),
            _ => None,
        };
        ranged(ty).or_else(|| {
            operands
                .into_iter()
                .flatten()
                .find_map(|operand| ranged(&operand_ty(self.types, &self.tys, operand)))
        })
    }

    /// Traps if `dest`, a negated value of `range`, is outside it (Q61.5).
    fn check_negated(&mut self, dest: &Regs, range: IntRange) -> Result<(), Unlowered> {
        let scalar = dest
            .scalar()
            .ok_or(Unlowered::Rvalue(Built::CompoundOperator))?;
        emit_negated_in_range(&mut self.asm, dest.first, scalar, range);
        Ok(())
    }

    /// `dst = a op b` on `scalar`.
    pub(super) fn emit_binary(
        &mut self,
        dst: u32,
        op: BinaryOp,
        scalar: Scalar,
        a: u32,
        b: u32,
    ) -> Result<(), Unlowered> {
        let (op, swap) = binary_op(op, scalar).ok_or(Unlowered::Rvalue(Built::Operator))?;
        let (x, y) = if swap { (b, a) } else { (a, b) };
        self.asm
            .emit(op, &[Arg::Reg(dst), Arg::Reg(x), Arg::Reg(y)]);
        Ok(())
    }

    fn unary(&mut self, dest: &Regs, op: UnaryOp, operand: &Operand<A>) -> Result<(), Unlowered> {
        if dest.scalar() == Some(Scalar::Int) {
            return self.int_unary(dest, op, operand);
        }
        let a = self.operand(operand, &dest.scalars)?;
        let scalar = a
            .scalar()
            .ok_or(Unlowered::Rvalue(Built::CompoundOperator))?;
        let op = unary_op(op, scalar).ok_or(Unlowered::Rvalue(Built::Operator))?;
        self.asm
            .emit(op, &[Arg::Reg(dest.first), Arg::Reg(a.first)]);
        Ok(())
    }

    pub(super) fn cast(&mut self, dest: &Regs, operand: &Operand<A>) -> Result<(), Unlowered> {
        if self.operand_scalars(operand).as_deref() == Some(&[Scalar::Int]) {
            return self.int_cast(dest, operand);
        }
        let to = dest.scalar().ok_or(Unlowered::Cast)?;
        let from_scalars = self
            .operand_scalars(operand)
            .or_else(|| self.default_scalars(operand))
            .ok_or(Unlowered::Rvalue(Built::UntypedOperand))?;
        let a = self.operand(operand, &from_scalars)?;
        let from = a.scalar().ok_or(Unlowered::Cast)?;
        emit_convert(&mut self.asm, dest.first, a.first, from, to).ok_or(Unlowered::Cast)
    }

    // ---- Branches ----

    fn terminator(&mut self, block: BlockId, kind: &TerminatorKind<A>) -> Result<(), Unlowered> {
        match kind {
            TerminatorKind::Goto(target) => {
                self.goto(block, *target);
                Ok(())
            }
            TerminatorKind::Drop { place, target } => {
                if self.drop_place(place)? && self.shadow() {
                    self.shadow_moved(place)?;
                }
                self.goto(block, *target);
                Ok(())
            }
            TerminatorKind::Return => {
                if let Some(exit) = self.inline_exit {
                    // The callee's result is in place; go on after the
                    // call.
                    if block.index() + 1 != self.body.blocks.len() {
                        self.asm.emit(Op::Br, &[Arg::Target(exit)]);
                    }
                    return Ok(());
                }
                // A result whose address was taken moves from the area to
                // the result registers.
                if let (Home::Area(offset), Some(base)) = (self.homes[0], self.base) {
                    let ty = self.tys[0].clone();
                    self.transfer(Dir::Load, 0, base, i64::from(offset), &ty)?;
                }
                self.asm.emit(Op::BrRet, &[]);
                Ok(())
            }
            TerminatorKind::Unreachable => {
                self.asm.emit(Op::Trap, &[Arg::Trap(TrapCode::Unreachable)]);
                Ok(())
            }
            TerminatorKind::Switch {
                discr,
                targets,
                otherwise,
            } => self.switch(block, discr, targets, *otherwise),
            TerminatorKind::Call {
                callee,
                args,
                dest,
                target,
                generics,
                ..
            } => {
                self.call(callee, args, dest, generics)?;
                match target {
                    Some(target) => self.goto(block, *target),
                    None => self.asm.emit(Op::Trap, &[Arg::Trap(TrapCode::NoReturn)]),
                }
                Ok(())
            }
        }
    }

    /// Where an edge to `target` really ends up, past blocks that only
    /// go on. An edge that closes a loop is left as it is, so that it
    /// charges the budget.
    fn thread(&self, from: BlockId, mut target: BlockId) -> BlockId {
        if self.back_edges.contains(&(from.0, target.0)) {
            return target;
        }
        for _ in 0..8 {
            let data = self.body.block(target);
            match data.terminator.kind {
                TerminatorKind::Goto(next)
                    if only_markers(data, self.driver.shadow)
                        && next != target
                        && !self.back_edges.contains(&(target.0, next.0)) =>
                {
                    target = next;
                }
                _ => break,
            }
        }
        target
    }

    /// Goes on to `target`: nothing if it is next, `br.loop` if the edge
    /// closes a loop, `br` otherwise.
    fn goto(&mut self, from: BlockId, target: BlockId) {
        let target = self.thread(from, target);
        if target.0 == from.0 + 1 {
            return;
        }
        // A block that only returns needn't be jumped to.
        if !self.back_edges.contains(&(from.0, target.0)) && !matches!(self.homes[0], Home::Area(_))
        {
            let data = self.body.block(target);
            if only_markers(data, self.driver.shadow)
                && matches!(data.terminator.kind, TerminatorKind::Return)
            {
                match self.inline_exit {
                    Some(exit) => self.asm.emit(Op::Br, &[Arg::Target(exit)]),
                    None => self.asm.emit(Op::BrRet, &[]),
                }
                return;
            }
        }
        // Only an edge that closes a loop charges the budget (Q39.9).
        let op = if self.back_edges.contains(&(from.0, target.0)) {
            Op::BrLoop
        } else {
            Op::Br
        };
        self.asm
            .emit(op, &[Arg::Target(self.labels[target.index()])]);
    }

    fn switch(
        &mut self,
        block: BlockId,
        discr: &Operand<A>,
        targets: &[(u128, BlockId)],
        otherwise: BlockId,
    ) -> Result<(), Unlowered> {
        let like = self
            .operand_scalars(discr)
            .or_else(|| self.default_scalars(discr))
            .ok_or(Unlowered::Rvalue(Built::UntypedOperand))?;
        let value = self.operand(discr, &like)?;
        let scalar = value
            .scalar()
            .ok_or(Unlowered::Rvalue(Built::CompoundMatch))?;
        self.shadow_moves([discr], None)?;
        if scalar == Scalar::Bool {
            // One `br.if`: to where `true` goes, then on to where `false`
            // goes.
            let to = |value: u128| {
                targets
                    .iter()
                    .find(|&&(case, _)| case == value)
                    .map_or(otherwise, |&(_, t)| t)
            };
            let (yes, no) = (to(1), to(0));
            self.asm.emit(
                Op::BrIf,
                &[Arg::Reg(value.first), Arg::Target(self.labels[yes.index()])],
            );
            self.goto(block, no);
        } else {
            let cases = targets
                .iter()
                .map(|&(case, target)| (scalar.normalize(case as u64), self.labels[target.index()]))
                .collect();
            let table = self.asm.table(cases, self.labels[otherwise.index()]);
            self.asm
                .emit(Op::BrCase, &[Arg::Reg(value.first), Arg::Table(table)]);
        }
        Ok(())
    }
}

/// True if what `rvalue` reads may be where `place` is, so building it in
/// place could overwrite a part before it is read: it reads the same
/// local, or both go through a reference.
fn may_overlap<A: MirAlloc>(place: &Place<A>, rvalue: &Rvalue<A>) -> bool {
    let operands: &[Operand<A>] = match rvalue {
        Rvalue::Aggregate(_, operands) => operands,
        Rvalue::Repeat(value, _) => std::slice::from_ref(value),
        _ => return false,
    };
    let through = |p: &Place<A>| p.projection.contains(&Projection::Deref);
    operands.iter().any(|operand| match operand {
        Operand::Copy(p) | Operand::Move(p) => {
            p.local == place.local || (through(p) && through(place))
        }
        Operand::Constant(_) => false,
    })
}

/// The edges of `body`'s graph that close a loop: those to a block still
/// on the path of a depth-first walk from the start.
pub(super) fn back_edges<A: MirAlloc>(body: &Body<A>) -> HashSet<(u32, u32)> {
    #[derive(Clone, Copy, PartialEq)]
    enum Mark {
        New,
        OnPath,
        Done,
    }
    let mut marks = vec![Mark::New; body.blocks.len()];
    let mut edges = HashSet::new();
    // Each entry: a block, and how many of its successors were visited.
    let mut stack = vec![(BlockId::START, 0usize)];
    marks[0] = Mark::OnPath;
    while let Some(&mut (block, ref mut next)) = stack.last_mut() {
        let mut successors = body.block(block).terminator.kind.successors();
        match successors.nth(*next) {
            Some(to) => {
                *next += 1;
                match marks[to.index()] {
                    Mark::New => {
                        marks[to.index()] = Mark::OnPath;
                        stack.push((to, 0));
                    }
                    Mark::OnPath => {
                        edges.insert((block.0, to.0));
                    }
                    Mark::Done => {}
                }
            }
            None => {
                marks[block.index()] = Mark::Done;
                stack.pop();
            }
        }
    }
    edges
}
