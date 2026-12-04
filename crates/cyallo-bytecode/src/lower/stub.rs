//! A `#[native]` routine of `core` lowered to a stub: a function whose
//! code is `br.call.intr k` then `br.ret`, called by an ordinary
//! `br.call`, so its callers can't tell it from a routine written in
//! Cyallo (Q43.2). The VM finds intrinsic `k` by the routine's path when
//! it loads the module.

use cyallo_air::native::core_module_path;

use cyallo_air::DefId;

use super::body::Failure;
use super::cty::{CTy, Subst, Types};
use super::instance::{param_ty, signature_params, signature_ret};
use super::ops::to_u32;
use super::{Driver, Instance, Unlowered};
use crate::encode::{Arg, Assembler};
use crate::module::Function;
use crate::op::Op;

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
pub(super) fn lower_stub(
    driver: &mut Driver<'_>,
    instance: &Instance,
) -> Result<Function, Failure> {
    let types = driver.types;
    let def = instance.def;
    let span = types.program.file(def.file).hir.item(def.item).span;
    let fail = |what| (span, what);
    let module = core_module_path(types.program, def.file)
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
            return Err(fail(Unlowered::Callee(
                "a native routine taking a value in memory",
            )));
        }
    };
    let k = driver.intrinsic(format!("{module}::{}", instance.name));
    let mut asm = Assembler::new();
    asm.emit(Op::BrCallIntr, &[Arg::Intrinsic(k)]);
    asm.emit(Op::BrRet, &[]);
    let code = asm.finish().map_err(|e| fail(Unlowered::Encode(e)))?;
    Ok(Function {
        name: instance.name.clone(),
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
        stack_maps: Box::new([]),
    })
}
