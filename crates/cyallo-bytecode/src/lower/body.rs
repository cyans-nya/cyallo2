//! Lowering one instance's body, block by block.

use std::collections::HashSet;

use cyallo_air::DefId;
use cyallo_air::prim::Prim;
use cyallo_air::types::ParamSig;
use cyallo_hir::hir::{BinaryOp, CastKind, UnaryOp};
use cyallo_lexer::Span;
use cyallo_mir::mir::{
    Aggregate, BlockId, Body, Callee, Constant, LocalKind, Operand, Place, Projection, Rvalue,
    StatementKind, TerminatorKind,
};

use super::cty::{CArg, CTy, Subst, Types};
use super::instance::{Resolved, const_positions, param_ty, signature_params};
use super::layout::{Mem, Scalar, TAG};
use super::ops::{binary_op, const_bits, f64_to_int, literal, to_u32, unary_op, wrap_op};
use super::place::{At, Dir, Home, Loc, Regs};
use super::{Driver, Instance, Unlowered};
use crate::encode::{Arg, Assembler, Label};
use crate::module::{AREA_ALIGN, Function, LocalArea, LocalRegs, MirLocation, TrapCode};
use crate::op::Op;

/// Why a body doesn't lower, and where.
pub(super) type Failure = (Span, Unlowered);

/// How many times the types of untyped locals are worked out again from
/// what is assigned to them.
const INFER_PASSES: usize = 8;

/// How deeply types nest before a drop is taken to need a destructor.
const MAX_DROP_DEPTH: u32 = 64;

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
    let frame = plan_frame(types, body, &tys)?;
    let area_start = frame.area.next_multiple_of(u64::from(AREA_ALIGN));
    let mut lowerer = BodyLowerer {
        types,
        driver,
        body,
        subst: instance.subst.clone(),
        tys,
        asm: Assembler::new(),
        homes: frame.homes,
        base: frame.base,
        region: frame.registers,
        region_size: 0,
        scratch: 0,
        area_start,
        area_scratch: 0,
        area_scratch_size: 0,
        labels: Vec::new(),
        back_edges: back_edges(body),
    };
    lowerer.labels = body.block_ids().map(|_| lowerer.asm.label()).collect();
    lowerer
        .prologue(&frame.incoming)
        .map_err(|what| (body.span, what))?;
    for block in body.block_ids() {
        lowerer.block(block)?;
    }
    let area = area_start + lowerer.area_scratch_size;
    let too_large = || (body.span, Unlowered::TooLarge);
    let area = u32::try_from(area)
        .ok()
        .filter(|&a| i32::try_from(a).is_ok())
        .ok_or_else(too_large)?;
    let code = lowerer
        .asm
        .finish()
        .map_err(|e| (body.span, Unlowered::Encode(e)))?;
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
        stack_maps: Box::new([]),
    })
}

/// Where each local of a body lives, and the frame around them.
struct Frame {
    homes: Vec<Home>,
    /// The registers each result and parameter arrives or leaves in:
    /// where it starts and how many.
    incoming: Vec<(u32, u32)>,
    returns: u32,
    params: u32,
    /// The register holding the frame area's address, if anything lives
    /// there.
    base: Option<u32>,
    /// The registers the locals and the base take.
    registers: u32,
    /// The bytes the locals living in the area take.
    area: u64,
    indirect_result: u32,
    locals: Vec<LocalRegs>,
    area_locals: Vec<LocalArea>,
}

