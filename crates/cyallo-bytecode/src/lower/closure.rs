//! Routine values (Q32.4): a closure, or a routine named as a value.
//!
//! A value of type `fn(A) -> R` or `proc(A) -> R` is two words, as a
//! trait object is: the address of the block that holds what it captured
//! (0 if it captured nothing), and the index of a vtable. The vtable has
//! two slots, the code to call and the code that drops the value.
//!
//! The code is called through `br.call.dyn` with the block's address as
//! its first parameter. A closure's body is that function: its first
//! parameter is a reference to the record of its captures, and `_1.name`
//! reaches one. A routine named as a value gets a thunk that drops the
//! address and calls it.
//!
//! One owner holds a value, so one frees its block. A `proc` value is
//! consumed by its call: its body drops what it left of the captures, and
//! the caller frees the block. A `fn` value is only used by its call,
//! and its owner drops it: the drop slot drops the captures and frees the
//! block.

use cyallo_air::DefId;
use cyallo_hir::hir::{RoutineKind, ShapeKind};
use cyallo_mir::MirAlloc;
use cyallo_mir::mir::{BodyId, Callee, Capture, LocalName, Operand, Place};

use super::body::{BodyLowerer, Failure, operand_ty, place_ty, resolve};
use super::cty::{CTy, Subst};
use super::drop::needs_drop;
use super::layout::FAT_REF;
use super::ops::to_u32;
use super::place::{Dir, Regs};
use super::unlowered::{Built, CallKind};
use super::{Driver, Helper, Instance, Unlowered};
use crate::encode::{Arg, Assembler};
use crate::module::{Function, StackMaps, Trace};
use crate::op::Op;

/// The vtable slot of a routine's code.
pub(super) const CALL_SLOT: i64 = 0;
/// The vtable slot of the code that drops a routine value.
pub(super) const DROP_SLOT: i64 = 1;

/// Where the address of a routine value's block is in a drop function.
const ENV: u32 = 0;
/// A register of the drop function holding zero, then whether the block
/// exists, then where the drop glue's parameter goes.
const ZERO: u32 = 1;
const EXISTS: u32 = 2;
const WINDOW: u32 = 3;

impl<A: MirAlloc> BodyLowerer<'_, '_, A> {
    /// `dest = fn || ..` or `proc [..] || ..`: a block holding the
    /// captures, and the vtable of the body.
    pub(super) fn closure_value(
        &mut self,
        dest: &Regs,
        body: BodyId,
        captures: &[Capture<A>],
    ) -> Result<(), Unlowered> {
        if *dest.scalars != FAT_REF {
            return Err(Unlowered::Rvalue(Built::Closure));
        }
        let types = self.types;
        let mut fields = Vec::with_capacity(captures.len());
        for capture in captures {
            let name = self.capture_name(capture)?;
            fields.push((name, operand_ty(types, &self.tys, &capture.operand)));
        }
        let env = CTy::Shape(ShapeKind::Record, fields.into());
        // What a closure captured is in a block of the heap's own: a `gc`
        // object there would need the block to be one too.
        if types.traced(&env) {
            return Err(Unlowered::GcOutsideGc(types.show(&env)));
        }
        let mem = types.mem(&env).map_err(Unlowered::Type)?;
        let mut subst = self.subst.clone();
        subst.closure_env = Some(env.clone());
        let call = self.driver.request_closure(self.def, body.index(), subst)?;
        if mem.size == 0 {
            self.asm.load(dest.first, 0);
        } else {
            let size = i64::try_from(mem.size).map_err(|_| Unlowered::TooLarge)?;
            self.asm
                .emit(Op::HeapAlloc, &[Arg::Reg(dest.first), Arg::Imm(size)]);
            let CTy::Shape(_, fields) = &env else {
                return Err(Unlowered::Rvalue(Built::Closure));
            };
            for (capture, (name, ty)) in captures.iter().zip(fields.iter()) {
                let (at, _) = types.mem_field(&env, *name).map_err(Unlowered::Type)?;
                let scalars = types.layout(ty).map_err(Unlowered::Type)?;
                let value = Regs {
                    first: self.scratch(scalars.len()),
                    scalars,
                };
                self.assign(&value, &capture.operand)?;
                let at = i64::try_from(at).map_err(|_| Unlowered::TooLarge)?;
                self.transfer(Dir::Store, value.first, dest.first, at, ty)?;
            }
        }
        let vtable = self.driver.routine_vtable(call, Some(&env))?;
        self.asm.load(dest.first + 1, u64::from(vtable));
        Ok(())
    }

