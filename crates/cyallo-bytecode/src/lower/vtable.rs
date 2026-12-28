//! Trait objects: a reference to `dyn Trait` is the value's address and
//! the index of a vtable, which lists a function for each of the object's
//! methods. A vtable is built once for each concrete type and trait
//! object, so two references to the same type seen as the same object
//! hold the same index, which is how `as?` finds the type again.
//!
//! The methods are laid out in the order of the object's traits, each
//! trait's supertraits after it, each trait once; a trait's methods in the
//! order it writes them. A call through the object finds its slot by the
//! same order.

use cyallo_hir::LangDecl;
use cyallo_mir::MirAlloc;
use std::collections::HashMap;
use std::sync::Arc;

use cyallo_air::DefId;
use cyallo_air::types::TyKind;
use cyallo_hir::hir::{BinaryOp, ItemKind};
use cyallo_mir::mir::Operand;

use super::body::{BodyLowerer, operand_ty};
use super::cty::{CTy, Types};
use super::gc::OWNS_NOTHING;
use super::layout::Scalar;
use super::ops::to_u32;
use super::owned::{NONE, SOME};
use super::place::Regs;
use super::unlowered::Built;
use super::{Driver, Unlowered};

/// How deep supertraits are followed.
const MAX_SUPERTRAITS: usize = 256;

/// The vtables, as the module has them: the functions of each.
type Tables = Box<[Box<[u32]>]>;

/// The vtables built so far.
#[derive(Default)]
pub(super) struct Vtables {
    tables: Vec<Box<[u32]>>,
    /// For each table, the list of what the routine value's record of
    /// captures owns; empty for a trait object's.
    captures: Vec<u32>,
    index: HashMap<(CTy, CTy), u32>,
    /// The vtables of routine values, by the function that is their code
    /// and the record of captures they own.
    routines: HashMap<(u32, Option<CTy>), u32>,
}

impl Vtables {
    /// The tables, and each one's captures, for the module.
    pub(super) fn into_module(self) -> (Tables, Box<[u32]>) {
        (
            self.tables.into_boxed_slice(),
            self.captures.into_boxed_slice(),
        )
    }
}

/// The methods of a trait object with the traits `traits`, in vtable
/// order.
pub(super) fn slots(types: Types<'_>, traits: &[DefId]) -> Vec<DefId> {
    let mut seen: Vec<DefId> = Vec::new();
    let mut work: Vec<DefId> = traits.iter().rev().copied().collect();
    while let Some(t) = work.pop() {
        if seen.contains(&t) || seen.len() > MAX_SUPERTRAITS {
            continue;
        }
        seen.push(t);
        // Last first, so the first is taken next.
        work.extend(
            cyallo_air::scope::trait_supertraits(types.program, t)
                .iter()
                .rev()
                .filter_map(|&written| types.analysis.types.of(t.file, written))
                .filter_map(|ty| match types.analysis.types.kind(ty) {
                    TyKind::Named(d) | TyKind::Apply { def: d, .. } => Some(*d),
                    _ => None,
                }),
        );
    }
    let mut out = Vec::new();
    for t in seen {
        let hir = &types.program.file(t.file).hir;
        for name in cyallo_air::scope::trait_members(types.program, t) {
            let Some(item) = cyallo_air::scope::trait_member(types.program, t, name) else {
                continue;
            };
            let member = DefId { file: t.file, item };
            if matches!(hir.item(item).kind, ItemKind::Routine(_))
                && types.analysis.types.is_dyn_method(member)
            {
                out.push(member);
            }
        }
    }
    out
}