/// Plans the frame: the results and parameters first, in their registers
/// or as an address, then every other local, each in registers unless
/// its address is taken or it has none, when it lives in the frame area
/// (Q39.7).
fn plan_frame(types: Types<'_>, body: &Body, tys: &[CTy]) -> Result<Frame, Failure> {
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
        let home = match types.layout(ty) {
            Ok(scalars) => {
                let count = to_u32(scalars.len());
                if in_signature {
                    frame.incoming.push((next, count));
                }
                if taken[i] {
                    if in_signature {
                        next += count;
                    }
                    let mem = types.mem(ty).map_err(|t| (decl.span, Unlowered::Type(t)))?;
                    in_area(mem, &mut frame).ok_or(too_large)?
                } else {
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
                    }
                    next += 1;
                    Home::Indirect(next - 1)
                } else {
                    in_area(mem, &mut frame).ok_or(too_large)?
                }
            }
        };
        frame.homes.push(home);
    }
    frame.returns = frame.incoming.first().map_or(0, |&(_, n)| n);
    frame.params = frame.incoming.iter().skip(1).map(|&(_, n)| n).sum();
    if frame.homes.iter().any(|h| matches!(h, Home::Area(_))) {
        frame.base = Some(next);
        next += 1;
    }
    frame.registers = next;
    frame.area = area;
    Ok(frame)
}

