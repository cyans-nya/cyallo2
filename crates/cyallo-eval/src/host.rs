//! The host routines code run while checking calls: deciding things about
//! type values from the type table (Q44.8), and `core`'s routines that
//! take or give one, as `core::marker::without` (Q34.4).

use cyallo_air::AnalysisRef;
use cyallo_air::lang::LangItems;
use cyallo_air::res::{Local, Res};
use cyallo_air::resolve::Resolution;
use cyallo_air::types::{Expansion, GivenUp, TyArg, TyId, TyKind, TypeTable, Written, children};
use cyallo_bytecode::lower::type_value::{
    DESCRIPTION_HEADER, TYPE_EQ, TypeWord, decode, given_up, with_given_up,
};
use cyallo_interp::{Memory, Runtime, RuntimeRoutine, Trap};

/// How many aliases are followed, and how deeply a type is searched,
/// before giving up.
const MAX_DEPTH: u32 = 64;

/// The id [`TYPE_EQ`] is known by.
const EQ: u32 = 0;

/// `core::marker::without(t, m)`: the type value `t` with the marker `m`
/// given up, as a header would give it up.
const WITHOUT: &str = "core::marker::without";

/// The id [`WITHOUT`] is known by.
const GIVE_UP: u32 = 1;

/// What answers the routines; it reads the type table checking has built
/// so far.
pub(crate) struct Host<'a> {
    types: &'a TypeTable,
    resolution: &'a Resolution,
    lang: &'a LangItems,
}

impl<'a> Host<'a> {
    pub(crate) fn new(analysis: AnalysisRef<'a>) -> Self {
        Self {
            types: analysis.types,
            resolution: analysis.resolution,
            lang: analysis.lang,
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
                TyKind::Apply { .. } | TyKind::InRange { .. } => {
                    match self.types.expansions.get(&ty) {
                        Some(Expansion::Alias(to)) => *to,
                        _ => return ty,
                    }
                }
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
            | TyKind::SelfTy(_)
            | TyKind::Var(_)
            | TyKind::Deferred(..)
            | TyKind::Inline(..)
            | TyKind::Unknown
            | TyKind::Error => true,
            TyKind::Array { len, .. } => self.names_param(*len),
            TyKind::InRange { start, end, .. } => [start, end]
                .into_iter()
                .flatten()
                .any(|&w| self.names_param(w)),
            TyKind::Apply { args, .. } => args.iter().any(|a| match a {
                TyArg::Value(w) => self.names_param(*w),
                _ => false,
            }),
            _ => false,
        };
        here || children(kind).any(|t| self.open(t, depth + 1))
    }

    /// True if `written` names a `const` parameter, whose value a type
    /// has only per instance, or computes from one (Q44.10).
    fn names_param(&self, written: Written) -> bool {
        if self.types.reads_params.contains_key(&written) {
            return true;
        }
        let res = match written {
            Written::Expr(file, expr) => self.resolution.exprs.get(&(file, expr)),
            Written::Path(file, ty) => self.resolution.types.get(&(file, ty)),
            Written::Count(_) => None,
            // Open while its arguments are: then it has no value.
            Written::Applied(_) => return !self.types.values.contains_key(&written),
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
        matches!(
            kind,
            TyKind::Apply { .. } | TyKind::Const(_) | TyKind::InRange { .. }
        ) || children(kind).any(|t| self.has_call(t, depth + 1))
    }

    /// `without(ty, marker)`: the type value `ty` with the marker
    /// `marker`, a constraint value, given up too (Q34.4). `ty` must be a
    /// record, object, view or enum written in place: a named type's
    /// promises belong to its own header.
    fn give_up(&self, memory: &Memory<'_>, ty: u64, marker: u64) -> Result<u64, Trap> {
        let not_marker = Trap::Refused(
            "`without` gives up `Plain`, `Owned`, `Send` or `Sync`, and this isn't one",
        );
        let TypeWord::Handle(marker) = decode(marker) else {
            return Err(not_marker);
        };
        let marker = self.unalias(marker);
        let name = match self.types.kind(marker) {
            TyKind::Named(def) | TyKind::Const(def) => GivenUp::MARKERS
                .into_iter()
                .find(|&name| self.lang.decls.get(&name) == Some(def)),
            TyKind::Param { .. } | TyKind::ConstParam { .. } => return Err(Trap::Undecided),
            _ => None,
        };
        let name = name.ok_or(not_marker)?;
        // What the type is: a description's is the type as written, with
        // the `fn`'s parameters still in it.
        let written = match decode(ty) {
            TypeWord::Handle(t) => t,
            TypeWord::Built(at) => {
                let words = description(memory, at)?;
                match words.first().map(|&w| decode(w)) {
                    Some(TypeWord::Handle(t)) => t,
                    _ => return Err(Trap::BadAddress),
                }
            }
        };
        match self.types.kind(written) {
            TyKind::Shape { .. } | TyKind::Enum(..) => {}
            // Known once the parameter's argument is in: AIR checks it
            // when the run gives the type back.
            TyKind::Param { .. } | TyKind::ConstParam { .. } => {}
            _ => {
                return Err(Trap::Refused(
                    "`without` gives up a marker only on a record, object, view or enum written in place: a named type gives it up in its own header",
                ));
            }
        }
        let had = GivenUp::from_bits(given_up(ty));
        Ok(with_given_up(ty, had.with(name).bits()))
    }

    /// True if the type values `a` and `b` are the same type.
    fn same_words(&self, memory: &Memory<'_>, a: u64, b: u64) -> Result<bool, Trap> {
        // Giving up a marker makes another type.
        if given_up(a) != given_up(b) {
            return Ok(false);
        }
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
        let id = match path {
            TYPE_EQ => EQ,
            WITHOUT => GIVE_UP,
            _ => return None,
        };
        Some(RuntimeRoutine {
            id,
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
            (GIVE_UP, &[ty, marker], [result]) => {
                *result = self.give_up(memory, ty, marker)?;
                Ok(())
            }
            _ => Err(Trap::Host),
        }
    }
}
