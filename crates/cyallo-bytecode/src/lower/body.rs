//! Lowering one instance's body, block by block.

use std::collections::HashSet;

use cyallo_air::DefId;
use cyallo_air::prim::Prim;
use cyallo_hir::hir::{BinaryOp, CastKind, UnaryOp};
use cyallo_lexer::Span;
use cyallo_mir::mir::{
    Aggregate, BlockId, Body, Callee, Constant, LocalKind, Operand, Place, Projection, Rvalue,
    StatementKind, TerminatorKind,
};

use super::cty::{CTy, Subst, Types};
use super::instance::{Builtin, Resolved, Target, param_ty, signature_params};
use super::layout::{Scalar, TAG};
use super::ops::{binary_op, f64_to_int, literal, to_u32, unary_op, wrap_op};
use super::{Driver, Instance, Unlowered};
use crate::encode::{Arg, Assembler, Label};
use crate::module::{Function, LocalRegs, MirLocation, TrapCode};
use crate::op::Op;

/// Why a body doesn't lower, and where.
pub(super) type Failure = (Span, Unlowered);

/// How many times the types of untyped locals are worked out again from
/// what is assigned to them.
const INFER_PASSES: usize = 8;

/// Lowers one instance.
pub(super) fn lower_instance(
    driver: &mut Driver<'_>,
    instance: &Instance,
) -> Result<Function, Failure> {
    let mir = driver.mir;
    let body = &mir.bodies[instance.body];
    let tys = local_types(driver, body, instance.def, &instance.subst);
    let types = driver.types;
    let mut locals = Vec::with_capacity(body.locals.len());
    let mut next = 0u32;
    for (i, (decl, ty)) in body.locals.iter().zip(&tys).enumerate() {
        let layout = types
            .layout(ty)
            .map_err(|t| (decl.span, Unlowered::Type(t)))?;
        locals.push(LocalRegs {
            local: to_u32(i),
            first: next,
            count: to_u32(layout.len()),
        });
        next += to_u32(layout.len());
    }
    let returns = locals[0].count;
    let params = locals[1..=body.arg_count as usize]
        .iter()
        .map(|l| l.count)
        .sum();
    let mut lowerer = BodyLowerer {
        types,
        driver,
        body,
        tys,
        asm: Assembler::new(),
        locals,
        region: next,
        region_size: 0,
        scratch: 0,
        labels: Vec::new(),
        back_edges: back_edges(body),
    };
    lowerer.labels = body.block_ids().map(|_| lowerer.asm.label()).collect();
    for block in body.block_ids() {
        lowerer.block(block)?;
    }
    let code = lowerer
        .asm
        .finish()
        .map_err(|e| (body.span, Unlowered::Encode(e)))?;
    Ok(Function {
        name: instance.name.clone(),
        code: code.bytes.into_boxed_slice(),
        registers: lowerer.region + lowerer.region_size,
        returns,
        params,
        constants: code.constants.into_boxed_slice(),
        tables: code.tables.into_boxed_slice(),
        feedback_slots: 0,
        locations: code.locations.into_boxed_slice(),
        locals: lowerer.locals.into_boxed_slice(),
        stack_maps: Box::new([]),
    })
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
                    if let Ok(r) = resolve(driver, callee, &arg_tys, &tys[l])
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
        CTy::Prim(_) | CTy::Named(_) => false,
        CTy::Tuple(items) => items.iter().any(has_unknown),
        CTy::Apply(_, args) => args.iter().any(|a| match a {
            super::cty::CArg::Ty(t) => has_unknown(t),
            _ => false,
        }),
        CTy::Ref { inner, .. } | CTy::Pointer { inner, .. } => has_unknown(inner),
        CTy::Array { elem, .. } | CTy::Slice(elem) => has_unknown(elem),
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
        Rvalue::Ref { mutable, place } => {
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
        Rvalue::Cast { ty, .. } => types.concrete(*ty, subst),
        Rvalue::Aggregate(Aggregate::Tuple, operands) => {
            CTy::Tuple(operands.iter().map(|o| operand_ty(types, tys, o)).collect())
        }
        Rvalue::Aggregate(Aggregate::Record { ty, .. } | Aggregate::Variant { ty, .. }, _) => {
            types.concrete(*ty, subst)
        }
        _ => return None,
    })
}

