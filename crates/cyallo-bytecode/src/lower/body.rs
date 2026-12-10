//! Lowering one instance's body, block by block.

use std::collections::HashSet;

use cyallo_air::DefId;
use cyallo_air::prim::Prim;
use cyallo_air::types::ConstValue;
use cyallo_hir::hir::{AllocKind, BinaryOp, CastKind, PointerKind, UnaryOp};
use cyallo_lexer::Span;
use cyallo_mir::mir::{
    Aggregate, BlockId, Body, Callee, Constant, LocalKind, Operand, Place, Projection, Rvalue,
    StatementKind, TerminatorKind,
};

use super::cty::{CArg, CTy, Subst, Types};
use super::frame::plan_frame;
use super::instance::{Resolved, const_positions, param_ty, signature_params};
use super::layout::{Scalar, Scalars, TAG};
use super::ops::{binary_op, emit_convert, literal, to_u32, unary_op};
use super::place::{At, Dir, Home, Loc, Regs};
use super::unlowered::{Built, CallKind};
use super::{Driver, Instance, Unlowered};
use crate::encode::{Arg, Assembler, Label};
use crate::module::{AREA_ALIGN, Function, MirLocation, StackMap, StackMaps, Trace, TrapCode};
use crate::op::Op;

mod typing;

use typing::{has_unknown, is_comparison};
pub(super) use typing::{local_types, operand_ty, place_ty, resolve, signature_types};

/// Why a body doesn't lower, and where.
pub(super) type Failure = (Span, Unlowered);

/// Lowers one instance.
pub(super) fn lower_instance(
    driver: &mut Driver<'_>,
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
    let candidates = super::vref::promotable(types, body, &tys);
    let mut denied: HashSet<usize> = HashSet::new();
    let mut reserve = 0u32;
    let (mut lowerer, mut frame, area_start) = loop {
        let promoted: HashSet<usize> = candidates.difference(&denied).copied().collect();
        let frame = plan_frame(types, body, &tys, &promoted)?;
        let area_start = frame.area.next_multiple_of(u64::from(AREA_ALIGN));
        let mut lowerer = BodyLowerer {
            types,
            driver: &mut *driver,
            body,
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
    let known = !live_in.is_empty() && std::env::var_os("CYALLO_KEEP_LOCALS").is_none();
    let poison = known && std::env::var_os("CYALLO_POISON_LOCALS").is_some();
    lowerer.asm.optimize(crate::peephole::Limits {
        registers: lowerer.region + lowerer.region_size,
        returns: frame.returns,
        temps_from: frame.registers,
        needs: known.then_some(&needs),
        locals: &all,
        poison,
    });
    let code = lowerer
        .asm
        .finish()
        .map_err(|e| (body.span, Unlowered::Encode(e)))?;
    let calls = code
        .marks
        .iter()
        .zip(lowerer.call_maps)
        .map(|(&offset, area)| StackMap { offset, area })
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
            calls,
            result: frame.traces.result.into_boxed_slice(),
        },
    })
}

pub(super) struct BodyLowerer<'d, 'a> {
    pub(super) types: Types<'a>,
    pub(super) driver: &'d mut Driver<'a>,
    pub(super) body: &'a Body,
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
    /// Where the arguments the call being lowered copied into the area's
    /// scratch hold references.
    pub(super) call_area: Vec<Trace>,
    /// For each call marked in the assembler, in order, its
    /// [`Self::call_area`].
    pub(super) call_maps: Vec<Box<[Trace]>>,
}

impl<'a> BodyLowerer<'_, 'a> {
    /// The MIR body being lowered.
    pub(super) fn body(&self) -> &'a Body {
        self.body
    }
}

/// True if a block's statements emit nothing: storage markers only.
fn only_markers(block: &cyallo_mir::mir::BlockData) -> bool {
    block.statements.iter().all(|s| {
        matches!(
            s.kind,
            StatementKind::StorageLive(_) | StatementKind::StorageDead(_)
        )
    })
}

impl BodyLowerer<'_, '_> {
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

    fn statement(&mut self, kind: &StatementKind) -> Result<(), Unlowered> {
        match kind {
            StatementKind::StorageLive(_) | StatementKind::StorageDead(_) => Ok(()),
            StatementKind::SetProp { .. } => Err(Unlowered::SetProp),
            StatementKind::Assign(place, rvalue) => self.assign_place(place, rvalue),
        }
    }

