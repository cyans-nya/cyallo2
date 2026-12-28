//! Reading a `const`'s value back from what its run left: the result
//! registers, or the memory a result too large for them was written to.

use cyallo_air::prim::Prim;
use cyallo_air::types::{TyId, Value};
use cyallo_bytecode::lower::type_value::{TypeWord, decode};
use cyallo_bytecode::lower::{CTy, Scalar, Types};
use cyallo_hir::hir::ShapeKind;
use cyallo_interp::{Memory, int_value};

/// The value of type `ty`, as the lowering lays it out: in `registers`,
/// or, if `indirect`, in memory at the address the one register holds.
/// `None` for a value that can't be read back, as a reference.
pub(crate) fn value(
    types: Types<'_>,
    ty: &CTy,
    registers: &[u64],
    memory: &Memory<'_>,
    indirect: bool,
) -> Option<Value> {
    let reader = Reader { types, memory };
    if indirect {
        let &[address] = registers else {
            return None;
        };
        return reader.in_memory(ty, address);
    }
    let mut next = registers.iter().copied();
    let value = reader.in_registers(ty, &mut next)?;
    next.next().is_none().then_some(value)
}

/// The type a description at `at` gives as written, which AIR fills in
/// with the arguments the run had (Q44.8).
pub(crate) fn template(memory: &Memory<'_>, at: u64) -> Option<TyId> {
    let bytes = memory.bytes(at, size_of::<u64>() as u64).ok()?;
    let word = u64::from_le_bytes(bytes.try_into().ok()?);
    match decode(word) {
        TypeWord::Handle(ty) => Some(ty),
        TypeWord::Built(_) => None,
    }
}

/// What a run left, and how its types lie.
struct Reader<'a> {
    types: Types<'a>,
    memory: &'a Memory<'a>,
}

impl Reader<'_> {
    /// The value of type `ty` in the registers `next` gives, in order.
    fn in_registers(&self, ty: &CTy, next: &mut impl Iterator<Item = u64>) -> Option<Value> {
        match ty {
            // An integer nothing typed keeps every digit (Q44.7).
            _ if self.types.is_int(ty) => self.int(next.next()?),
            CTy::Tuple(items) if items.is_empty() => Some(Value::Unit),
            CTy::Tuple(items) => items
                .iter()
                .map(|item| self.in_registers(item, next))
                .collect::<Option<Vec<_>>>()
                .map(Value::Tuple),
            CTy::Prim(prim) => scalar(*prim, next.next()?),
            CTy::Ranged(range) => scalar(range.base(), next.next()?),
            _ => match self.types.expand(ty)? {
                CTy::Shape(ShapeKind::Record, fields) => fields
                    .iter()
                    .map(|(_, field)| self.in_registers(field, next))
                    .collect::<Option<Vec<_>>>()
                    .map(Value::Record),
                CTy::Enum(variants) => {
                    // As many words as its widest variant takes.
                    let width = self.types.layout(ty).ok()?.len();
                    let words: Vec<u64> = next.take(width).collect();
                    let tag = self.types.tag(ty).ok()?;
                    let index = tag.variant(*words.get(tag.in_register().ok()? as usize)?)?;
                    let payload = match variants.get(index as usize)? {
                        (_, Some(_)) => {
                            let (at, payload) = self.types.payload(ty, index).ok()?;
                            self.in_registers(&payload, &mut words.get(at..)?.iter().copied())?
                        }
                        (_, None) => Value::Unit,
                    };
                    Some(Value::Variant {
                        index,
                        payload: Box::new(payload),
                    })
                }
                _ => None,
            },
        }
    }

    /// The value of type `ty` in memory at `address`.
    fn in_memory(&self, ty: &CTy, address: u64) -> Option<Value> {
        let types = &self.types;
        match ty {
            _ if types.is_int(ty) => self.int(self.word(address, Scalar::Int)?),
            CTy::Tuple(items) if items.is_empty() => Some(Value::Unit),
            CTy::Tuple(items) => (0u32..)
                .zip(items.iter())
                .map(|(i, _)| {
                    let (at, item) = types.mem_element(ty, i).ok()?;
                    self.in_memory(&item, address.checked_add(at)?)
                })
                .collect::<Option<Vec<_>>>()
                .map(Value::Tuple),
            CTy::Prim(prim) => scalar(*prim, self.word(address, Scalar::of(*prim)?)?),
            CTy::Ranged(range) => {
                scalar(range.base(), self.word(address, Scalar::of(range.base())?)?)
            }
            CTy::Array { .. } => {
                let array = types.array(ty).ok()?;
                (0..array.len)
                    .map(|i| {
                        let at = address.checked_add(i.checked_mul(array.stride)?)?;
                        self.in_memory(&array.elem, at)
                    })
                    .collect::<Option<Vec<_>>>()
                    .map(Value::Array)
            }
            _ => match types.expand(ty)? {
                CTy::Shape(ShapeKind::Record, fields) => fields
                    .iter()
                    .map(|(name, _)| {
                        let (at, field) = types.mem_field(ty, *name).ok()?;
                        self.in_memory(&field, address.checked_add(at)?)
                    })
                    .collect::<Option<Vec<_>>>()
                    .map(Value::Record),
                CTy::Enum(variants) => {
                    let tag = types.tag(ty).ok()?;
                    let at = address.checked_add(tag.offset)?;
                    let index = tag.variant(self.word(at, tag.scalar)?)?;
                    let payload = match variants.get(index as usize)? {
                        (_, Some(_)) => {
                            let (at, payload) = types.mem_payload(ty, index).ok()?;
                            self.in_memory(&payload, address.checked_add(at)?)?
                        }
                        (_, None) => Value::Unit,
                    };
                    Some(Value::Variant {
                        index,
                        payload: Box::new(payload),
                    })
                }
                _ => None,
            },
        }
    }

    /// The `Int` whose register holds `bits`.
    fn int(&self, bits: u64) -> Option<Value> {
        Some(Value::Int {
            value: int_value(self.memory, bits)?,
            ty: None,
        })
    }

    /// The scalar of type `scalar` at `address`, as a register holds it.
    fn word(&self, address: u64, scalar: Scalar) -> Option<u64> {
        let bytes = self.memory.bytes(address, scalar.bytes()).ok()?;
        let mut word = [0u8; size_of::<u64>()];
        word.get_mut(..bytes.len())?.copy_from_slice(bytes);
        Some(scalar.normalize(u64::from_le_bytes(word)))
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