/// An operand's type; [`CTy::Unknown`] for a literal.
fn operand_ty(types: Types<'_>, tys: &[CTy], operand: &Operand) -> CTy {
    match operand {
        Operand::Copy(place) | Operand::Move(place) => place_ty(types, tys, place).0,
        Operand::Constant(Constant::Unit) => CTy::Tuple(Vec::new()),
        Operand::Constant(_) => CTy::Unknown,
    }
}

/// A place's type, and whether a reference to it is an address alone:
/// what a local holds lives in registers, so it has a size; what is
/// reached through a reference has the size that reference knows.
fn place_ty(types: Types<'_>, tys: &[CTy], place: &Place) -> (CTy, bool) {
    let mut ty = tys[place.local.index()].clone();
    let mut sized = true;
    for step in &place.projection {
        (ty, sized) = match (step, ty) {
            (Projection::Deref, CTy::Ref { inner, sized, .. }) => (*inner, sized),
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
fn resolve(
    driver: &Driver<'_>,
    callee: &Callee,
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
    driver.index.resolve(driver.types, def, args, dest)
}

/// Where a place is: in registers of the frame, or behind an address held
/// in a register.
#[derive(Clone, Copy, Debug)]
enum Loc {
    Regs(u32),
    Mem { ptr: u32, offset: i64 },
}

impl Loc {
    fn offset(self, by: usize) -> Self {
        match self {
            Self::Regs(r) => Self::Regs(r + to_u32(by)),
            Self::Mem { ptr, offset } => Self::Mem {
                ptr,
                offset: offset + i64::from(to_u32(by)),
            },
        }
    }
}

/// A place: where it is, its type, and what each of its registers holds.
#[derive(Clone, Debug)]
struct At {
    loc: Loc,
    scalars: Vec<Scalar>,
}

/// Registers of the frame and what each holds.
#[derive(Clone, Debug)]
struct Regs {
    first: u32,
    scalars: Vec<Scalar>,
}

impl Regs {
    /// The single scalar of a one-register value.
    fn scalar(&self) -> Option<Scalar> {
        match self.scalars.as_slice() {
            [s] => Some(*s),
            _ => None,
        }
    }
}

struct BodyLowerer<'d, 'a> {
    types: Types<'a>,
    driver: &'d mut Driver<'a>,
    body: &'a Body,
    /// Each local's type.
    tys: Vec<CTy>,
    asm: Assembler,
    /// Where each local lives.
    locals: Vec<LocalRegs>,
    /// The first register of the scratch and call region.
    region: u32,
    /// How many registers the region needs, at most.
    region_size: u32,
    /// Scratch registers in use in the current statement.
    scratch: u32,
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
            self.statement(&statement.kind)
                .map_err(|what| (statement.span, what))?;
        }
        self.asm.at(MirLocation {
            block: block.0,
            statement: to_u32(data.statements.len()),
        });
        self.scratch = 0;
        self.terminator(block, &data.terminator.kind)
            .map_err(|what| (data.terminator.span, what))
    }

    fn statement(&mut self, kind: &StatementKind) -> Result<(), Unlowered> {
        match kind {
            StatementKind::StorageLive(_) | StatementKind::StorageDead(_) => Ok(()),
            StatementKind::SetProp { .. } => Err(Unlowered::SetProp),
            StatementKind::Assign(place, rvalue) => {
                let ty = place_ty(self.types, &self.tys, place).0;
                let at = self.place(place)?;
                let dest = self.target(&at);
                self.rvalue(&dest, &ty, rvalue)?;
                self.commit(&at, &dest);
                Ok(())
            }
        }
    }

    // ---- Places and operands ----

    /// Takes `count` scratch registers.
    fn scratch(&mut self, count: usize) -> u32 {
        let first = self.region + self.scratch;
        self.scratch += to_u32(count);
        self.region_size = self.region_size.max(self.scratch);
        first
    }

    /// Where a place is. Going through a reference held behind another
    /// loads that reference's address into a scratch register.
    fn place(&mut self, place: &Place) -> Result<At, Unlowered> {
        let types = self.types;
        let mut loc = Loc::Regs(self.locals[place.local.index()].first);
        let mut ty = self.tys[place.local.index()].clone();
        for step in &place.projection {
            let (next_loc, next_ty) = match step {
                Projection::Field(name) => {
                    let (offset, t) = types.field(&ty, *name).map_err(Unlowered::Type)?;
                    (loc.offset(offset), t)
                }
                Projection::TupleField(i) => {
                    let (offset, t) = types.element(&ty, *i).map_err(Unlowered::Type)?;
                    (loc.offset(offset), t)
                }
                Projection::Downcast { index, .. } => {
                    let (offset, t) = types.payload(&ty, *index).map_err(Unlowered::Type)?;
                    (loc.offset(offset), t)
                }
                Projection::Deref => {
                    let CTy::Ref {
                        inner, sized: true, ..
                    } = ty
                    else {
                        return Err(Unlowered::Place);
                    };
                    let ptr = match loc {
                        Loc::Regs(r) => r,
                        Loc::Mem { ptr, offset } => {
                            let s = self.scratch(1);
                            self.asm
                                .emit(Op::Load, &[Arg::Reg(s), Arg::Reg(ptr), Arg::Imm(offset)]);
                            s
                        }
                    };
                    (Loc::Mem { ptr, offset: 0 }, *inner)
                }
                Projection::Index(_) => return Err(Unlowered::Place),
            };
            loc = next_loc;
            ty = next_ty;
        }
        let scalars = types.layout(&ty).map_err(Unlowered::Type)?;
        Ok(At { loc, scalars })
    }

    /// The registers a place's value is in: its own, or scratch registers
    /// loaded through its address.
    fn read(&mut self, at: &At) -> Regs {
        match at.loc {
            Loc::Regs(first) => Regs {
                first,
                scalars: at.scalars.clone(),
            },
            Loc::Mem { ptr, offset } => {
                let first = self.scratch(at.scalars.len());
                for i in 0..at.scalars.len() {
                    self.asm.emit(
                        Op::Load,
                        &[
                            Arg::Reg(first + to_u32(i)),
                            Arg::Reg(ptr),
                            Arg::Imm(offset + i64::from(to_u32(i))),
                        ],
                    );
                }
                Regs {
                    first,
                    scalars: at.scalars.clone(),
                }
            }
        }
    }

    /// The registers to compute a value for a place in: its own, or
    /// scratch registers [`Self::commit`] stores through its address.
    fn target(&mut self, at: &At) -> Regs {
        let first = match at.loc {
            Loc::Regs(first) => first,
            Loc::Mem { .. } => self.scratch(at.scalars.len()),
        };
        Regs {
            first,
            scalars: at.scalars.clone(),
        }
    }

    /// Stores what was computed in `regs` to a place behind an address.
    fn commit(&mut self, at: &At, regs: &Regs) {
        if let Loc::Mem { ptr, offset } = at.loc {
            for i in 0..at.scalars.len() {
                self.asm.emit(
                    Op::Store,
                    &[
                        Arg::Reg(ptr),
                        Arg::Imm(offset + i64::from(to_u32(i))),
                        Arg::Reg(regs.first + to_u32(i)),
                    ],
                );
            }
        }
    }

    /// The registers an operand is in, loading a constant into scratch
    /// registers as `like` lays out.
    fn operand(&mut self, operand: &Operand, like: &[Scalar]) -> Result<Regs, Unlowered> {
        match operand {
            Operand::Copy(place) | Operand::Move(place) => {
                let at = self.place(place)?;
                Ok(self.read(&at))
            }
            Operand::Constant(constant) => {
                let first = self.scratch(like.len());
                let regs = Regs {
                    first,
                    scalars: like.to_vec(),
                };
                self.constant(constant, &regs)?;
                Ok(regs)
            }
        }
    }

    /// What an operand's registers hold, if its type shows it.
    fn operand_scalars(&self, operand: &Operand) -> Option<Vec<Scalar>> {
        let ty = operand_ty(self.types, &self.tys, operand);
        if has_unknown(&ty) {
            return None;
        }
        self.types.layout(&ty).ok()
    }

    /// Writes a constant into `dest`.
    fn constant(&mut self, constant: &Constant, dest: &Regs) -> Result<(), Unlowered> {
        match constant {
            Constant::Unit => Ok(()),
            Constant::Lit { kind, text } => {
                let Some(scalar) = dest.scalar() else {
                    return Err(Unlowered::Rvalue("a literal of a compound type"));
                };
                let bits = literal(*kind, text, scalar).ok_or(Unlowered::Rvalue("a literal"))?;
                self.asm.load(dest.first, bits);
                Ok(())
            }
            Constant::Const(_) => Err(Unlowered::Const),
            Constant::Routine(_) => Err(Unlowered::Rvalue("a routine value")),
            Constant::Param { .. } => Err(Unlowered::Rvalue("a value parameter")),
            Constant::Type(_) => Err(Unlowered::Rvalue("a type value")),
            Constant::Variant { .. } => Err(Unlowered::Rvalue("a variant's constructor")),
            Constant::Error => Err(Unlowered::Rvalue("an expression with an error")),
        }
    }

    /// `dest = operand`.
    fn assign(&mut self, dest: &Regs, operand: &Operand) -> Result<(), Unlowered> {
        if let Operand::Constant(constant) = operand {
            return self.constant(constant, dest);
        }
        let src = self.operand(operand, &dest.scalars)?;
        self.copy(
            dest.first,
            src.first,
            dest.scalars.len().min(src.scalars.len()),
        );
        Ok(())
    }

    /// Copies `count` registers.
    fn copy(&mut self, dst: u32, src: u32, count: usize) {
        if dst == src {
            return;
        }
        for i in 0..to_u32(count) {
            self.asm
                .emit(Op::Mov, &[Arg::Reg(dst + i), Arg::Reg(src + i)]);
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
            Rvalue::Cast { .. } => Err(Unlowered::Rvalue("an `as?` conversion")),
            Rvalue::Aggregate(kind, operands) => self.aggregate(dest, ty, kind, operands),
            Rvalue::Ref { place, .. } => self.address(dest, place),
            Rvalue::Discriminant(place) => {
                // The tag is an enum's first register.
                let at = self.place(place)?;
                let tag = At {
                    loc: at.loc,
                    scalars: vec![TAG],
                };
                let regs = self.read(&tag);
                self.copy(dest.first, regs.first, 1);
                Ok(())
            }
            Rvalue::Repeat(..) => Err(Unlowered::Rvalue("an array")),
            Rvalue::Len(_) => Err(Unlowered::Rvalue("an array's length")),
            Rvalue::Alloc(..) => Err(Unlowered::Rvalue("a `gc` or `rc` value")),
            Rvalue::GetProp { .. } | Rvalue::DeleteProp { .. } => {
                Err(Unlowered::Rvalue("a property of an object or view"))
            }
            Rvalue::Closure { .. } => Err(Unlowered::Rvalue("a closure")),
            Rvalue::Specialize(_) => Err(Unlowered::Rvalue("a specialization")),
        }
    }

    /// `&place`: the address of the register it starts at.
    fn address(&mut self, dest: &Regs, place: &Place) -> Result<(), Unlowered> {
        let at = self.place(place)?;
        match at.loc {
            Loc::Regs(r) => {
                self.asm
                    .emit(Op::Addr, &[Arg::Reg(dest.first), Arg::Reg(r)]);
            }
            Loc::Mem { ptr, offset: 0 } => self.copy(dest.first, ptr, 1),
            Loc::Mem { ptr, offset } => {
                let by = self.scratch(1);
                self.asm.load(by, offset as u64);
                self.asm.emit(
                    Op::AddU64,
                    &[Arg::Reg(dest.first), Arg::Reg(ptr), Arg::Reg(by)],
                );
            }
        }
        Ok(())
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
    fn emit_binary(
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
                    (true, Scalar::F32) => Op::SToF32,
                    (false, Scalar::F32) => Op::UToF32,
                    (true, _) => Op::SToF64,
                    (false, _) => Op::UToF64,
                };
                emit(&mut self.asm, op, dst, src);
            }
            (true, true) => match (from, to) {
                (Scalar::F32, Scalar::F64) => emit(&mut self.asm, Op::F32ToF64, dst, src),
                (Scalar::F64, Scalar::F32) => emit(&mut self.asm, Op::F64ToF32, dst, src),
                _ => self.copy(dst, src, 1),
            },
            (true, false) => {
                let op = f64_to_int(to).ok_or(Unlowered::Cast)?;
                if from == Scalar::F32 {
                    emit(&mut self.asm, Op::F32ToF64, dst, src);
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
                if self.driver.index.has_impl(self.types, "Drop", &ty) {
                    return Err(Unlowered::Rvalue("a value with a destructor"));
                }
                self.goto(block, *target);
                Ok(())
            }
            TerminatorKind::Return => {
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
            // One `br.true`: to where `true` goes, then on to where `false`
            // goes.
            let to = |value: u128| {
                targets
                    .iter()
                    .find(|&&(case, _)| case == value)
                    .map_or(otherwise, |&(_, t)| t)
            };
            let (yes, no) = (to(1), to(0));
            self.asm.emit(
                Op::BrTrue,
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

    // ---- Calls ----

    fn call(&mut self, callee: &Callee, args: &[Operand], dest: &Place) -> Result<(), Unlowered> {
        let types = self.types;
        let arg_tys: Vec<CTy> = args
            .iter()
            .map(|a| operand_ty(types, &self.tys, a))
            .collect();
        let dest_ty = place_ty(types, &self.tys, dest).0;
        let resolved = resolve(self.driver, callee, &arg_tys, &dest_ty)?;
        match resolved.target {
            Target::Body { def, subst } => self.call_body(def, subst, args, dest),
            Target::Builtin(builtin) => {
                let self_ty = resolved.self_ty.unwrap_or(CTy::Unknown);
                self.builtin(builtin, &self_ty, &resolved.ret, args, dest)
            }
        }
    }

    /// A call of an instance: its arguments into the window that starts
    /// the region, `br.call`, then its results to `dest`.
    fn call_body(
        &mut self,
        def: DefId,
        subst: Subst,
        args: &[Operand],
        dest: &Place,
    ) -> Result<(), Unlowered> {
        let types = self.types;
        let callee_body = &self.driver.mir.bodies[*self
            .driver
            .index
            .body_of
            .get(&def)
            .ok_or_else(|| Unlowered::NoBody(types.name(def)))?];
        let signature = signature_types(types, callee_body, def, &subst);
        let mut layouts = Vec::with_capacity(signature.len());
        for ty in &signature {
            layouts.push(types.layout(ty).map_err(Unlowered::Type)?);
        }
        let function = self.driver.request(def, subst)?;
        let returns = to_u32(layouts[0].len());
        let params: u32 = layouts[1..].iter().map(|l| to_u32(l.len())).sum();
        let window = self.region;
        self.region_size = self.region_size.max(returns + params);
        self.scratch = returns + params;
        let mut at = window + returns;
        for (arg, layout) in args.iter().zip(&layouts[1..]) {
            let regs = Regs {
                first: at,
                scalars: layout.clone(),
            };
            self.assign(&regs, arg)?;
            at += to_u32(layout.len());
        }
        self.asm
            .emit(Op::BrCall, &[Arg::Func(function), Arg::Reg(window)]);
        // The window's registers above the results are free again.
        self.scratch = returns;
        let at = self.place(dest)?;
        let result = Regs {
            first: window,
            scalars: layouts[0].clone(),
        };
        match at.loc {
            Loc::Regs(first) => self.copy(first, window, at.scalars.len().min(returns as usize)),
            Loc::Mem { .. } => self.commit(&at, &result),
        }
        Ok(())
    }

    /// A built-in rule on a primitive, as instructions.
    fn builtin(
        &mut self,
        builtin: Builtin,
        self_ty: &CTy,
        ret: &CTy,
        args: &[Operand],
        dest: &Place,
    ) -> Result<(), Unlowered> {
        let CTy::Prim(p) = self_ty else {
            return Err(Unlowered::Callee("a built-in rule on a compound value"));
        };
        let scalar = Scalar::of(*p).ok_or(Unlowered::Callee("a built-in rule on this type"))?;
        let one = [scalar];
        let word = [Scalar::Word];
        let at = self.place(dest)?;
        let out = self.target(&at);
        match builtin {
            Builtin::Compare(op) | Builtin::Arith(op) => {
                let by_ref = matches!(builtin, Builtin::Compare(_));
                let a = self.value(&args[0], scalar, by_ref)?;
                let b = self.value(&args[1], scalar, by_ref)?;
                self.emit_binary(out.first, op, scalar, a, b)?;
            }
            Builtin::Cmp => {
                let a = self.value(&args[0], scalar, true)?;
                let b = self.value(&args[1], scalar, true)?;
                let (less, equal, greater) = self.ordering(ret)?;
                // `equal + (b < a) - (a < b)`, with the variants in order.
                if (less + 1, equal + 1) != (equal, greater) {
                    return Err(Unlowered::Callee("`cmp` with `Ordering` in another order"));
                }
                let lt = self.scratch(1);
                let gt = self.scratch(1);
                self.emit_binary(lt, BinaryOp::Lt, scalar, a, b)?;
                self.emit_binary(gt, BinaryOp::Lt, scalar, b, a)?;
                self.asm.load(out.first, u64::from(equal));
                let tag = Scalar::of(Prim::U64).unwrap_or(TAG);
                self.emit_binary(out.first, BinaryOp::Add, tag, out.first, gt)?;
                self.emit_binary(out.first, BinaryOp::Sub, tag, out.first, lt)?;
            }
            Builtin::Assign(op) => {
                let ptr = self.operand(&args[0], &word)?.first;
                let b = self.operand(&args[1], &one)?.first;
                let v = self.scratch(1);
                self.asm
                    .emit(Op::Load, &[Arg::Reg(v), Arg::Reg(ptr), Arg::Imm(0)]);
                self.emit_binary(v, op, scalar, v, b)?;
                self.asm
                    .emit(Op::Store, &[Arg::Reg(ptr), Arg::Imm(0), Arg::Reg(v)]);
            }
            Builtin::Unary(op) => {
                let a = self.operand(&args[0], &one)?.first;
                let op = unary_op(op, scalar).ok_or(Unlowered::Rvalue("this operator"))?;
                self.asm.emit(op, &[Arg::Reg(out.first), Arg::Reg(a)]);
            }
            Builtin::Forward => {
                let ptr = self.operand(&args[0], &word)?.first;
                let v = self.scratch(1);
                let step = self.scratch(1);
                self.asm
                    .emit(Op::Load, &[Arg::Reg(v), Arg::Reg(ptr), Arg::Imm(0)]);
                self.copy(out.first, v, 1);
                self.asm.load(step, 1);
                self.emit_binary(v, BinaryOp::Add, scalar, v, step)?;
                self.asm
                    .emit(Op::Store, &[Arg::Reg(ptr), Arg::Imm(0), Arg::Reg(v)]);
            }
        }
        self.commit(&at, &out);
        Ok(())
    }

    /// The register holding an operand's scalar: the operand itself, or,
    /// `by_ref`, what the reference it holds points to.
    fn value(&mut self, operand: &Operand, scalar: Scalar, by_ref: bool) -> Result<u32, Unlowered> {
        if !by_ref {
            return Ok(self.operand(operand, &[scalar])?.first);
        }
        let ptr = self.operand(operand, &[Scalar::Word])?.first;
        let v = self.scratch(1);
        self.asm
            .emit(Op::Load, &[Arg::Reg(v), Arg::Reg(ptr), Arg::Imm(0)]);
        Ok(v)
    }

    /// The positions of `Ordering`'s `Less`, `Equal` and `Greater`.
    fn ordering(&self, ret: &CTy) -> Result<(u32, u32, u32), Unlowered> {
        let types = self.types;
        let missing = Unlowered::Callee("`cmp` without an `Ordering`");
        let Some(CTy::Enum(variants)) = types.expand(ret) else {
            return Err(missing);
        };
        let position = |name: &str| {
            let symbol = types.program.intern(name)?;
            variants.iter().position(|(n, _)| *n == symbol).map(to_u32)
        };
        match (position("Less"), position("Equal"), position("Greater")) {
            (Some(l), Some(e), Some(g)) => Ok((l, e, g)),
            _ => Err(missing),
        }
    }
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
