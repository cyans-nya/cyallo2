//! Calls: of an instance, through the window that starts the scratch
//! region, and of a built-in rule on a primitive, as instructions.
//!
//! A result or argument with registers passes in them. One that lives
//! only in memory, as an array, passes by address: the caller copies an
//! argument into its frame area's scratch and passes where the copy is,
//! which the callee then owns; and for a result, the caller passes where
//! the callee is to write it.

use cyallo_air::DefId;
use cyallo_air::int_range::IntRange;
use cyallo_air::prim::Prim;
use cyallo_air::types::TyId;
use cyallo_hir::LangDecl;
use cyallo_hir::hir::BinaryOp;
use cyallo_mir::MirAlloc;
use cyallo_mir::mir::{Callee, Constant, Operand, Place};

use super::Unlowered;
use super::body::{BodyLowerer, operand_ty, place_ty, resolve, signature_types, trait_path_member};
use super::cty::{CArg, CTy, Subst};
use super::instance::{Builtin, Native, Target, const_positions};
use super::layout::{FAT_REF, Mem, Scalar, Scalars};
use super::ops::{emit_negated_in_range, emit_ranged, range_values, to_u32, unary_op};
use super::place::{Loc, Regs, imm};
use super::stub::native_signature;
use super::unlowered::{Built, CallKind};
use crate::encode::Arg;
use crate::op::Op;

/// The bytes of a word.
const WORD_BYTES: u64 = size_of::<u64>() as u64;

/// How a result or argument passes.
pub(super) enum Pass {
    /// In registers holding these.
    Regs(Scalars),
    /// By address, in one register.
    Address,
}

impl Pass {
    /// How many registers it takes.
    fn width(&self) -> u32 {
        match self {
            Self::Regs(scalars) => to_u32(scalars.len()),
            Self::Address => 1,
        }
    }
}

impl<A: MirAlloc> BodyLowerer<'_, '_, A> {
    pub(super) fn call(
        &mut self,
        callee: &Callee<A>,
        args: &[Operand<A>],
        dest: &Place<A>,
        generics: &[TyId],
    ) -> Result<(), Unlowered> {
        // A routine value: through its vtable.
        if let Callee::Value(value) = callee {
            return self.call_value(value, args, dest);
        }
        let types = self.types;
        let arg_tys: Vec<CTy> = args
            .iter()
            .map(|a| operand_ty(types, &self.tys, a))
            .collect();
        let dest_ty = place_ty(types, &self.tys, dest).0;
        // A trait's method on a trait object: through its vtable.
        let named = match *callee {
            Callee::Routine(def) => Some(def),
            Callee::Path(file, expr) => trait_path_member(types, (file, expr)),
            _ => None,
        };
        if let Some(def) = named
            && self.driver.index.trait_of(def).is_some()
            && let Some(CTy::Ref { inner, .. }) = arg_tys.first()
            && let CTy::Dyn(traits) = &**inner
        {
            let traits = traits.clone();
            return self.call_dyn(def, &traits, args, (&arg_tys, &dest_ty), dest);
        }
        let types_of = (&arg_tys[..], &dest_ty, generics);
        let resolved = resolve(self.driver, callee, args, &self.subst, types_of)?;
        match resolved.target {
            Target::Body { def, subst } => {
                if self.try_inline(def, &subst, args, dest)? {
                    return Ok(());
                }
                self.call_body(def, *subst, args, dest)
            }
            Target::Builtin(builtin) => {
                let self_ty = resolved.self_ty.unwrap_or(CTy::Unknown);
                self.builtin(builtin, &self_ty, &resolved.ret, args, dest)?;
                self.shadow_moves(args, Some(dest))
            }
            Target::Native(native) => {
                let self_ty = resolved.self_ty.unwrap_or(CTy::Unknown);
                self.native(native, &self_ty, args, dest)?;
                self.shadow_moves(args, Some(dest))
            }
        }
    }