    /// `place = rvalue`. A value is built where it goes unless what it is
    /// built from may be there too, as in `t = (t.1, t.0)`: then it is
    /// built apart and moved in.
    fn assign_place(&mut self, place: &Place, rvalue: &Rvalue) -> Result<(), Unlowered> {
        // A virtual reference is made by nothing.
        if place.projection.is_empty() && self.vrefs[place.local.index()].is_some() {
            return Ok(());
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
            self.rvalue(&dest, &at.ty, rvalue)?;
            match at.loc {
                Loc::Regs(first) if apart => self.copy(first, dest.first, dest.scalars.len()),
                _ => self.commit(&at, &dest)?,
            }
            return Ok(());
        }
        let Loc::Mem { ptr, offset } = at.loc else {
            return Err(Unlowered::Place);
        };
        if !apart {
            return self.rvalue_in_memory(ptr, offset, &at.ty, rvalue);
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
        };
        self.copy_memory(ptr, offset, &built, &at.ty)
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
    fn operand_scalars(&self, operand: &Operand) -> Option<Scalars> {
        let ty = operand_ty(self.types, &self.tys, operand);
        if has_unknown(&ty) {
            return None;
        }
        self.types.layout(&ty).ok()
    }

    // ---- Values ----

    fn rvalue(&mut self, dest: &Regs, ty: &CTy, rvalue: &Rvalue) -> Result<(), Unlowered> {
        match rvalue {
            Rvalue::Use(operand) => self.assign(dest, operand),
            Rvalue::Binary(op, left, right) => self.binary(dest, *op, left, right),
            Rvalue::Unary(op, operand) => self.unary(dest, *op, operand),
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
            Rvalue::Ref { place, .. } => self.address(dest, place),
            Rvalue::Discriminant(place) => {
                // The tag is an enum's first register, and first in memory.
                match self.place(place)?.loc {
                    Loc::Regs(r) => self.copy(dest.first, r, 1),
                    Loc::Mem { ptr, offset } => self.load_scalar(dest.first, ptr, offset, TAG),
                }
                Ok(())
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
            Rvalue::Alloc(..) => Err(Unlowered::Rvalue(Built::Gc)),
            Rvalue::GetProp { .. } | Rvalue::DeleteProp { .. } => {
                Err(Unlowered::Rvalue(Built::Property))
            }
            Rvalue::Closure { .. } => Err(Unlowered::Rvalue(Built::Closure)),
            Rvalue::Specialize(_) => Err(Unlowered::Rvalue(Built::Specialization)),
        }
    }

    fn aggregate(
        &mut self,
        dest: &Regs,
        ty: &CTy,
        kind: &Aggregate,
        operands: &[Operand],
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
                self.asm.load(dest.first, u64::from(*index));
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
        left: &Operand,
        right: &Operand,
    ) -> Result<(), Unlowered> {
        // The operands' type: from whichever has one, else the result's.
        let like = self
            .operand_scalars(left)
            .or_else(|| self.operand_scalars(right))
            .unwrap_or_else(|| {
                if is_comparison(op) {
                    self.types
                        .layouts
                        .list(&[Scalar::of(Prim::I64).unwrap_or(Scalar::I64)])
                } else {
                    dest.scalars.clone()
                }
            });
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
        self.emit_binary(dest.first, op, scalar, a.first, b.first)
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

    fn unary(&mut self, dest: &Regs, op: UnaryOp, operand: &Operand) -> Result<(), Unlowered> {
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

    fn cast(&mut self, dest: &Regs, operand: &Operand) -> Result<(), Unlowered> {
        if self.operand_scalars(operand).as_deref() == Some(&[Scalar::Int]) {
            return self.int_cast(dest, operand);
        }
        let to = dest.scalar().ok_or(Unlowered::Cast)?;
        let from_scalars = self
            .operand_scalars(operand)
            .unwrap_or_else(|| dest.scalars.clone());
        let a = self.operand(operand, &from_scalars)?;
        let from = a.scalar().ok_or(Unlowered::Cast)?;
        emit_convert(&mut self.asm, dest.first, a.first, from, to).ok_or(Unlowered::Cast)
    }

    /// `v as? T` between numbers (Q47): `v` converted, `Some` where
    /// converting it back gives `v` again with its sign, and `None` where
    /// it doesn't, as for `300 as? u8`, `-1 as? u16`, `2.5 as? i32` or a
    /// NaN. A conversion to or from a 64-bit integer saturates or rounds
    /// at 2^63 or 2^64, where converting back can give the value again by
    /// accident, so values from there on are `None` too.
    pub(super) fn checked_number(
        &mut self,
        dest: &Regs,
        operand: &Operand,
        from: Scalar,
        to: Scalar,
    ) -> Result<(), Unlowered> {
        let unlowered = || Unlowered::Rvalue(Built::CheckedCast);
        // `Some` is `Option`'s first variant: the tag is 1 for `None`. The
        // payload is the word after it.
        let tag = dest.first;
        let value = dest.first + 1;
        let x = self.operand(operand, &[from])?.first;
        emit_convert(&mut self.asm, value, x, from, to).ok_or_else(unlowered)?;
        let back = self.scratch(1);
        emit_convert(&mut self.asm, back, value, to, from).ok_or_else(unlowered)?;
        self.emit_binary(tag, BinaryOp::Ne, from, back, x)?;
        let int = |s: Scalar| !s.float();
        // A sign lost or gained: a negative value to an unsigned type, or
        // a big unsigned value read as a negative one.
        if from.signed() && int(to) && !to.signed() {
            self.or_below_zero(tag, x, from)?;
        }
        if int(from) && !from.signed() && to.signed() {
            self.or_below_zero(tag, value, to)?;
        }
        // Where a 64-bit integer's range ends, as a float.
        let limit = |s: Scalar| if s.signed() { 63 } else { 64 };
        if from.float() && int(to) && to.bits() == 64 {
            self.or_at_least_power(tag, x, from, limit(to))?;
        }
        if int(from) && from.bits() == 64 && to.float() {
            self.or_at_least_power(tag, value, to, limit(from))?;
        }
        Ok(())
    }

    /// `tag |= reg < 0`, `reg` a `scalar`.
    fn or_below_zero(&mut self, tag: u32, reg: u32, scalar: Scalar) -> Result<(), Unlowered> {
        let (zero, below) = (self.scratch(1), self.scratch(1));
        self.asm.load(zero, 0);
        self.emit_binary(below, BinaryOp::Lt, scalar, reg, zero)?;
        self.emit_binary(tag, BinaryOp::BitOr, Scalar::U64, tag, below)
    }

    /// `tag |= reg >= 2^power`, `reg` a float of type `scalar`.
    fn or_at_least_power(
        &mut self,
        tag: u32,
        reg: u32,
        scalar: Scalar,
        power: i32,
    ) -> Result<(), Unlowered> {
        let (bound, above) = (self.scratch(1), self.scratch(1));
        let bits = match scalar {
            Scalar::F32 => u64::from(2f32.powi(power).to_bits()),
            _ => 2f64.powi(power).to_bits(),
        };
        self.asm.load(bound, bits);
        self.emit_binary(above, BinaryOp::Ge, scalar, reg, bound)?;
        self.emit_binary(tag, BinaryOp::BitOr, Scalar::U64, tag, above)
    }

    // ---- Branches ----

    fn terminator(&mut self, block: BlockId, kind: &TerminatorKind) -> Result<(), Unlowered> {
        match kind {
            TerminatorKind::Goto(target) => {
                self.goto(block, *target);
                Ok(())
            }
            TerminatorKind::Drop { place, target } => {
                self.drop_place(place)?;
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
                ..
            } => {
                self.call(callee, args, dest)?;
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
                    if only_markers(data)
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
            if only_markers(data) && matches!(data.terminator.kind, TerminatorKind::Return) {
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
        discr: &Operand,
        targets: &[(u128, BlockId)],
        otherwise: BlockId,
    ) -> Result<(), Unlowered> {
        let like = self
            .operand_scalars(discr)
            .unwrap_or_else(|| self.types.layouts.list(&[Scalar::I64]));
        let value = self.operand(discr, &like)?;
        let scalar = value
            .scalar()
            .ok_or(Unlowered::Rvalue(Built::CompoundMatch))?;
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
fn may_overlap(place: &Place, rvalue: &Rvalue) -> bool {
    let operands: &[Operand] = match rvalue {
        Rvalue::Aggregate(_, operands) => operands,
        Rvalue::Repeat(value, _) => std::slice::from_ref(value),
        _ => return false,
    };
    let through = |p: &Place| p.projection.contains(&Projection::Deref);
    operands.iter().any(|operand| match operand {
        Operand::Copy(p) | Operand::Move(p) => {
            p.local == place.local || (through(p) && through(place))
        }
        Operand::Constant(_) => false,
    })
}

/// The edges of `body`'s graph that close a loop: those to a block still
/// on the path of a depth-first walk from the start.
pub(super) fn back_edges(body: &Body) -> HashSet<(u32, u32)> {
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
