//! Reading a `const`'s value back from the registers its run gave.

use cyallo_air::prim::Prim;
use cyallo_air::types::Value;
use cyallo_air::types::comptime::ConstRequest;
use cyallo_bytecode::lower::{CTy, Scalar, Subst, Types};
use cyallo_interp::{Memory, int_value};

/// The value of `request.def`'s type in `registers`, as the lowering lays
/// it out; `None` for a type not read back yet.
pub(crate) fn value(
    request: ConstRequest<'_>,
    registers: &[u64],
    memory: &Memory<'_>,
) -> Option<Value> {
    let ty = *request.analysis.types.const_types.get(&request.def)?;
    let types = Types {
        program: request.program,
        analysis: request.analysis,
        checking: true,
    };
    let ty = types.concrete(ty, &Subst::default());
    let mut next = registers.iter().copied();
    let value = read(types, memory, &ty, &mut next)?;
    next.next().is_none().then_some(value)
}

/// The value of type `ty` in the registers `next` gives, in order, and
/// the memory they point into.
fn read(
    types: Types<'_>,
    memory: &Memory<'_>,
    ty: &CTy,
    next: &mut impl Iterator<Item = u64>,
) -> Option<Value> {
    match ty {
        // An integer nothing typed keeps every digit (Q44.7).
        _ if types.is_int(ty) => Some(Value::Int {
            value: int_value(memory, next.next()?)?,
            ty: None,
        }),
        CTy::Tuple(items) if items.is_empty() => Some(Value::Unit),
        CTy::Tuple(items) => items
            .iter()
            .map(|item| read(types, memory, item, next))
            .collect::<Option<Vec<_>>>()
            .map(Value::Tuple),
        CTy::Prim(prim) => scalar(*prim, next.next()?),
        _ => None,
    }
}

/// The value of the primitive `prim` in a register holding `bits`.
fn scalar(prim: Prim, bits: u64) -> Option<Value> {
    let scalar = Scalar::of(prim)?;
    Some(match scalar {
        Scalar::Bool => Value::Bool(bits != 0),
        Scalar::Char => Value::Char(char::from_u32(u32::try_from(bits).ok()?)?),
        Scalar::F32 => Value::Float(f64::from(f32::from_bits(u32::try_from(bits).ok()?))),
        Scalar::F64 => Value::Float(f64::from_bits(bits)),
        Scalar::Word => return None,
        _ => {
            let bits = scalar.normalize(bits);
            let value = if scalar.signed() {
                i128::from(bits.cast_signed())
            } else {
                i128::from(bits)
            };
            Value::Int {
                value: value.into(),
                ty: Some(prim),
            }
        }
    })
}