    /// A trait's method `member` called on a trait object with the traits
    /// `traits`: `br.call.dyn` through its vtable, with the object's
    /// address as the receiver, which every `impl`'s method takes as
    /// `&Self` or `&mut Self`.
    fn call_dyn(
        &mut self,
        member: DefId,
        traits: &[DefId],
        args: &[Operand<A>],
        (arg_tys, dest_ty): (&[CTy], &CTy),
        dest: &Place<A>,
    ) -> Result<(), Unlowered> {
        let types = self.types;
        let slot = super::vtable::slots(types, traits)
            .iter()
            .position(|&m| m == member)
            .ok_or(Unlowered::Callee(CallKind::MissingDynMethod))?;
        self.call_vtable(
            &args[0],
            (i64::from(to_u32(slot)), &args[1..]),
            (&arg_tys[1..], dest_ty),
            dest,
            false,
        )
    }

    /// A call of slot `slot` of the vtable of `object`, a reference to a
    /// trait object or a routine value, with its address first: `br.call.dyn`.
    /// With `consumed`, the call takes the routine value, whose block is
    /// freed after it.
    pub(super) fn call_vtable(
        &mut self,
        object: &Operand<A>,
        (slot, args): (i64, &[Operand<A>]),
        (arg_tys, dest_ty): (&[CTy], &CTy),
        dest: &Place<A>,
        consumed: bool,
    ) -> Result<(), Unlowered> {
        let types = self.types;
        let mut passes = Vec::with_capacity(args.len() + 1);
        for ty in std::iter::once(dest_ty).chain(arg_tys) {
            passes.push(match types.layout(ty) {
                Ok(scalars) => Pass::Regs(scalars),
                Err(unlaid) => {
                    types.mem(ty).map_err(|_| Unlowered::Type(unlaid))?;
                    Pass::Address
                }
            });
        }
        let returns = passes[0].width();
        let params: u32 = 1 + passes[1..].iter().map(Pass::width).sum::<u32>();
        let window = self.region;
        self.region_size = self.region_size.max(returns + params);
        self.scratch = returns + params;
        self.call_area.clear();
        let object_regs = self.operand(object, &FAT_REF)?;
        let vtable = self.scratch(1);
        self.copy(vtable, object_regs.first + 1, 1);
        self.copy(window + returns, object_regs.first, 1);
        // The block's address, kept in the frame's area for after the
        // call, when the registers above the window are the callee's.
        let kept = if consumed {
            let slot = self.area_slot(Mem {
                size: WORD_BYTES,
                align: WORD_BYTES,
            });
            let at = self.scratch(1);
            self.asm
                .emit(Op::AddrFrame, &[Arg::Reg(at), Arg::Imm(slot)]);
            self.asm.emit(
                Op::MemStoreI64,
                &[Arg::Reg(at), Arg::Imm(0), Arg::Reg(object_regs.first)],
            );
            Some(slot)
        } else {
            None
        };
        let mut at = window + returns + 1;
        for ((arg, pass), ty) in args.iter().zip(&passes[1..]).zip(arg_tys) {
            match pass {
                Pass::Regs(scalars) => {
                    let regs = Regs {
                        first: at,
                        scalars: scalars.clone(),
                    };
                    self.assign(&regs, arg)?;
                }
                Pass::Address => self.pass_copy(at, arg, ty)?,
            }
            at += pass.width();
        }
        if let Pass::Address = passes[0] {
            let Loc::Mem { ptr, offset } = self.place(dest)?.loc else {
                return Err(Unlowered::Place);
            };
            self.set_address(window, ptr, offset);
        }
        self.shadow_moves(std::iter::once(object).chain(args), Some(dest))?;
        self.asm.emit(
            Op::BrCallDyn,
            &[
                Arg::Reg(vtable),
                Arg::Imm(slot),
                Arg::Reg(window),
                Arg::Imm(i64::from(returns + params)),
            ],
        );
        self.mark_call();
        self.scratch = returns;
        if let Some(slot) = kept {
            self.free_kept(slot);
        }
        let Pass::Regs(scalars) = &passes[0] else {
            return Ok(());
        };
        let at = self.place(dest)?;
        let result = Regs {
            first: window,
            scalars: scalars.clone(),
        };
        match at.loc {
            Loc::Regs(first) => self.copy(first, window, scalars.len()),
            Loc::Mem { .. } => self.commit(&at, &result)?,
        }
        Ok(())
    }

