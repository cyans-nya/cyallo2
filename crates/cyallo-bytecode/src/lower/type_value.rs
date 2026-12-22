//! A `type` value in code run while checking (Q44.4, Q44.8): one word.
//!
//! A type AIR already has, an argument or one written whole in the body,
//! is a handle: its [`TyId`] shifted left once, with the low bit set. A
//! type the body builds from its parameters points to a description in
//! the module's read-only data, so is even: the type as the body writes
//! it (a handle), how many words follow, then the word each of the `fn`'s
//! parameters ran with, in order. AIR puts those in and interns the type.
//!
//! Deciding something about types, as `T == u8`, calls the host's
//! [`TYPE_EQ`], which reads the type table: the interpreter itself knows
//! nothing of types. So does any routine of `core` that takes or gives a
//! type value, as `core::marker::without`: the host provides it.
//!
//! The top byte holds the markers given up on the type, a bit for each
//! (Q34.4): a host routine sets them, and AIR applies them once the run
//! gives the type back. Neither a handle nor an address reaches that
//! byte.

use cyallo_air::DefId;
use cyallo_air::prim::Prim;
use cyallo_air::res::{Local, Res};
use cyallo_air::types::TyId;
use cyallo_air::types::{TyArg, TyKind, Written};
use cyallo_hir::hir::BinaryOp;
use cyallo_mir::MirAlloc;
use cyallo_mir::mir::{BodyOwner, Constant, Operand};

use super::IntrinsicStub;
use super::Unlowered;
use super::body::{BodyLowerer, operand_ty};
use super::cty::{CArg, CTy, Types};
use super::layout::Scalar;
use super::ops::to_u32;
use super::place::Regs;
use super::unlowered::Built;
use crate::encode::Arg;
use crate::op::Op;

/// The host routine that compares two type values: it gives 1 if they are
/// the same type, 0 if not, and stops the run if either has a generic
/// parameter in it.
pub const TYPE_EQ: &str = "check::type_eq";

/// Where the given-up markers' bits start in a type value's word.
const GIVEN_UP_SHIFT: u32 = 56;

/// The words a description holds before its parameters' words: the type
/// as written, and how many words follow.
pub const DESCRIPTION_HEADER: usize = 2;

/// The tag bit of a handle.
const HANDLE: u64 = 1;

/// The word of the type `ty`.
pub fn handle(ty: TyId) -> u64 {
    (u64::from(ty.to_raw()) << 1) | HANDLE
}

/// What a type value's word is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypeWord {
    /// A type AIR has.
    Handle(TyId),
    /// The address of a description of a type the run built.
    Built(u64),
}

/// The markers given up on the type value `word`, as
/// [`cyallo_air::types::GivenUp::bits`] makes them.
pub fn given_up(word: u64) -> u8 {
    (word >> GIVEN_UP_SHIFT) as u8
}

/// `word` with the markers `bits` given up instead.
pub fn with_given_up(word: u64, bits: u8) -> u64 {
    (word & ((1 << GIVEN_UP_SHIFT) - 1)) | (u64::from(bits) << GIVEN_UP_SHIFT)
}

/// What `word` is, apart from the markers given up on it.
pub fn decode(word: u64) -> TypeWord {
    let word = with_given_up(word, 0);
    if word & HANDLE == HANDLE {
        TypeWord::Handle(TyId::from_raw(u32::try_from(word >> 1).unwrap_or(u32::MAX)))
    } else {
        TypeWord::Built(word)
    }
}

/// How a description's start is aligned: as a heap block's, so its
/// address is even.
const DESCRIPTION_ALIGN: usize = 16;

/// How deeply a type is searched for parameters.
const MAX_DEPTH: u32 = 64;

/// The stub of [`TYPE_EQ`].
const EQ: IntrinsicStub = IntrinsicStub {
    path: TYPE_EQ,
    params: 2,
    returns: 1,
    host: true,
};

