//! Constants: literals, `const` items and `const` parameters, in registers or in memory.

use super::{
    Arg, BodyLowerer, Built, CArg, CTy, Constant, DefId, Dir, FAT_REF, LitKind, Op, Regs, Scalar,
    Unlowered, Value, const_bits, imm, literal, to_u32,
};
use cyallo_mir::MirAlloc;

impl<'a, A: MirAlloc> BodyLowerer<'_, 'a, A> {
    /// Writes a constant into `dest`.
    pub(in crate::lower) fn constant(
        &mut self,
        constant: &Constant<A>,
        dest: &Regs,
    ) -> Result<(), Unlowered> {
        match constant {
            Constant::Unit => Ok(()),
            Constant::Text { value, utf16 } => {
                if *dest.scalars != FAT_REF {
                    return Err(Unlowered::Rvalue(Built::TextByValue));
                }
                let (at, len) = self.driver.text(value, *utf16);
                self.asm
                    .emit(Op::AddrData, &[Arg::Reg(dest.first), Arg::Imm(imm(at))]);
                self.asm.load(dest.first + 1, len);
                Ok(())
            }
            Constant::Lit {
                kind: LitKind::Int,
                text,
                ..
            } if dest.scalar() == Some(Scalar::Int) => {
                let value =
                    crate::lower::int::parse(text).ok_or(Unlowered::Rvalue(Built::Literal))?;
                self.int_constant(dest.first, &value);
                Ok(())
            }
            Constant::Lit { kind, text, .. } => {
                let Some(scalar) = dest.scalar() else {
                    return Err(Unlowered::Rvalue(Built::CompoundLiteral));
                };
                let bits = literal(*kind, text, scalar).ok_or(Unlowered::Rvalue(Built::Literal))?;
                self.asm.load(dest.first, bits);
                Ok(())
            }
            Constant::Const(def) => {
                let value = self.const_value(*def)?;
                let ty = self.const_ty(*def)?;
                let mut next = 0;
                self.const_registers(value, &ty, dest, &mut next)?;
                // A value of another shape than its destination.
                if next == dest.scalars.len() {
                    Ok(())
                } else {
                    Err(Unlowered::Const)
                }
            }
            Constant::Routine(def, _) => self.routine_item(*def, dest),
            Constant::Param {
                def,
                index,
                generic: false,
            } => match (self.subst.consts.get(&(*def, *index)), dest.scalar()) {
                // Any value, laid out as a `const` item's is.
                (Some(CArg::Const(value)), _) => {
                    let value = value.clone();
                    let ty = self.const_param_ty(*def, *index)?;
                    let mut next = 0;
                    self.const_registers(value.value(), &ty, dest, &mut next)?;
                    if next == dest.scalars.len() {
                        Ok(())
                    } else {
                        Err(Unlowered::Const)
                    }
                }
                // A type-building `fn`'s type parameter, run while
                // checking (Q44.8).
                (Some(&CArg::Type(ty)), Some(Scalar::Word)) => {
                    self.asm
                        .load(dest.first, crate::lower::type_value::handle(ty));
                    Ok(())
                }
                _ => Err(Unlowered::Rvalue(Built::ConstParamOfType)),
            },
            // A generic value, as `N` in `[N: usize]`, found from the
            // length of an array passed.
            Constant::Param {
                def,
                index,
                generic: true,
            } => match (self.subst.values.get(&(*def, *index)), dest.scalar()) {
                (Some(&value), Some(_)) => {
                    self.asm.load(dest.first, value);
                    Ok(())
                }
                _ => Err(Unlowered::Rvalue(Built::ValueParam)),
            },
            Constant::ConstArg(..) => Err(Unlowered::Rvalue(Built::ConstArgHere)),
            Constant::Type(ty) if self.types.checking && dest.scalar() == Some(Scalar::Word) => {
                self.type_constant(dest.first, *ty)
            }
            Constant::Type(_) => Err(Unlowered::Rvalue(Built::TypeValue)),
            Constant::Variant { .. } => Err(Unlowered::Rvalue(Built::VariantConstructor)),
            Constant::Error => Err(Unlowered::Rvalue(Built::ErrorExpr)),
        }
    }

    /// The type of the `index`-th parameter of `def`, a `const` one, in the
    /// instance being lowered.
    pub(in crate::lower) fn const_param_ty(
        &self,
        def: DefId,
        index: u32,
    ) -> Result<CTy, Unlowered> {
        let sig = self.types.analysis.types.routines.get(&def);
        match sig.and_then(|sig| sig.params.get(index as usize)) {
            Some(&cyallo_air::types::ParamSig::Const { ty, .. }) => {
                Ok(self.types.concrete(ty, &self.subst))
            }
            _ => Err(Unlowered::Rvalue(Built::ConstParamOfType)),
        }
    }

    /// What checking evaluated the `const` `def` to.
    pub(super) fn const_value<'v>(&self, def: DefId) -> Result<&'v Value, Unlowered>
    where
        'a: 'v,
    {
        let types = self.types;
        types
            .analysis
            .types
            .const_values
            .get(&def)
            .ok_or(Unlowered::Unevaluated(def))
    }

    /// The type of the `const` `def`.
    pub(super) fn const_ty(&self, def: DefId) -> Result<CTy, Unlowered> {
        let types = self.types;
        let ty = types
            .analysis
            .types
            .const_types
            .get(&def)
            .ok_or(Unlowered::Const)?;
        Ok(types.concrete(*ty, &crate::lower::Subst::default()))
    }

    /// Writes `value`, of type `ty`, into the registers of `dest` from
    /// `next` on.
    pub(super) fn const_registers(
        &mut self,
        value: &Value,
        ty: &CTy,
        dest: &Regs,
        next: &mut usize,
    ) -> Result<(), Unlowered> {
        let types = self.types;
        match value {
            Value::Unit => Ok(()),
            Value::Tuple(items) => {
                let CTy::Tuple(tys) = ty else {
                    return Err(Unlowered::Const);
                };
                items
                    .iter()
                    .zip(tys.iter())
                    .try_for_each(|(item, t)| self.const_registers(item, t, dest, next))
            }
            Value::Record(items) => {
                let Some(CTy::Shape(_, fields)) = types.expand(ty) else {
                    return Err(Unlowered::Const);
                };
                items
                    .iter()
                    .zip(fields.iter())
                    .try_for_each(|(item, (_, t))| self.const_registers(item, t, dest, next))
            }
            Value::Variant { index, payload } => {
                // As wide as the widest variant, whichever this is.
                let width = types.layout(ty).map_err(Unlowered::Type)?.len();
                let first = dest.first + to_u32(*next);
                let tag = types.tag(ty).map_err(Unlowered::Type)?;
                tag.set_registers(&mut self.asm, first, *index)?;
                let (at, payload_ty) = types.payload(ty, *index).map_err(Unlowered::Type)?;
                let mut inner = *next + at;
                self.const_registers(payload, &payload_ty, dest, &mut inner)?;
                *next += width;
                Ok(())
            }
            Value::Int { value, .. } if dest.scalars.get(*next) == Some(&Scalar::Int) => {
                self.int_constant(dest.first + to_u32(*next), value);
                *next += 1;
                Ok(())
            }
            _ => {
                let scalar = *dest.scalars.get(*next).ok_or(Unlowered::Const)?;
                let bits = const_bits(value, scalar).ok_or(Unlowered::Const)?;
                self.asm.load(dest.first + to_u32(*next), bits);
                *next += 1;
                Ok(())
            }
        }
    }

    /// Writes `value`, of type `ty`, into memory at `ptr + offset`.
    pub(in crate::lower) fn const_in_memory(
        &mut self,
        ptr: u32,
        offset: i64,
        ty: &CTy,
        value: &Value,
    ) -> Result<(), Unlowered> {
        let types = self.types;
        let mark = self.scratch;
        match value {
            Value::Unit => {}
            Value::Tuple(items) => {
                for (i, item) in (0u32..).zip(items) {
                    let (at, t) = types.mem_element(ty, i).map_err(Unlowered::Type)?;
                    self.const_in_memory(ptr, offset + imm(at), &t, item)?;
                }
            }
            Value::Array(items) => {
                let array = types.array(ty).map_err(Unlowered::Type)?;
                for (i, item) in (0u64..).zip(items) {
                    let at = offset + imm(i * array.stride);
                    self.const_in_memory(ptr, at, &array.elem, item)?;
                }
            }
            Value::Record(items) => {
                let Some(CTy::Shape(_, fields)) = types.expand(ty) else {
                    return Err(Unlowered::Const);
                };
                for (item, (name, _)) in items.iter().zip(fields.iter()) {
                    let (at, t) = types.mem_field(ty, *name).map_err(Unlowered::Type)?;
                    self.const_in_memory(ptr, offset + imm(at), &t, item)?;
                }
            }
            Value::Variant { index, payload } => {
                let tag = self.scratch(1);
                types.tag(ty).map_err(Unlowered::Type)?.set_memory(
                    &mut self.asm,
                    ptr,
                    offset,
                    *index,
                    tag,
                );
                let (at, t) = types.mem_payload(ty, *index).map_err(Unlowered::Type)?;
                self.const_in_memory(ptr, offset + imm(at), &t, payload)?;
            }
            _ => {
                let scalars = types.layout(ty).map_err(Unlowered::Type)?;
                let regs = Regs {
                    first: self.scratch(scalars.len()),
                    scalars,
                };
                self.const_registers(value, ty, &regs, &mut 0)?;
                self.transfer(Dir::Store, regs.first, ptr, offset, ty)?;
            }
        }
        // As for an aggregate, a long array takes no more scratch than one
        // item.
        self.scratch = mark;
        Ok(())
    }
}