    /// Frees the block whose address is kept in the area at `slot`, if
    /// there is one: a routine value that captured nothing has none.
    fn free_kept(&mut self, slot: i64) {
        let (at, block, zero, there) = (
            self.scratch(1),
            self.scratch(1),
            self.scratch(1),
            self.scratch(1),
        );
        let (free, done) = (self.asm.label(), self.asm.label());
        self.asm
            .emit(Op::AddrFrame, &[Arg::Reg(at), Arg::Imm(slot)]);
        self.asm.emit(
            Op::MemLoadI64,
            &[Arg::Reg(block), Arg::Reg(at), Arg::Imm(0)],
        );
        self.asm.load(zero, 0);
        self.asm.emit(
            Op::CmpNe,
            &[Arg::Reg(there), Arg::Reg(block), Arg::Reg(zero)],
        );
        self.asm
            .emit(Op::BrIf, &[Arg::Reg(there), Arg::Target(free)]);
        self.asm.emit(Op::Br, &[Arg::Target(done)]);
        self.asm.bind(free);
        self.asm.emit(Op::HeapFree, &[Arg::Reg(block)]);
        self.asm.bind(done);
    }

    /// A `#[cyallo::runtime]` member, as instructions.
    fn native(
        &mut self,
        native: Native,
        self_ty: &CTy,
        args: &[Operand<A>],
        dest: &Place<A>,
    ) -> Result<(), Unlowered> {
        let at = self.place(dest)?;
        let out = self.target(&at)?;
        let slice = self.operand(&args[0], &FAT_REF)?;
        let len = slice.first + 1;
        match native {
            Native::SliceLen => self.copy(out.first, len, 1),
            Native::AsBytes => self.copy(out.first, slice.first, FAT_REF.len()),
            Native::SliceIndex => {
                let (stride, text) = match self_ty {
                    CTy::Slice(elem) => {
                        (self.types.mem(elem).map_err(Unlowered::Type)?.size, false)
                    }
                    CTy::Prim(Prim::Utf8) => (1, true),
                    _ => return Err(Unlowered::Callee(CallKind::IndexOfNonSlice)),
                };
                let (start, end) = self.range_ends(&args[1], len)?;
                self.asm.emit(
                    Op::TrapRange,
                    &[Arg::Reg(start), Arg::Reg(end), Arg::Reg(len)],
                );
                if text {
                    for at in [start, end] {
                        self.asm.emit(
                            Op::TrapChar,
                            &[Arg::Reg(slice.first), Arg::Reg(at), Arg::Reg(len)],
                        );
                    }
                }
                // Built apart, then moved in: `out` may be the slice's own
                // registers.
                let part = self.scratch(FAT_REF.len());
                self.asm.emit(
                    Op::AddrStep,
                    &[
                        Arg::Reg(part),
                        Arg::Reg(slice.first),
                        Arg::Reg(start),
                        Arg::Imm(imm(stride)),
                    ],
                );
                self.emit_binary(part + 1, BinaryOp::Sub, usize_scalar(), end, start)?;
                self.copy(out.first, part, FAT_REF.len());
            }
        }
        self.commit(&at, &out)
    }