/// Which locals have their own address taken: those must live in memory.
/// A reference through a `*` points elsewhere, so it takes none.
fn address_taken(body: &Body) -> Vec<bool> {
    let mut taken = vec![false; body.locals.len()];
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

/// The types of a body's results and parameters, for an instance: as MIR
/// declares them, or from the signature where MIR has none.
pub(super) fn signature_types(
    types: Types<'_>,
    body: &Body,
    def: DefId,
    subst: &Subst,
) -> Vec<CTy> {
    let declared = signature_params(types, def);
    (0..=body.arg_count as usize)
        .map(|i| {
            let ty = types.concrete(body.locals[i].ty, subst);
            if !has_unknown(&ty) {
                return ty;
            }
            let from_sig = match i {
                0 => types
                    .analysis
                    .types
                    .routines
                    .get(&def)
                    .map(|s| types.concrete(s.ret, subst)),
                _ => declared.get(i - 1).map(|&p| param_ty(types, p, subst)),
            };
            from_sig.unwrap_or(ty)
        })
        .collect()
}

/// Every local's type: as declared, with what an untyped temporary holds
/// worked out from what is assigned to it.
fn local_types(driver: &Driver<'_>, body: &Body, def: DefId, subst: &Subst) -> Vec<CTy> {
    let types = driver.types;
    let sig = signature_types(types, body, def, subst);
    let mut tys: Vec<CTy> = body
        .locals
        .iter()
        .enumerate()
        .map(|(i, d)| match sig.get(i) {
            Some(t) => t.clone(),
            // MIR gives a drop flag no type: it is a `bool`.
            None if d.kind == LocalKind::DropFlag => CTy::Prim(Prim::Bool),
            None => types.concrete(d.ty, subst),
        })
        .collect();
    for _ in 0..INFER_PASSES {
        let mut changed = false;
        for block in &body.blocks {
            for statement in &block.statements {
                let StatementKind::Assign(place, rvalue) = &statement.kind else {
                    continue;
                };
                let l = place.local.index();
                if !place.projection.is_empty() || !has_unknown(&tys[l]) {
                    continue;
                }
                if let Some(t) = rvalue_ty(types, subst, &tys, rvalue)
                    && improves(&t, &tys[l])
                {
                    tys[l] = t;
                    changed = true;
                }
            }
            if let TerminatorKind::Call {
                callee, args, dest, ..
            } = &block.terminator.kind
            {
                let l = dest.local.index();
                if dest.projection.is_empty() && has_unknown(&tys[l]) {
                    let arg_tys: Vec<CTy> =
                        args.iter().map(|a| operand_ty(types, &tys, a)).collect();
                    if let Ok(r) = resolve(driver, callee, args, subst, &arg_tys, &tys[l])
                        && improves(&r.ret, &tys[l])
                    {
                        tys[l] = r.ret;
                        changed = true;
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }
    tys
}

/// True if `new` says more than `old`.
fn improves(new: &CTy, old: &CTy) -> bool {
    new != old && (*old == CTy::Unknown || !has_unknown(new))
}

/// True if part of `ty` isn't known.
fn has_unknown(ty: &CTy) -> bool {
    match ty {
        CTy::Unknown => true,
        CTy::Prim(_) | CTy::Named(_) | CTy::Dyn(_) => false,
        CTy::Tuple(items) => items.iter().any(has_unknown),
        CTy::Apply(_, args) => args.iter().any(|a| match a {
            super::cty::CArg::Ty(t) => has_unknown(t),
            _ => false,
        }),
        CTy::Ref { inner, .. } | CTy::Pointer { inner, .. } => has_unknown(inner),
        // A length that names a callee's `const` parameter isn't known
        // here until the call says which instance it is.
        CTy::Array { elem, len } => len.is_none() || has_unknown(elem),
        CTy::Slice(elem) => has_unknown(elem),
        CTy::Shape(_, fields) => fields.iter().any(|(_, t)| has_unknown(t)),
        CTy::Enum(variants) => variants
            .iter()
            .any(|(_, p)| p.as_ref().is_some_and(has_unknown)),
        CTy::Routine { params, ret, .. } => params.iter().any(has_unknown) || has_unknown(ret),
    }
}

/// The type of what `rvalue` computes, if it shows.
fn rvalue_ty(types: Types<'_>, subst: &Subst, tys: &[CTy], rvalue: &Rvalue) -> Option<CTy> {
    Some(match rvalue {
        Rvalue::Use(operand) | Rvalue::Unary(_, operand) => operand_ty(types, tys, operand),
        Rvalue::Ref { mutable, place, .. } => {
            let (inner, sized) = place_ty(types, tys, place);
            CTy::Ref {
                mutable: *mutable,
                inner: Box::new(inner),
                sized,
            }
        }
        Rvalue::Discriminant(_) => CTy::Prim(Prim::U64),
        Rvalue::Len(_) => CTy::Prim(Prim::Usize),
        Rvalue::Binary(op, a, b) => {
            if is_comparison(*op) {
                CTy::Prim(Prim::Bool)
            } else {
                match operand_ty(types, tys, a) {
                    CTy::Unknown => operand_ty(types, tys, b),
                    t => t,
                }
            }
        }
        Rvalue::Cast { ty, .. } | Rvalue::ToDyn { ty, .. } => types.concrete(*ty, subst),
        Rvalue::Aggregate(Aggregate::Tuple, operands) => {
            CTy::Tuple(operands.iter().map(|o| operand_ty(types, tys, o)).collect())
        }
        Rvalue::Aggregate(Aggregate::Record { ty, .. } | Aggregate::Variant { ty, .. }, _) => {
            types.concrete(*ty, subst)
        }
        Rvalue::Aggregate(Aggregate::Array, operands) => CTy::Array {
            elem: Box::new(
                operands
                    .iter()
                    .map(|o| operand_ty(types, tys, o))
                    .find(|t| !has_unknown(t))
                    .unwrap_or(CTy::Unknown),
            ),
            len: Some(operands.len() as u64),
        },
        Rvalue::Repeat(value, count) => {
            let len = match count {
                Operand::Constant(Constant::Lit { kind, text }) => {
                    literal(*kind, text, Scalar::U64)?
                }
                Operand::Constant(Constant::Param {
                    def,
                    index,
                    generic: false,
                }) => match subst.consts.get(&(*def, *index)) {
                    Some(&CArg::Value(v)) => v,
                    _ => return None,
                },
                _ => return None,
            };
            CTy::Array {
                elem: Box::new(operand_ty(types, tys, value)),
                len: Some(len),
            }
        }
        _ => return None,
    })
}

/// An operand's type; [`CTy::Unknown`] for a literal other than text.
pub(super) fn operand_ty(types: Types<'_>, tys: &[CTy], operand: &Operand) -> CTy {
    match operand {
        Operand::Copy(place) | Operand::Move(place) => place_ty(types, tys, place).0,
        Operand::Constant(Constant::Unit) => CTy::Tuple(Vec::new()),
        Operand::Constant(Constant::Text { utf16, .. }) => CTy::Ref {
            mutable: false,
            inner: Box::new(CTy::Prim(if *utf16 { Prim::Utf16 } else { Prim::Utf8 })),
            sized: false,
        },
        Operand::Constant(_) => CTy::Unknown,
    }
}

/// A place's type, and whether a reference to it is an address alone:
/// what a local holds lives in registers, so it has a size; what is
/// reached through a reference has the size that reference knows.
pub(super) fn place_ty(types: Types<'_>, tys: &[CTy], place: &Place) -> (CTy, bool) {
    let mut ty = tys[place.local.index()].clone();
    let mut sized = true;
    for step in &place.projection {
        (ty, sized) = match (step, ty) {
            (Projection::Deref, CTy::Ref { inner, sized, .. }) => (*inner, sized),
            // MIR's receiver adjustment `&*xs` views an array as a slice.
            (Projection::Deref, CTy::Array { elem, .. }) => (CTy::Slice(elem), false),
            (Projection::Field(name), t) => {
                (types.field(&t, *name).map_or(CTy::Unknown, |f| f.1), true)
            }
            (Projection::TupleField(i), t) => {
                (types.element(&t, *i).map_or(CTy::Unknown, |f| f.1), true)
            }
            (Projection::Downcast { index, .. }, t) => (
                types.payload(&t, *index).map_or(CTy::Unknown, |f| f.1),
                true,
            ),
            (Projection::Index(_), CTy::Array { elem, .. } | CTy::Slice(elem)) => (*elem, true),
            _ => (CTy::Unknown, true),
        };
    }
    (ty, sized)
}

fn is_comparison(op: BinaryOp) -> bool {
    matches!(
        op,
        BinaryOp::Eq | BinaryOp::Ne | BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge
    )
}

/// What `callee` runs for these types.
pub(super) fn resolve(
    driver: &Driver<'_>,
    callee: &Callee,
    operands: &[Operand],
    subst: &Subst,
    args: &[CTy],
    dest: &CTy,
) -> Result<Resolved, Unlowered> {
    let def = match callee {
        Callee::Routine(def) => *def,
        Callee::Operator { trait_name, method } => driver
            .index
            .operator(driver.types, trait_name, method)
            .ok_or(Unlowered::Callee("an operator's trait method"))?,
        Callee::Value(_) => return Err(Unlowered::Callee("a routine value")),
        Callee::Prop { .. } => return Err(Unlowered::Callee("a method of an object or view")),
        Callee::Init { .. } => return Err(Unlowered::Callee("an initializer")),
        Callee::Path(..) => return Err(Unlowered::Callee("a path not resolved yet")),
    };
    let mut consts = vec![None; operands.len()];
    for (arg, index) in const_positions(driver.types, def) {
        if let (Some(slot), Some(operand)) = (consts.get_mut(arg), operands.get(arg)) {
            *slot = const_argument(driver.types, subst, def, index, operand);
        }
    }
    driver.index.resolve(driver.types, def, args, dest, &consts)
}

/// The bits `operand` gives the `const` parameter `index` of `def`: what
/// checking evaluated it to, or the caller's own parameter.
fn const_argument(
    types: Types<'_>,
    subst: &Subst,
    def: DefId,
    index: u32,
    operand: &Operand,
) -> Option<u64> {
    match operand {
        Operand::Constant(Constant::ConstArg(file, expr)) => {
            let value = types.analysis.types.const_args.get(&(*file, *expr))?;
            let param = types.analysis.types.routines.get(&def)?;
            let &ParamSig::Const { ty, .. } = param.params.get(index as usize)? else {
                return None;
            };
            let CTy::Prim(p) = types.concrete(ty, subst) else {
                return None;
            };
            const_bits(value, Scalar::of(p)?)
        }
        Operand::Constant(Constant::Param {
            def,
            index,
            generic: false,
        }) => match subst.consts.get(&(*def, *index)) {
            Some(&CArg::Value(v)) => Some(v),
            _ => None,
        },
        _ => None,
    }
}

pub(super) struct BodyLowerer<'d, 'a> {
    pub(super) types: Types<'a>,
    pub(super) driver: &'d mut Driver<'a>,
    body: &'a Body,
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
    labels: Vec<Label>,
    /// The edges that close a loop, as (from, to) blocks.
    back_edges: HashSet<(u32, u32)>,
}

impl BodyLowerer<'_, '_> {
    fn block(&mut self, block: BlockId) -> Result<(), Failure> {
        self.asm.bind(self.labels[block.index()]);
        let data = self.body.block(block);
        for (i, statement) in data.statements.iter().enumerate() {
            self.asm.at(MirLocation {
                block: block.0,
                statement: to_u32(i),
            });
            self.scratch = 0;
            self.area_scratch = 0;
            self.statement(&statement.kind)
                .map_err(|what| (statement.span, what))?;
        }
        self.asm.at(MirLocation {
            block: block.0,
            statement: to_u32(data.statements.len()),
        });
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
    fn operand_scalars(&self, operand: &Operand) -> Option<Vec<Scalar>> {
        let ty = operand_ty(self.types, &self.tys, operand);
        if has_unknown(&ty) {
            return None;
        }
        self.types.layout(&ty).ok()
    }

    /// True if a value of type `ty` runs a destructor when dropped: it has
    /// a `Drop` impl, or something it holds does.
    fn needs_drop(&self, ty: &CTy, depth: u32) -> bool {
        if depth > MAX_DROP_DEPTH {
            return true;
        }
        let types = self.types;
        if self.driver.index.has_impl(types, "Drop", ty) {
            return true;
        }
        let inner = |t: &CTy| self.needs_drop(t, depth + 1);
        match ty {
            CTy::Array { elem, .. } => inner(elem),
            CTy::Tuple(items) => items.iter().any(inner),
            CTy::Prim(_) | CTy::Ref { .. } => false,
            _ => match types.expand(ty) {
                Some(CTy::Shape(_, fields)) => fields.iter().any(|(_, t)| inner(t)),
                Some(CTy::Enum(variants)) => {
                    variants.iter().any(|(_, p)| p.as_ref().is_some_and(inner))
                }
                _ => false,
            },
        }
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
            Rvalue::Repeat(..) => Err(Unlowered::Rvalue("an array")),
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
            Rvalue::Alloc(..) => Err(Unlowered::Rvalue("a `gc` or `rc` value")),
            Rvalue::GetProp { .. } | Rvalue::DeleteProp { .. } => {
                Err(Unlowered::Rvalue("a property of an object or view"))
            }
            Rvalue::Closure { .. } => Err(Unlowered::Rvalue("a closure")),
            Rvalue::Specialize(_) => Err(Unlowered::Rvalue("a specialization")),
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
                    return Err(Unlowered::Rvalue("a record with a bare `..`"));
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
            Aggregate::Array => return Err(Unlowered::Rvalue("an array")),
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
                    vec![Scalar::of(Prim::I64).unwrap_or(Scalar::I64)]
                } else {
                    dest.scalars.clone()
                }
            });
        let [scalar] = like.as_slice() else {
            return Err(Unlowered::Rvalue("an operator on a compound value"));
        };
        let scalar = *scalar;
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
        let (op, swap) = binary_op(op, scalar).ok_or(Unlowered::Rvalue("this operator"))?;
        let (x, y) = if swap { (b, a) } else { (a, b) };
        self.asm
            .emit(op, &[Arg::Reg(dst), Arg::Reg(x), Arg::Reg(y)]);
        Ok(())
    }

    fn unary(&mut self, dest: &Regs, op: UnaryOp, operand: &Operand) -> Result<(), Unlowered> {
        let a = self.operand(operand, &dest.scalars)?;
        let scalar = a
            .scalar()
            .ok_or(Unlowered::Rvalue("an operator on a compound value"))?;
        let op = unary_op(op, scalar).ok_or(Unlowered::Rvalue("this operator"))?;
        self.asm
            .emit(op, &[Arg::Reg(dest.first), Arg::Reg(a.first)]);
        Ok(())
    }

    fn cast(&mut self, dest: &Regs, operand: &Operand) -> Result<(), Unlowered> {
        let to = dest.scalar().ok_or(Unlowered::Cast)?;
        let from_scalars = self
            .operand_scalars(operand)
            .unwrap_or_else(|| dest.scalars.clone());
        let a = self.operand(operand, &from_scalars)?;
        let from = a.scalar().ok_or(Unlowered::Cast)?;
        let (src, dst) = (a.first, dest.first);
        let emit = |asm: &mut Assembler, op: Op, x: u32, y: u32| {
            asm.emit(op, &[Arg::Reg(x), Arg::Reg(y)]);
        };
        match (from.float(), to.float()) {
            (false, false) => match wrap_op(to) {
                Some(op) => emit(&mut self.asm, op, dst, src),
                None => self.copy(dst, src, 1),
            },
            (false, true) => {
                let op = match (from.signed(), to) {
                    (true, Scalar::F32) => Op::ConvI64F32,
                    (false, Scalar::F32) => Op::ConvU64F32,
                    (true, _) => Op::ConvI64F64,
                    (false, _) => Op::ConvU64F64,
                };
                emit(&mut self.asm, op, dst, src);
            }
            (true, true) => match (from, to) {
                (Scalar::F32, Scalar::F64) => emit(&mut self.asm, Op::ConvF32F64, dst, src),
                (Scalar::F64, Scalar::F32) => emit(&mut self.asm, Op::ConvF64F32, dst, src),
                _ => self.copy(dst, src, 1),
            },
            (true, false) => {
                let op = f64_to_int(to).ok_or(Unlowered::Cast)?;
                if from == Scalar::F32 {
                    emit(&mut self.asm, Op::ConvF32F64, dst, src);
                    emit(&mut self.asm, op, dst, dst);
                } else {
                    emit(&mut self.asm, op, dst, src);
                }
            }
        }
        Ok(())
    }

    // ---- Branches ----

    fn terminator(&mut self, block: BlockId, kind: &TerminatorKind) -> Result<(), Unlowered> {
        match kind {
            TerminatorKind::Goto(target) => {
                self.goto(block, *target);
                Ok(())
            }
            TerminatorKind::Drop { place, target } => {
                // A value with a destructor isn't lowered yet; the others
                // need nothing.
                let ty = place_ty(self.types, &self.tys, place).0;
                if self.needs_drop(&ty, 0) {
                    return Err(Unlowered::Rvalue("a value with a destructor"));
                }
                self.goto(block, *target);
                Ok(())
            }
            TerminatorKind::Return => {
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

    /// Goes on to `target`: nothing if it is next, `br.loop` if the edge
    /// closes a loop, `br` otherwise.
    fn goto(&mut self, from: BlockId, target: BlockId) {
        if target.0 == from.0 + 1 {
            return;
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
            .unwrap_or_else(|| vec![Scalar::I64]);
        let value = self.operand(discr, &like)?;
        let scalar = value
            .scalar()
            .ok_or(Unlowered::Rvalue("a `match` on a compound value"))?;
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
fn back_edges(body: &Body) -> HashSet<(u32, u32)> {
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
        let successors = body.block(block).terminator.kind.successors();
        match successors.get(*next) {
            Some(&to) => {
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