    /// The name of the field of the record of captures that holds `capture`:
    /// the one its body reaches it by.
    fn capture_name(&self, capture: &Capture<A>) -> Result<cyallo_lexer::Symbol, Unlowered> {
        let program = self.types.program;
        let symbol = match capture.name {
            LocalName::Ident(name) => Some(name),
            LocalName::SelfValue => program.intern("self"),
            LocalName::Generated(n) => program.intern(&LocalName::generated_field(n)),
        };
        symbol.ok_or(Unlowered::Rvalue(Built::Closure))
    }

    /// A routine named as a value: no captures, and a thunk for its code.
    pub(super) fn routine_item(&mut self, def: DefId, dest: &Regs) -> Result<(), Unlowered> {
        if *dest.scalars != FAT_REF {
            return Err(Unlowered::Rvalue(Built::RoutineValue));
        }
        let types = self.types;
        let signature = super::stub::native_signature(types, def, &Subst::default());
        let Some((ret, params)) = signature.split_first() else {
            return Err(Unlowered::Rvalue(Built::RoutineValue));
        };
        let resolved = resolve(
            self.driver,
            &Callee::Routine(def),
            &[],
            &self.subst,
            (params, ret, &[]),
        )?;
        let super::instance::Target::Body { def, subst } = resolved.target else {
            return Err(Unlowered::Callee(CallKind::RoutineItemTarget));
        };
        let callee = self.driver.request(def, *subst)?;
        let thunk = self.driver.helper(Helper::Thunk {
            callee,
            params: params.into(),
            ret: ret.clone(),
        })?;
        let vtable = self.driver.routine_vtable(thunk, None)?;
        self.asm.load(dest.first, 0);
        self.asm.load(dest.first + 1, u64::from(vtable));
        Ok(())
    }

    /// A call through the routine value `callee`.
    pub(super) fn call_value(
        &mut self,
        callee: &Operand<A>,
        args: &[Operand<A>],
        dest: &Place<A>,
    ) -> Result<(), Unlowered> {
        let types = self.types;
        let CTy::Routine { kind, .. } = operand_ty(types, &self.tys, callee) else {
            return Err(Unlowered::Callee(CallKind::RoutineValue));
        };
        let arg_tys: Vec<CTy> = args
            .iter()
            .map(|a| operand_ty(types, &self.tys, a))
            .collect();
        let dest_ty = place_ty(types, &self.tys, dest).0;
        // A `proc` value is consumed by its call, which leaves its block
        // for the caller to free.
        let consumed = kind != RoutineKind::Fn && matches!(callee, Operand::Move(_));
        self.call_vtable(
            callee,
            (CALL_SLOT, args),
            (&arg_tys, &dest_ty),
            dest,
            consumed,
        )
    }
}

impl<A: MirAlloc> Driver<'_, A> {
    /// The function of the closure body `body`, written in `owner`. A body
    /// that didn't lower is reported through the one that made it.
    fn request_closure(
        &mut self,
        owner: DefId,
        body: usize,
        subst: Subst,
    ) -> Result<u32, Unlowered> {
        let mut key = super::key(owner, &subst);
        key.5 = Some(body);
        if let Some(error) = self.bad.get(&key) {
            return Err(Unlowered::Call(error.routine.clone()));
        }
        self.request_body(owner, body, subst)
            .ok_or(Unlowered::Rvalue(Built::Closure))
    }
}