    /// The registers holding where a range starts and where it ends,
    /// past its last item: what it says, or 0 and `len` where it says
    /// nothing.
    fn range_ends(&mut self, range: &Operand<A>, len: u32) -> Result<(u32, u32), Unlowered> {
        let types = self.types;
        let ty = operand_ty(types, &self.tys, range);
        let def = match ty {
            CTy::Apply(def, _) | CTy::Named(def) => def,
            _ => return Err(Unlowered::Callee(CallKind::IndexByNonRange)),
        };
        let kind = self
            .driver
            .index
            .lang(def)
            .ok_or(Unlowered::Callee(CallKind::IndexByNonRange))?;
        let scalars = types.layout(&ty).map_err(Unlowered::Type)?;
        let regs = self.operand(range, &scalars)?;
        let field = |name: &str| -> Result<u32, Unlowered> {
            let missing = Unlowered::Callee(CallKind::RangeWithoutFields);
            let symbol = types.program.intern(name).ok_or(missing.clone())?;
            let (at, _) = types.field(&ty, symbol).map_err(Unlowered::Type)?;
            Ok(regs.first + to_u32(at))
        };
        let start = match kind {
            LangDecl::Range | LangDecl::RangeInclusive | LangDecl::RangeFrom => field("start")?,
            _ => {
                let zero = self.scratch(1);
                self.asm.load(zero, 0);
                zero
            }
        };
        let end = match kind {
            LangDecl::Range | LangDecl::RangeTo => field("end")?,
            LangDecl::RangeInclusive | LangDecl::RangeToInclusive => {
                // Past `last`; at `usize::MAX` this overflows and traps.
                let last = field("last")?;
                let one = self.scratch(1);
                self.asm.load(one, 1);
                let end = self.scratch(1);
                self.emit_binary(end, BinaryOp::Add, usize_scalar(), last, one)?;
                end
            }
            LangDecl::RangeFrom | LangDecl::RangeFull => len,
            _ => return Err(Unlowered::Callee(CallKind::IndexByNonRange)),
        };
        Ok((start, end))
    }

    /// A call of an instance: its arguments into the window that starts
    /// the region, `br.call`, then its results to `dest`.
    fn call_body(
        &mut self,
        def: DefId,
        subst: Subst,
        args: &[Operand<A>],
        dest: &Place<A>,
    ) -> Result<(), Unlowered> {
        let types = self.types;
        let given = args;
        // A `const` argument made the instance; it isn't passed.
        let consts = const_positions(types, def);
        let args = args
            .iter()
            .enumerate()
            .filter(|(i, _)| consts.iter().all(|&(arg, _)| arg != *i))
            .map(|(_, a)| a);
        // A native routine has no body; its stub takes what its signature
        // says.
        let signature = match self.driver.index.body_of.get(&def) {
            Some(&body) => signature_types(types, &self.driver.mir.bodies[body], def, &subst),
            None => native_signature(types, def, &subst),
        };
        let mut passes = Vec::with_capacity(signature.len());
        for ty in &signature {
            passes.push(match types.layout(ty) {
                Ok(scalars) => Pass::Regs(scalars),
                Err(unlaid) => {
                    types.mem(ty).map_err(|_| Unlowered::Type(unlaid))?;
                    Pass::Address
                }
            });
        }
        let function = self.driver.request(def, subst)?;
        let returns = passes[0].width();
        let params: u32 = passes[1..].iter().map(Pass::width).sum();
        let window = self.region;
        self.region_size = self.region_size.max(returns + params);
        self.scratch = returns + params;
        self.call_area.clear();
        let mut at = window + returns;
        for ((arg, pass), ty) in args.zip(&passes[1..]).zip(&signature[1..]) {
            match pass {
                Pass::Regs(scalars) => {
                    let regs = Regs {
                        first: at,
                        scalars: scalars.clone(),
                    };
                    self.assign(&regs, arg)?;
                }
                Pass::Address => self.pass_copy(at, arg, ty)?,
            }
            at += pass.width();
        }
        if let Pass::Address = passes[0] {
            // The callee writes its result where `dest` is.
            let Loc::Mem { ptr, offset } = self.place(dest)?.loc else {
                return Err(Unlowered::Place);
            };
            self.set_address(window, ptr, offset);
        }
        // The arguments are the callee's from here.
        self.shadow_moves(given, Some(dest))?;
        self.asm
            .emit(Op::BrCall, &[Arg::Func(function), Arg::Reg(window)]);
        self.mark_call();
        // The window's registers above the results are free again.
        self.scratch = returns;
        let Pass::Regs(scalars) = &passes[0] else {
            return Ok(());
        };
        let at = self.place(dest)?;
        let result = Regs {
            first: window,
            scalars: scalars.clone(),
        };
        match at.loc {
            Loc::Regs(first) => self.copy(first, window, scalars.len()),
            Loc::Mem { .. } => self.commit(&at, &result)?,
        }
        Ok(())
    }

