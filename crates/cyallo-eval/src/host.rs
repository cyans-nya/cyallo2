//! The host routines code run while checking calls: deciding things about
//! type values from the type table (Q44.8).

use cyallo_air::AnalysisRef;
use cyallo_air::res::{Local, Res};
use cyallo_air::resolve::Resolution;
use cyallo_air::types::{Expansion, TyArg, TyId, TyKind, TypeTable, Written, children};
use cyallo_bytecode::lower::type_value::{DESCRIPTION_HEADER, TYPE_EQ, TypeWord, decode};
use cyallo_interp::{Memory, Runtime, RuntimeRoutine, Trap};

/// How many aliases are followed, and how deeply a type is searched,
/// before giving up.
const MAX_DEPTH: u32 = 64;

/// The id [`TYPE_EQ`] is known by.
const EQ: u32 = 0;

/// What answers the routines; it reads the type table checking has built
/// so far.
pub(crate) struct Host<'a> {
    types: &'a TypeTable,
    resolution: &'a Resolution,
}

impl<'a> Host<'a> {
    pub(crate) fn new(analysis: AnalysisRef<'a>) -> Self {
        Self {
            types: analysis.types,
            resolution: analysis.resolution,
        }
    }

    /// True if `a` and `b` are the same type; [`Trap::Undecided`] if that
    /// isn't known yet.
    fn same(&self, a: TyId, b: TyId) -> Result<bool, Trap> {
        let (a, b) = (self.unalias(a), self.unalias(b));
        if self.open(a, 0) || self.open(b, 0) {
            return Err(Trap::Undecided);
        }
        if a == b {
            return Ok(true);
        }
        // Types are hash-consed, so two different ids are different types,
        // unless an alias inside one hides it.
        if self.has_call(a, 0) || self.has_call(b, 0) {
            return Err(Trap::Undecided);
        }
        Ok(false)
    }

    /// `ty` with the aliases it is followed.
    fn unalias(&self, mut ty: TyId) -> TyId {
        for _ in 0..MAX_DEPTH {
            ty = match self.types.kind(ty) {
                TyKind::Apply { .. } => match self.types.expansions.get(&ty) {
                    Some(Expansion::Alias(to)) => *to,
                    _ => return ty,
                },
                TyKind::Const(def) => match self.types.computed.get(def) {
                    Some(&to) => to,
                    None => return ty,
                },
                _ => return ty,
            };
        }
        ty
    }

    /// True if `ty` has something in it whose type isn't known while
    /// checking: a generic parameter, or a value parameter's value.
    fn open(&self, ty: TyId, depth: u32) -> bool {
        if depth > MAX_DEPTH {
            return true;
        }
        let kind = self.types.kind(ty);
        let here = match kind {
            TyKind::Param { .. }
            | TyKind::ConstParam { .. }
            | TyKind::SelfTy
            | TyKind::Var(_)
            | TyKind::Deferred(..)
            | TyKind::Inline(..)
            | TyKind::Unknown
            | TyKind::Error => true,
            TyKind::Array { len, .. } => self.names_param(*len),
            TyKind::Apply { args, .. } => args.iter().any(|a| match a {
                TyArg::Value(w) => self.names_param(*w),
                _ => false,
            }),
            _ => false,
        };
        here || children(kind).any(|t| self.open(t, depth + 1))
    }

    /// True if `written` names a `const` parameter, whose value a type
    /// has only per instance.
    fn names_param(&self, written: Written) -> bool {
        let res = match written {
            Written::Expr(file, expr) => self.resolution.exprs.get(&(file, expr)),
            Written::Path(file, ty) => self.resolution.types.get(&(file, ty)),
            Written::Count(_) => None,
        };
        matches!(res, Some(Res::Local(Local::ConstParam { .. })))
    }

    /// True if `ty` has a call or a computed type in it, which may be an
    /// alias.
    fn has_call(&self, ty: TyId, depth: u32) -> bool {
        if depth > MAX_DEPTH {
            return true;
        }
        let kind = self.types.kind(ty);
        matches!(kind, TyKind::Apply { .. } | TyKind::Const(_))
            || children(kind).any(|t| self.has_call(t, depth + 1))
    }

    /// True if the type values `a` and `b` are the same type.
    fn same_words(&self, memory: &Memory<'_>, a: u64, b: u64) -> Result<bool, Trap> {
        match (decode(a), decode(b)) {
            (TypeWord::Handle(a), TypeWord::Handle(b)) => self.same(a, b),
            // Two types built the same way, from the same arguments.
            (TypeWord::Built(a), TypeWord::Built(b)) => {
                let (a, b) = (description(memory, a)?, description(memory, b)?);
                if a == b {
                    Ok(true)
                } else {
                    Err(Trap::Undecided)
                }
            }
            _ => Err(Trap::Undecided),
        }
    }
}

/// The words of the description at `at`.
fn description(memory: &Memory<'_>, at: u64) -> Result<Vec<u64>, Trap> {
    let word = size_of::<u64>() as u64;
    let header = memory.bytes(at, word * DESCRIPTION_HEADER as u64)?;
    let count = header
        .get(size_of::<u64>()..)
        .and_then(|c| <[u8; 8]>::try_from(c).ok())
        .map(u64::from_le_bytes)
        .ok_or(Trap::BadAddress)?;
    let len = count
        .checked_add(DESCRIPTION_HEADER as u64)
        .and_then(|n| n.checked_mul(word))
        .ok_or(Trap::BadAddress)?;
    let bytes = memory.bytes(at, len)?;
    let (words, _) = bytes.as_chunks::<{ size_of::<u64>() }>();
    Ok(words.iter().copied().map(u64::from_le_bytes).collect())
}

impl Runtime for Host<'_> {
    fn find(&self, path: &str) -> Option<RuntimeRoutine> {
        (path == TYPE_EQ).then_some(RuntimeRoutine {
            id: EQ,
            params: 2,
            returns: 1,
        })
    }

    fn call(
        &mut self,
        id: u32,
        memory: &Memory<'_>,
        args: &[u64],
        out: &mut [u64],
    ) -> Result<(), Trap> {
        match (id, args, out) {
            (EQ, &[a, b], [result]) => {
                *result = u64::from(self.same_words(memory, a, b)?);
                Ok(())
            }
            _ => Err(Trap::Host),
        }
    }
}