impl<A: MirAlloc> Driver<'_, A> {
    /// The vtable of a routine value whose code is the function `call`, and
    /// which owns a record of captures of type `env`, if it has any.
    pub(super) fn routine_vtable(
        &mut self,
        call: u32,
        env: Option<&CTy>,
    ) -> Result<u32, Unlowered> {
        let key = (call, env.cloned());
        if let Some(&at) = self.vtables.routines.get(&key) {
            return Ok(at);
        }
        let drop = self.helper(super::Helper::EnvDrop(env.cloned()))?;
        let owned = match env {
            Some(env) => self
                .gc_types
                .owned(self.types, env)
                .map_err(Unlowered::Type)?,
            None => OWNS_NOTHING,
        };
        let at = to_u32(self.vtables.tables.len());
        self.vtables.captures.push(owned);
        self.vtables.tables.push(Box::new([call, drop]));
        self.vtables.routines.insert(key, at);
        Ok(at)
    }

    /// The index of the vtable of `concrete` seen as `object`, a
    /// `CTy::Dyn`, built if it isn't yet.
    pub(super) fn vtable(&mut self, concrete: &CTy, object: &CTy) -> Result<u32, Unlowered> {
        let key = (concrete.clone(), object.clone());
        if let Some(&at) = self.vtables.index.get(&key) {
            return Ok(at);
        }
        let CTy::Dyn(traits) = object else {
            return Err(Unlowered::Rvalue(Built::TraitObjectKind));
        };
        let mut table = Vec::new();
        for member in slots(self.types, traits) {
            let (def, subst) = self.index.resolve_for(self.types, member, concrete)?;
            table.push(self.request(def, subst)?);
        }
        let at = to_u32(self.vtables.tables.len());
        self.vtables.captures.push(OWNS_NOTHING);
        self.vtables.tables.push(table.into_boxed_slice());
        self.vtables.index.insert(key, at);
        Ok(at)
    }
}

impl<A: MirAlloc> BodyLowerer<'_, '_, A> {
    /// `&p` seen as `&dyn Trait`: the address, then the vtable's index.
    pub(super) fn coerce_dyn(
        &mut self,
        dest: &Regs,
        ty: &CTy,
        operand: &Operand<A>,
    ) -> Result<(), Unlowered> {
        let (concrete, object) = self.dyn_parts(operand, ty)?;
        let vtable = self.driver.vtable(&concrete, &object)?;
        let src = self.operand(operand, &[Scalar::Word])?;
        self.copy(dest.first, src.first, 1);
        self.asm.load(dest.first + 1, u64::from(vtable));
        Ok(())
    }

    /// `d as? &P` on a reference to a trait object: `Some(&P)` when the
    /// vtable is `P`'s for that object, else `None`.
    pub(super) fn downcast(
        &mut self,
        dest: &Regs,
        ty: &CTy,
        operand: &Operand<A>,
    ) -> Result<(), Unlowered> {
        let source = operand_ty(self.types, &self.tys, operand);
        let CTy::Ref { inner: object, .. } = &source else {
            return Err(Unlowered::Rvalue(Built::CheckedCast));
        };
        if !matches!(**object, CTy::Dyn(_)) {
            return Err(Unlowered::Rvalue(Built::CheckedCast));
        }
        let Some(CTy::Ref { inner: target, .. }) = self.some_of(ty) else {
            return Err(Unlowered::Rvalue(Built::CheckedCast));
        };
        let vtable = self.driver.vtable(&target, object)?;
        let fat = self.operand(operand, &super::layout::FAT_REF)?;
        let want = self.scratch(1);
        self.asm.load(want, u64::from(vtable));
        let differ = self.scratch(1);
        self.emit_binary(differ, BinaryOp::Ne, Scalar::U64, fat.first + 1, want)?;
        let tag = self.types.tag(ty).map_err(Unlowered::Type)?;
        tag.set_registers(&mut self.asm, dest.first, SOME)?;
        let (at, _) = self.types.payload(ty, SOME).map_err(Unlowered::Type)?;
        self.copy(dest.first + to_u32(at), fat.first, 1);
        tag.set_registers_if(&mut self.asm, dest.first, NONE, differ)
    }

    /// The type behind the reference `operand` is, and the trait object
    /// `ty`, a reference to one, sees it as.
    fn dyn_parts(&self, operand: &Operand<A>, ty: &CTy) -> Result<(CTy, CTy), Unlowered> {
        let source = operand_ty(self.types, &self.tys, operand);
        match (source, ty) {
            (
                CTy::Ref {
                    inner: concrete, ..
                },
                CTy::Ref { inner: object, .. },
            ) if matches!(**object, CTy::Dyn(_)) => {
                Ok((Arc::unwrap_or_clone(concrete), (**object).clone()))
            }
            _ => Err(Unlowered::Rvalue(Built::TraitObjectKind)),
        }
    }

    /// What `Some` holds in `ty`, an `Option`.
    fn some_of(&self, ty: &CTy) -> Option<CTy> {
        let lang_option = self.types.analysis.lang.decl(LangDecl::Option);
        match ty {
            CTy::Apply(def, args) if Some(*def) == lang_option => match args.first() {
                Some(super::cty::CArg::Ty(t)) => Some(t.clone()),
                _ => None,
            },
            _ => None,
        }
    }
}