    /// Gives the call just emitted a stack map if the arguments it copied
    /// into the area hold references: the callee owns them, but they are
    /// in this frame's area.
    pub(super) fn mark_call(&mut self) {
        if !self.call_area.is_empty() {
            self.asm.mark();
            let area = std::mem::take(&mut self.call_area);
            self.call_maps.push(area.into_boxed_slice());
        }
    }

    /// Copies `arg`, of type `ty`, into the frame area for a call, and puts
    /// where the copy is in register `reg`.
    fn pass_copy(&mut self, reg: u32, arg: &Operand<A>, ty: &CTy) -> Result<(), Unlowered> {
        let mem = self.types.mem(ty).map_err(Unlowered::Type)?;
        let slot = self.area_slot(mem);
        let types = self.types;
        types
            .trace_mem(ty, slot.unsigned_abs(), &mut self.call_area)
            .map_err(Unlowered::Type)?;
        self.asm
            .emit(Op::AddrFrame, &[Arg::Reg(reg), Arg::Imm(slot)]);
        match arg {
            Operand::Copy(place) | Operand::Move(place) => {
                let src = self.place(place)?;
                self.copy_memory(reg, 0, &src, ty)
            }
            Operand::Constant(Constant::Const(def)) => {
                let value = self.types.analysis.types.const_values.get(def);
                self.const_in_memory(reg, 0, ty, value.ok_or(Unlowered::Unevaluated(*def))?)
            }
            Operand::Constant(Constant::Param {
                def,
                index,
                generic: false,
            }) => match self.subst.consts.get(&(*def, *index)) {
                Some(CArg::Const(value)) => {
                    let value = value.clone();
                    self.const_in_memory(reg, 0, ty, value.value())
                }
                _ => Err(Unlowered::Rvalue(Built::ConstParamOfType)),
            },
            Operand::Constant(_) => Err(Unlowered::Rvalue(Built::ArrayConstant)),
        }
    }

    /// A built-in rule on a primitive, as instructions.
    fn builtin(
        &mut self,
        builtin: Builtin,
        self_ty: &CTy,
        ret: &CTy,
        args: &[Operand<A>],
        dest: &Place<A>,
    ) -> Result<(), Unlowered> {
        let (prim, range) = match self_ty {
            CTy::Prim(prim) => (*prim, None),
            CTy::Ranged(range) => (range.base(), Some(**range)),
            _ => return Err(Unlowered::Callee(CallKind::BuiltinRuleOnCompound)),
        };
        let scalar = Scalar::of(prim).ok_or(Unlowered::Callee(CallKind::BuiltinRuleOnType))?;
        let one = [scalar];
        let word = [Scalar::Word];
        let at = self.place(dest)?;
        let out = self.target(&at)?;
        match builtin {
            Builtin::Compare(op) | Builtin::Arith(op) => {
                let by_ref = matches!(builtin, Builtin::Compare(_));
                let a = self.value(&args[0], scalar, by_ref)?;
                let b = self.value(&args[1], scalar, by_ref)?;
                match range.filter(|_| !by_ref) {
                    None => self.emit_binary(out.first, op, scalar, a, b)?,
                    Some(range) => {
                        let operands = [
                            (a, self.operand_values(&args[0], scalar)),
                            (b, self.operand_values(&args[1], scalar)),
                        ];
                        emit_ranged(&mut self.asm, out.first, op, scalar, operands, range)
                            .ok_or(Unlowered::Rvalue(Built::Operator))?;
                    }
                }
            }
            Builtin::Cmp => {
                let a = self.value(&args[0], scalar, true)?;
                let b = self.value(&args[1], scalar, true)?;
                let (less, equal, greater) = self.ordering(ret)?;
                // `equal + (b < a) - (a < b)`, with the variants in order.
                if (less + 1, equal + 1) != (equal, greater) {
                    return Err(Unlowered::Callee(CallKind::CmpOrderingOrder));
                }
                let lt = self.scratch(1);
                let gt = self.scratch(1);
                self.emit_binary(lt, BinaryOp::Lt, scalar, a, b)?;
                self.emit_binary(gt, BinaryOp::Lt, scalar, b, a)?;
                let tag = self.types.tag(ret).map_err(Unlowered::Type)?;
                tag.set_registers(&mut self.asm, out.first, equal)?;
                let at = out.first + tag.own_register()?;
                self.emit_binary(at, BinaryOp::Add, tag.scalar, at, gt)?;
                self.emit_binary(at, BinaryOp::Sub, tag.scalar, at, lt)?;
            }
            Builtin::Assign(op) if let Some(v) = self.vref_arg(&args[0]) => {
                let Loc::Regs(r) = v.at.loc else {
                    return Err(Unlowered::Place);
                };
                let b = self.operand(&args[1], &one)?.first;
                self.assign_op(r, op, scalar, (b, &args[1]), range)?;
            }
            Builtin::Assign(op) => {
                let ptr = self.operand(&args[0], &word)?.first;
                let b = self.operand(&args[1], &one)?.first;
                let v = self.scratch(1);
                self.load_scalar(v, ptr, 0, scalar);
                self.assign_op(v, op, scalar, (b, &args[1]), range)?;
                self.store_scalar(v, ptr, 0, scalar);
            }
            Builtin::Unary(op) => {
                let a = self.operand(&args[0], &one)?.first;
                let op = unary_op(op, scalar).ok_or(Unlowered::Rvalue(Built::Operator))?;
                self.asm.emit(op, &[Arg::Reg(out.first), Arg::Reg(a)]);
                if let Some(range) = range {
                    emit_negated_in_range(&mut self.asm, out.first, scalar, range);
                }
            }
            Builtin::Widen => self.cast(&out, &args[0])?,
            Builtin::Forward if let Some(v) = self.vref_arg(&args[0]) => {
                let Loc::Regs(r) = v.at.loc else {
                    return Err(Unlowered::Place);
                };
                let step = self.scratch(1);
                self.copy(out.first, r, 1);
                self.asm.load(step, 1);
                self.emit_binary(r, BinaryOp::Add, scalar, r, step)?;
            }
            Builtin::Forward => {
                let ptr = self.operand(&args[0], &word)?.first;
                let v = self.scratch(1);
                let step = self.scratch(1);
                self.load_scalar(v, ptr, 0, scalar);
                self.copy(out.first, v, 1);
                self.asm.load(step, 1);
                self.emit_binary(v, BinaryOp::Add, scalar, v, step)?;
                self.store_scalar(v, ptr, 0, scalar);
            }
        }
        self.commit(&at, &out)
    }

