//! A `#[cyallo::runtime]` routine of a built-in component lowered to a stub: a
//! function whose code is one call then `br.ret`, called by an ordinary
//! `br.call`, so its callers can't tell it from a routine written in
//! Cyallo (Q43.2). A routine of `core` is the VM's intrinsic, called by
//! `br.call.intr k`, unless it takes or gives a type value; that one, and
//! one of another built-in component, such as `debug`, is the host's
//! runtime routine, called by `br.call.rt k`. Each is found
//! by the routine's path when the module is loaded.

use cyallo_air::native::builtin_module_path;
use cyallo_mir::MirAlloc;

use cyallo_air::DefId;
use cyallo_air::prim::Prim;

use super::body::Failure;
use super::cty::{CTy, Subst, Types};
use super::instance::{param_ty, signature_params, signature_ret};
use super::ops::to_u32;
use super::unlowered::CallKind;
use super::{Driver, Instance, IntrinsicStub, Unlowered};
use crate::encode::{Arg, Assembler};
use crate::module::{Function, StackMaps};
use crate::op::Op;

/// The built-in component whose natives the VM itself provides.
const CORE: &str = "core";

/// A native routine's result type, then its parameters' types, from its
/// signature: it has no body to read them from.
pub(super) fn native_signature(types: Types<'_>, def: DefId, subst: &Subst) -> Vec<CTy> {
    std::iter::once(types.concrete(signature_ret(types, def), subst))
        .chain(
            signature_params(types, def)
                .into_iter()
                .map(|p| param_ty(types, p, subst)),
        )
        .collect()
}

/// Lowers the stub of the native routine `instance`.
pub(super) fn lower_stub<A: MirAlloc>(
    driver: &mut Driver<'_, A>,
    instance: &Instance,
) -> Result<Function, Failure> {
    let types = driver.types;
    let def = instance.def;
    let span = types.program.file(def.file).hir.item(def.item).span;
    let fail = |what| (span, what);
    let (component, module) = builtin_module_path(types.program, def.file)
        .ok_or_else(|| fail(Unlowered::NoBody(instance.name.clone())))?;
    // Every parameter and the result are passed in registers.
    let mut widths = Vec::new();
    for ty in native_signature(types, def, &instance.subst) {
        let scalars = types.layout(&ty).map_err(|e| fail(Unlowered::Type(e)))?;
        widths.push(scalars.len());
    }
    let (returns, params) = match widths.split_first() {
        Some((&returns, params)) if !params.contains(&0) => (returns, params.iter().sum()),
        _ => {
            return Err(fail(Unlowered::Callee(CallKind::NativeTakingMemory)));
        }
    };
    let path = format!("{module}::{}", instance.name);
    // A routine of `core` that takes or gives a type value decides about
    // types, which only the host knows (Q44.8).
    let on_types = native_signature(types, def, &instance.subst)
        .iter()
        .any(|ty| matches!(ty, CTy::Prim(Prim::Type | Prim::Constraint)));
    let call = if component == CORE && !on_types {
        let k = driver.intrinsics.index(path);
        (Op::BrCallIntr, Arg::Intrinsic(k))
    } else {
        let k = driver.runtime.index(path);
        (Op::BrCallRt, Arg::Runtime(k))
    };
    stub(&instance.name, call, returns, params).map_err(fail)
}

/// Lowers `helper`, a stub of one of `core::Int`'s intrinsics (Q44.7) or
/// of the host's routines for type values (Q44.8), which no routine
/// declares.
pub(super) fn lower_helper<A: MirAlloc>(
    driver: &mut Driver<'_, A>,
    instance: &Instance,
    helper: IntrinsicStub,
) -> Result<Function, Failure> {
    let call = if helper.host {
        let k = driver.runtime.index(helper.path.to_owned());
        (Op::BrCallRt, Arg::Runtime(k))
    } else {
        let k = driver.intrinsics.index(helper.path.to_owned());
        (Op::BrCallIntr, Arg::Intrinsic(k))
    };
    let (returns, params) = (helper.returns as usize, helper.params as usize);
    let span = driver
        .types
        .program
        .file(instance.def.file)
        .hir
        .item(instance.def.item)
        .span;
    stub(&instance.name, call, returns, params).map_err(|what| (span, what))
}

/// A stub named `name`: one call, then `br.ret`.
fn stub(name: &str, call: (Op, Arg), returns: usize, params: usize) -> Result<Function, Unlowered> {
    let mut asm = Assembler::new();
    asm.emit(call.0, &[call.1]);
    asm.emit(Op::BrRet, &[]);
    let code = asm.finish().map_err(Unlowered::Encode)?;
    Ok(Function {
        name: name.to_owned(),
        code: code.bytes.into_boxed_slice(),
        registers: to_u32(returns + params),
        returns: to_u32(returns),
        params: to_u32(params),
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