impl<A: MirAlloc> BodyLowerer<'_, '_, A> {
    /// Puts the value of the type `ty`, written in the body, in register
    /// `dst`: a handle, or, if it has the parameters of the type-building
    /// `fn` being lowered in it, a description of it with the words they
    /// were given.
    pub(super) fn type_constant(&mut self, dst: u32, ty: TyId) -> Result<(), Unlowered> {
        let types = self.types;
        let def = match self.body().owner {
            BodyOwner::Routine(def) if uses_params(types, ty, def, 0) => def,
            _ => {
                self.asm.load(dst, handle(ty));
                return Ok(());
            }
        };
        let count = types
            .analysis
            .types
            .routines
            .get(&def)
            .map_or(0, |sig| sig.params.len());
        let mut words = Vec::with_capacity(DESCRIPTION_HEADER + count);
        words.extend([handle(ty), count as u64]);
        for i in 0..count {
            words.push(match self.subst.consts.get(&(def, to_u32(i))) {
                Some(CArg::Type(t)) => handle(*t),
                // Equal values share an address, so the words of two types
                // built from them are equal exactly when the values are.
                Some(CArg::Const(v)) => self.driver.intern(&v.encode(), 1),
                Some(CArg::Ty(_) | CArg::Region) | None => 0,
            });
        }
        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        let at = self.driver.intern(&bytes, DESCRIPTION_ALIGN);
        let at = i64::try_from(at).map_err(|_| Unlowered::TooLarge)?;
        self.asm.emit(Op::AddrData, &[Arg::Reg(dst), Arg::Imm(at)]);
        Ok(())
    }

    /// True if `operand` is a type value.
    pub(super) fn is_type_value(&self, operand: &Operand<A>) -> bool {
        match operand {
            Operand::Constant(Constant::Type(_)) => true,
            Operand::Constant(Constant::Param {
                def,
                index,
                generic: false,
            }) => matches!(self.subst.consts.get(&(*def, *index)), Some(CArg::Type(_))),
            _ => matches!(
                operand_ty(self.types, &self.tys, operand),
                CTy::Prim(Prim::Type | Prim::Constraint)
            ),
        }
    }

    /// `dest = left op right` on two type values: the host says whether
    /// they are the same type.
    pub(super) fn type_binary(
        &mut self,
        dest: &Regs,
        op: BinaryOp,
        left: &Operand<A>,
        right: &Operand<A>,
    ) -> Result<(), Unlowered> {
        if !matches!(op, BinaryOp::Eq | BinaryOp::Ne) {
            return Err(Unlowered::Rvalue(Built::TypeOperator));
        }
        let window = self.int_call(EQ, &[(left, Scalar::Word), (right, Scalar::Word)])?;
        if op == BinaryOp::Eq {
            self.copy(dest.first, window, 1);
            return Ok(());
        }
        let zero = self.scratch(1);
        self.asm.load(zero, 0);
        self.emit_binary(dest.first, BinaryOp::Eq, Scalar::U64, window, zero)
    }
}

/// True if `ty` has a parameter of the routine `def` in it: a type
/// parameter, or a value parameter as an array's length or a call's
/// argument.
fn uses_params(types: Types<'_>, ty: TyId, def: DefId, depth: u32) -> bool {
    if depth > MAX_DEPTH {
        return false;
    }
    let kind = types.analysis.types.kind(ty);
    let names = |written: &Written| names_param(types, *written, def);
    let here = match kind {
        TyKind::ConstParam { def: d, .. } => *d == def,
        TyKind::Array { len, .. } => names(len),
        TyKind::Apply { args, .. } => args.iter().any(|a| match a {
            TyArg::Value(w) => names(w),
            _ => false,
        }),
        _ => false,
    };
    here || cyallo_air::types::children(kind).any(|t| uses_params(types, t, def, depth + 1))
}

/// True if `written` names a value parameter of `def`, or computes from
/// one, as `N as usize` does: either is filled in for each call (Q44.10).
fn names_param(types: Types<'_>, written: Written, def: DefId) -> bool {
    if types.analysis.types.reads_params.get(&written) == Some(&def) {
        return true;
    }
    let resolution = types.analysis.resolution;
    let res = match written {
        Written::Expr(file, expr) => resolution.exprs.get(&(file, expr)),
        Written::Path(file, ty) => resolution.types.get(&(file, ty)),
        Written::Count(_) | Written::Applied(_) => None,
    };
    matches!(res, Some(&Res::Local(Local::ConstParam { def: d, .. })) if d == def)
}