    /// `value op= by`, `by` a register and the operand it holds, on a
    /// `scalar` or the ranged integer `range` over it.
    fn assign_op(
        &mut self,
        value: u32,
        op: BinaryOp,
        scalar: Scalar,
        (by, operand): (u32, &Operand<A>),
        range: Option<IntRange>,
    ) -> Result<(), Unlowered> {
        let Some(range) = range else {
            return self.emit_binary(value, op, scalar, value, by);
        };
        let operands = [
            (value, range_values(range, scalar)),
            (by, self.operand_values(operand, scalar)),
        ];
        emit_ranged(&mut self.asm, value, op, scalar, operands, range)
            .ok_or(Unlowered::Rvalue(Built::Operator))
    }

    /// The register holding an operand's scalar: the operand itself, or,
    /// `by_ref`, what the reference it holds points to.
    fn value(
        &mut self,
        operand: &Operand<A>,
        scalar: Scalar,
        by_ref: bool,
    ) -> Result<u32, Unlowered> {
        if !by_ref {
            return Ok(self.operand(operand, &[scalar])?.first);
        }
        if let Some(v) = self.vref_arg(operand) {
            return Ok(self.read(&v.at)?.first);
        }
        let ptr = self.operand(operand, &[Scalar::Word])?.first;
        let v = self.scratch(1);
        self.load_scalar(v, ptr, 0, scalar);
        Ok(v)
    }

    /// The positions of `Ordering`'s `Less`, `Equal` and `Greater`.
    fn ordering(&self, ret: &CTy) -> Result<(u32, u32, u32), Unlowered> {
        let types = self.types;
        let missing = Unlowered::Callee(CallKind::CmpWithoutOrdering);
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

/// How a `usize` is held.
fn usize_scalar() -> Scalar {
    Scalar::of(Prim::Usize).unwrap_or(Scalar::U64)
}