/// Lowers the thunk of a routine named as a value: what a call through the
/// value runs, which has the block's address first and calls `callee`
/// without it.
pub(super) fn lower_thunk<A: MirAlloc>(
    driver: &mut Driver<'_, A>,
    instance: &Instance,
    (callee, params, ret): (u32, &[CTy], &CTy),
) -> Result<Function, Failure> {
    let types = driver.types;
    let span = types
        .program
        .file(instance.def.file)
        .hir
        .item(instance.def.item)
        .span;
    let fail = |what| (span, what);
    let in_registers = |ty: &CTy| types.layout(ty).map(|s| to_u32(s.len())).ok();
    let (Some(returns), Some(widths)) = (
        in_registers(ret),
        params
            .iter()
            .map(in_registers)
            .collect::<Option<Vec<u32>>>(),
    ) else {
        return Err(fail(Unlowered::Callee(CallKind::RoutineItemInMemory)));
    };
    let taken: u32 = widths.iter().sum();
    // The frame: results, the block's address, parameters; then the
    // callee's, which starts at the window.
    let window = returns + 1 + taken;
    let mut asm = Assembler::new();
    for i in 0..taken {
        asm.emit(
            Op::MoveReg,
            &[Arg::Reg(window + returns + i), Arg::Reg(returns + 1 + i)],
        );
    }
    asm.emit(Op::BrCall, &[Arg::Func(callee), Arg::Reg(window)]);
    for i in 0..returns {
        asm.emit(Op::MoveReg, &[Arg::Reg(i), Arg::Reg(window + i)]);
    }
    asm.emit(Op::BrRet, &[]);
    let code = asm.finish().map_err(|e| fail(Unlowered::Encode(e)))?;
    // What the parameters hold, as the callee's own map says of its own.
    let mut registers: Vec<Trace> = Vec::new();
    let mut at = returns + 1;
    for (ty, width) in params.iter().zip(&widths) {
        types
            .trace_regs(ty, at, &mut registers)
            .map_err(|e| fail(Unlowered::Type(e)))?;
        at += width;
    }
    Ok(Function {
        name: instance.name.clone(),
        code: code.bytes.into_boxed_slice(),
        registers: window + returns + taken,
        returns,
        params: 1 + taken,
        area: 0,
        indirect_result: 0,
        constants: code.constants.into_boxed_slice(),
        tables: code.tables.into_boxed_slice(),
        feedback_slots: 0,
        locations: code.locations.into_boxed_slice(),
        locals: Box::new([]),
        area_locals: Box::new([]),
        stack_maps: StackMaps {
            registers: registers.into_boxed_slice(),
            ..StackMaps::default()
        },
    })
}

/// Lowers what drops a routine value's block, given its address: drops the
/// record of captures of type `env` and frees the block, unless it has
/// none.
pub(super) fn lower_env_drop<A: MirAlloc>(
    driver: &mut Driver<'_, A>,
    instance: &Instance,
    env: Option<&CTy>,
) -> Result<Function, Failure> {
    let types = driver.types;
    let span = types
        .program
        .file(instance.def.file)
        .hir
        .item(instance.def.item)
        .span;
    let fail = |what| (span, what);
    let glue = match env {
        Some(env) if needs_drop(types, driver.index, env) => {
            Some(driver.helper(Helper::Drop(env.clone())).map_err(fail)?)
        }
        _ => None,
    };
    let mut asm = Assembler::new();
    let (run, done) = (asm.label(), asm.label());
    asm.load(ZERO, 0);
    asm.emit(
        Op::CmpNe,
        &[Arg::Reg(EXISTS), Arg::Reg(ENV), Arg::Reg(ZERO)],
    );
    asm.emit(Op::BrIf, &[Arg::Reg(EXISTS), Arg::Target(run)]);
    asm.emit(Op::Br, &[Arg::Target(done)]);
    asm.bind(run);
    if let Some(glue) = glue {
        asm.emit(Op::MoveReg, &[Arg::Reg(WINDOW), Arg::Reg(ENV)]);
        asm.emit(Op::BrCall, &[Arg::Func(glue), Arg::Reg(WINDOW)]);
    }
    asm.emit(Op::HeapFree, &[Arg::Reg(ENV)]);
    asm.bind(done);
    asm.emit(Op::BrRet, &[]);
    let code = asm.finish().map_err(|e| fail(Unlowered::Encode(e)))?;
    Ok(Function {
        name: instance.name.clone(),
        code: code.bytes.into_boxed_slice(),
        registers: WINDOW + 1,
        returns: 0,
        params: 1,
        area: 0,
        indirect_result: 0,
        constants: code.constants.into_boxed_slice(),
        tables: code.tables.into_boxed_slice(),
        feedback_slots: 0,
        locations: code.locations.into_boxed_slice(),
        locals: Box::new([]),
        area_locals: Box::new([]),
        stack_maps: StackMaps::default(),
    })
}
