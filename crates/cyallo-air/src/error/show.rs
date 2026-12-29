//! How each [`AirError`] is located and written.

use super::{AirError, FileId, GcRefWhy, LoopKind, Span, Unassignable, fmt};
use crate::program::Program;
use crate::types::TypeTable;
use crate::words::{Shown, Words};

impl AirError {
    /// This error in words, with the `program` that names what it is about
    /// and the `types` it mentions: what `{}` writes. An error from loading
    /// the program mentions no type, so any table will do for it.
    pub fn display<'a>(&'a self, program: &'a Program, types: &'a TypeTable) -> Shown<'a, Self> {
        Shown {
            what: self,
            words: Words { program, types },
        }
    }

    /// Whether this is a warning: something worth fixing that doesn't stop
    /// the program from running.
    pub fn is_warning(&self) -> bool {
        matches!(
            self,
            Self::PrivateInPublic { .. }
                | Self::CapitalBinding { .. }
                | Self::ViewFieldNever { .. }
        )
    }

    /// The file and range the problem is about, if it has one.
    pub fn place(&self) -> Option<(FileId, Span)> {
        match *self {
            Self::ModuleNotFound { file, span, .. }
            | Self::ModuleFileConflict { file, span, .. }
            | Self::DuplicateName { file, span }
            | Self::DuplicateCapture { file, span }
            | Self::NotCaptured { file, span }
            | Self::NoSelf { file, span }
            | Self::NoSelfType { file, span }
            | Self::Ambiguous { file, span }
            | Self::Private { file, span }
            | Self::NotExported { file, span }
            | Self::InlineFieldVisibility { file, span }
            | Self::PrivateInPublic { file, span }
            | Self::CapitalBinding { file, span }
            | Self::InlineNonExhaustive { file, span }
            | Self::InlineImpl { file, span }
            | Self::NotAType { file, span }
            | Self::NotATrait { file, span }
            | Self::ShadowedPrimitive { file, span, .. }
            | Self::ArgumentsOnType { file, span }
            | Self::TypeArgumentCount { file, span, .. }
            | Self::TypeArgumentKind { file, span, .. }
            | Self::TypeAliasCycle { file, span }
            | Self::ConstCycle { file, span }
            | Self::TypeFnNotType { file, span }
            | Self::TypeTooDeep { file, span }
            | Self::TypeFuel { file, span }
            | Self::EvalPanic { file, span, .. }
            | Self::EvalFuel { file, span }
            | Self::EvalTooDeep { file, span }
            | Self::TypeFnNotRun { file, span }
            | Self::TypeMismatch { file, span, .. }
            | Self::ArgumentCount { file, span, .. }
            | Self::NotCallable { file, span, .. }
            | Self::NoField { file, span, .. }
            | Self::NoMethod { file, span, .. }
            | Self::NoInitializer { file, span, .. }
            | Self::DeleteFixed { file, span, .. }
            | Self::AmbiguousMethod { file, span, .. }
            | Self::Impure { file, span, .. }
            | Self::PatternMismatch { file, span, .. }
            | Self::UnsafeCall { file, span }
            | Self::FrozenWrite { file, span, .. }
            | Self::BadGcRef { file, span, .. }
            | Self::Unassignable { file, span, .. }
            | Self::HiddenConversion { file, span, .. }
            | Self::EvalMemory { file, span }
            | Self::DeleteNeedsMut { file, span, .. }
            | Self::MemberKind { file, span, .. }
            | Self::ProcMemberOnPlain { file, span, .. }
            | Self::HiddenField { file, span, .. }
            | Self::CantBuild { file, span, .. }
            | Self::PatternNeedsRest { file, span, .. }
            | Self::MatchNeedsCatchAll { file, span, .. }
            | Self::BoundNotMet { file, span, .. }
            | Self::OverlappingImpls { file, span, .. }
            | Self::AmbiguousImpl { file, span, .. }
            | Self::NoAssociatedType { file, span, .. }
            | Self::AmbiguousAssociatedType { file, span, .. }
            | Self::NotSized { file, span, .. }
            | Self::PlainGcInHeap { file, span, .. }
            | Self::FrozenNotSync { file, span, .. }
            | Self::InfiniteType { file, span, .. }
            | Self::EndlessAssociatedType { file, span }
            | Self::NotImplemented { file, span, .. }
            | Self::MissingMember { file, span, .. }
            | Self::NotAMember { file, span, .. }
            | Self::MemberSignature { file, span, .. }
            | Self::UnconstrainedParam { file, span, .. }
            | Self::MaybeNotSized { file, span }
            | Self::BuildsOtherKind { file, span, .. }
            | Self::UnnamedFieldLifetime { file, span }
            | Self::UndeclaredLifetime { file, span }
            | Self::MarkerImpl { file, span, .. }
            | Self::BadCopy { file, span, .. }
            | Self::CopyHeader { file, span }
            | Self::DynNotImplemented { file, span, .. }
            | Self::DynIncompatible { file, span, .. }
            | Self::DynUnsized { file, span, .. }
            | Self::DynCoercionHere { file, span }
            | Self::DowncastTarget { file, span, .. }
            | Self::DynMethod { file, span, .. }
            | Self::DowncastNever { file, span, .. }
            | Self::DowncastBorrowed { file, span, .. }
            | Self::CopyNotItem { file, span }
            | Self::ViewMissingField { file, span, .. }
            | Self::ViewFieldType { file, span, .. }
            | Self::ViewFieldMayBeMissing { file, span, .. }
            | Self::ViewFieldNever { file, span, .. }
            | Self::ViewOfBorrowed { file, span, .. }
            | Self::MissingFields { file, span, .. }
            | Self::LiteralTooLarge { file, span, .. }
            | Self::ConstTooLarge { file, span, .. }
            | Self::ConstArgumentUnknown { file, span }
            | Self::ParamInType { file, span, .. }
            | Self::UnfixedLiteral { file, span }
            | Self::BadOperand { file, span, .. }
            | Self::NoIndexMut { file, span, .. }
            | Self::BadCast { file, span, .. }
            | Self::NarrowingCast { file, span, .. }
            | Self::NarrowingRange { file, span, .. }
            | Self::RangeBase { file, span, .. }
            | Self::RangeEndOutside { file, span, .. }
            | Self::RangeEndNotInteger { file, span }
            | Self::EmptyRange { file, span }
            | Self::LiteralOutOfRange { file, span, .. }
            | Self::BadCheckedCast { file, span, .. }
            | Self::CheckedNumberCast { file, span, .. }
            | Self::TypeNeeded { file, span }
            | Self::NoVariant { file, span, .. }
            | Self::NoAssociated { file, span, .. }
            | Self::AssociatedConstValue { file, span }
            | Self::VariantNeedsPayload { file, span, .. }
            | Self::NotSpecializable { file, span, .. }
            | Self::PatternMissingFields { file, span, .. }
            | Self::NotAValue { file, span }
            | Self::GenericArgumentCount { file, span, .. }
            | Self::UnknownMarker { file, span }
            | Self::ProjectionInBuiltType { file, span }
            | Self::WithoutNamedType { file, span, .. }
            | Self::NativeOutsideBuiltin { file, span }
            | Self::ReturnOutsideRoutine { file, span }
            | Self::QuestionOutsideRoutine { file, span }
            | Self::ModuleInBlock { file, span }
            | Self::LangOutsideCore { file, span }
            | Self::DuplicateBinding { file, span }
            | Self::NotInEveryAlternative { file, span }
            | Self::BoundDifferently { file, span }
            | Self::Unresolved { file, span }
            | Self::SuperAtRoot { file, span }
            | Self::UnknownLangItem { file, span }
            | Self::DuplicateLangItem { file, span }
            | Self::BreakOutsideLoop { file, span }
            | Self::ContinueOutsideLoop { file, span }
            | Self::UndeclaredLabel { file, span }
            | Self::ContinueToBlock { file, span }
            | Self::BreakWithValueInLoop { file, span, .. }
            | Self::UnlabeledJumpInLabeledBlock { file, span }
            | Self::JumpInWhileCondition { file, span } => Some((file, span)),
            Self::EntryNotFound { .. }
            | Self::Thread(_)
            | Self::Source { .. }
            | Self::MissingLangItem { .. } => None,
        }
    }
}

impl fmt::Display for Shown<'_, AirError> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let words = self.words;
        match self.what {
            AirError::EntryNotFound { path } => write!(f, "cannot read the entry file `{path}`"),
            AirError::Thread(error) => write!(f, "{error}"),
            AirError::Source { path, error } => write!(f, "`{path}`: {error}"),
            AirError::ModuleNotFound { tried, .. } => write!(
                f,
                "module file not found: neither `{}` nor `{}` exists",
                tried[0], tried[1]
            ),
            AirError::ModuleFileConflict { found, .. } => write!(
                f,
                "module is in two files, `{}` and `{}`; remove one",
                found[0], found[1]
            ),
            AirError::DuplicateName { .. } => {
                f.write_str("this name is already defined in this module or block")
            }
            AirError::DuplicateCapture { .. } => f.write_str("this is already captured"),
            AirError::NotCaptured { .. } => {
                f.write_str("this is not in the capture list of the `proc` closure")
            }
            AirError::NoSelf { .. } => {
                f.write_str("there is no `self` here: this routine has no `self` parameter")
            }
            AirError::NoSelfType { .. } => {
                f.write_str("there is no `Self` here: it is the type an `impl` or a trait is for")
            }
            AirError::DuplicateBinding { .. } => {
                f.write_str("this name is already bound by this pattern or parameter list")
            }
            AirError::NotInEveryAlternative { .. } => {
                f.write_str("not every alternative of the or-pattern binds this name")
            }
            AirError::BoundDifferently { .. } => f.write_str(
                "the alternatives bind this name differently: use the same `ref` and `mut` in each",
            ),
            AirError::ModuleInBlock { .. } => f.write_str("a module can't be declared in a block"),
            AirError::LangOutsideCore { .. } => f.write_str("only `core` can bind lang items"),
            AirError::ReturnOutsideRoutine { .. } => {
                f.write_str("`return` outside a routine or closure")
            }
            AirError::QuestionOutsideRoutine { .. } => f.write_str(
                "`?` returns on failure, and there is no routine or closure to return from",
            ),
            AirError::Ambiguous { .. } => f.write_str(
                "this name comes from more than one `*` import; import the one you mean by name",
            ),
            AirError::Unresolved { .. } => f.write_str("cannot find this name"),
            AirError::NativeOutsideBuiltin { .. } => f.write_str(
                "only built-in components may declare `#[cyallo::runtime]` routines",
            ),
            AirError::Private { .. } => f.write_str(
                "this item is `priv`: it is visible only in its module and the modules inside it",
            ),
            AirError::InlineFieldVisibility { .. } => f.write_str(
                "a record written inline has no routines of its own to build it, so its fields take no `priv`; name the record with a `const` to hide a field",
            ),
            AirError::NotAType { .. } => f.write_str("this names no type"),
            AirError::NotATrait { .. } => f.write_str("this names no trait"),
            AirError::ShadowedPrimitive { hider, .. } => write!(
                f,
                "this names a {hider}, not the built-in type: the {hider} of this name hides it, so rename the {hider}"
            ),
            AirError::ArgumentsOnType { .. } => {
                f.write_str("this type takes no arguments: only a call of a type-building `fn` does")
            }
            AirError::TypeArgumentCount {
                expected, found, ..
            } => write!(
                f,
                "this type takes {expected} {}, but {found} {} given",
                if *expected == 1 { "argument" } else { "arguments" },
                if *found == 1 { "was" } else { "were" }
            ),
            AirError::TypeArgumentKind { expected, .. } => write!(f, "expected {expected} here"),
            AirError::PatternMismatch { expected, found, .. } => {
                let expected = words.ty(*expected);
                write!(f, "expected `{expected}`, found `{found}`")
            }
            AirError::TypeMismatch {
                expected, found, ..
            } => {
                let expected = words.ty(*expected);
                let found = words.ty(*found);
                write!(f, "expected `{expected}`, found `{found}`")
            }
            AirError::ArgumentCount {
                expected, found, ..
            } => write!(
                f,
                "this takes {expected} {}, but {found} {} given",
                if *expected == 1 { "argument" } else { "arguments" },
                if *found == 1 { "was" } else { "were" }
            ),
            AirError::NotCallable { ty, .. } => {
                let ty = words.ty(*ty);
                write!(f, "`{ty}` is not a routine, so it can't be called")
            }
            AirError::NoField { ty, name, .. } => {
                let ty = words.ty(*ty);
                let name = words.field(*name);
                write!(f, "`{ty}` has no field `{name}`")
            }
            AirError::NoMethod { ty, name, .. } => {
                let ty = words.ty(*ty);
                let name = words.name(*name);
                write!(f, "`{ty}` has no method `{name}`")
            }
            AirError::NoInitializer { ty, list: true, .. } => {
                let ty = words.ty(*ty);
                {
                write!(f, "`{ty}` has no list initializer: it doesn't implement `FromList`")
            }
            }
            AirError::NoInitializer { ty, list: false, .. } => {
                let ty = words.ty(*ty);
                {
                write!(f, "`{ty}` has no field initializer: it doesn't implement `FromFields`")
            }
            }
            AirError::Impure { context, why, .. } => {
                let why = Shown { what: why, words };
                write!(f, "a `{context}` can't {why}")
            }
            AirError::HiddenField { ty, name, .. } => {
                let ty = words.ty(*ty);
                let name = words.name(*name);
                {
                write!(f, "`{ty}`'s field `{name}` is hidden here")
            }
            }
            AirError::CantBuild { ty, why, .. } => {
                let ty = words.ty(*ty);
                let why = Shown { what: why, words };
                {
                write!(f, "a literal can't build `{ty}` here: {why}")
            }
            }
            AirError::PatternNeedsRest { ty, .. } => {
                let ty = words.ty(*ty);
                write!(
                f,
                "`{ty}` has fields this pattern can't name here, so it needs `..`"
            )
            }
            AirError::MatchNeedsCatchAll { ty, .. } => {
                let ty = words.ty(*ty);
                write!(
                f,
                "`{ty}` may gain variants (`_`), so a `match` on it here needs a catch-all arm, `_ => ..`"
            )
            }
            AirError::DeleteNeedsMut { ty, .. } => {
                let ty = words.ty(*ty);
                write!(
                f,
                "`delete` changes what it deletes from, and `{ty}` gives no mutable access; use `&mut` or a `gc` pointer"
            )
            }
            AirError::EvalMemory { .. } => write!(
                f,
                "evaluating this while checking takes more than {} bytes of memory",
                crate::types::comptime::EVAL_AREA_BYTES
            ),
            AirError::HiddenConversion { field, ty, .. } => {
                let field = words.name(*field);
                let ty = words.ty(*ty);
                write!(
                f,
                "an anonymous record becomes a `{ty}` only where every field is visible, and `{field}` is hidden here"
            )
            }
            AirError::Unassignable {
                why: Unassignable::NotAPlace,
                ..
            } => f.write_str(
                "this can't be assigned to: only a variable, a field, an element or `pointer.*` can",
            ),
            AirError::Unassignable {
                why: Unassignable::Temporary,
                ..
            } => f.write_str(
                "this writes into a temporary value, which is then dropped: bind it with `let mut` first",
            ),
            AirError::FrozenWrite { ty, .. } => {
                let ty = words.ty(*ty);
                write!(
                f,
                "this writes into a `{ty}` object, whose fields never change once it is made"
            )
            }
            AirError::BadGcRef { why, .. } => f.write_str(match why {
                GcRefWhy::NotInGc => {
                    "a `gc ref` points into a `gc` object: this is no field, tuple item or array item of one"
                }
                GcRefWhy::Frozen => {
                    "the object is frozen, so a reference into it is a `frozen gc ref`"
                }
                GcRefWhy::NotFrozen => {
                    "the object may change, so a reference into it is a `gc ref`, not a `frozen gc ref`"
                }
                GcRefWhy::Unsized => "a `gc ref` points to a value of a fixed size",
            }),
            AirError::MemberKind { name, declared, .. } => {
                let name = words.name(*name);
                write!(
                f,
                "the trait declares `{name}` a `{declared}`, so its `impl` keeps it one"
            )
            }
            AirError::ProcMemberOnPlain {
                ty, operator: true, ..
            } => {
                let ty = words.ty(*ty);
                write!(
                f,
                "`{ty}` is plain data, so its operator methods stay `fn`s; a `proc` operator is for data that isn't plain, such as a `gc string`"
            )
            }
            AirError::ProcMemberOnPlain { ty, .. } => {
                let ty = words.ty(*ty);
                write!(
                f,
                "`{ty}` is plain data, so this member stays a `fn`; a `proc` one is for data that isn't plain, such as a sink that writes to the host"
            )
            }
            AirError::UnsafeCall { .. } => f.write_str(
                "this calls an `unsafe proc`, so it goes in an `unsafe { .. }` block, where its caller answers for what the compiler can't check"
            ),
            AirError::NoAssociatedType { ty, name, .. } => {
                let ty = words.ty(*ty);
                write!(f, "`{ty}` has no associated type `{}`", words.name(*name))
            }
            AirError::AmbiguousAssociatedType { name, impls, .. } => {
                let name = words.name(*name);
                write!(f, "several traits give `{name}`: ")?;
                for (i, &(trait_ty, self_ty)) in impls.iter().enumerate() {
                    let and = if i == 0 { "" } else { " and " };
                    let trait_ty = words.ty(trait_ty);
                    write!(f, "{and}`{trait_ty}` for `{}`", words.ty(self_ty))?;
                }
                write!(f, "; name the trait, as in `<T as Trait>::{name}`")
            }
            AirError::AmbiguousImpl { impls, .. } => {
                f.write_str("several `impl`s fit here: ")?;
                for (i, &(trait_ty, self_ty)) in impls.iter().enumerate() {
                    let and = if i == 0 { "" } else { " and " };
                    let trait_ty = words.ty(trait_ty);
                    write!(f, "{and}`{trait_ty}` for `{}`", words.ty(self_ty))?;
                }
                f.write_str("; write the types, so that one does")
            }
            AirError::OverlappingImpls { ty, trait_ty, .. } => {
                let ty = words.ty(*ty);
                let trait_ty = words.ty(*trait_ty);
                write!(
                    f,
                    "another `impl` of `{trait_ty}` could also be for `{ty}`"
                )
            }
            AirError::BoundNotMet {
                ty, bound, param, ..
            } => {
                let ty = words.ty(*ty);
                let bound = words.ty(*bound);
                let param = words.name(*param);
                write!(
                f,
                "`{ty}` doesn't implement `{bound}`, which `{param}` requires here"
            )
            }
            AirError::UnconstrainedParam { name, .. } => {
                let name = words.name(*name);
                write!(
                    f,
                    "nothing here names `{name}`: an `impl`'s parameter is named by its self type or its trait"
                )
            }
            AirError::MissingMember { name, .. } => {
                let name = words.name(*name);
                write!(f, "this `impl` lacks `{name}`, which its trait has no default for")
            }
            AirError::NotAMember { name, trait_ty, .. } => {
                let name = words.name(*name);
                let trait_ty = words.ty(*trait_ty);
                write!(f, "`{trait_ty}` has no member `{name}`")
            }
            AirError::MemberSignature { name, trait_ty, .. } => {
                let name = words.name(*name);
                let trait_ty = words.ty(*trait_ty);
                write!(f, "`{name}` doesn't have the signature `{trait_ty}` declares")
            }
            AirError::NotImplemented { ty, bound, .. } => {
                let ty = words.ty(*ty);
                let bound = words.ty(*bound);
                write!(f, "`{ty}` doesn't implement `{bound}`")
            }
            AirError::PlainGcInHeap { ty, inner, .. } => {
                let ty = words.ty(*ty);
                let inner = words.ty(*inner);
                write!(
                    f,
                    "`{ty}` keeps `{inner}`, which holds a `gc` pointer, in memory the collector doesn't scan: make the pointer a registered root, `pinned gc T` with `x.pin()` or `indirect gc T` with `x.indirect()`, or put the container itself on the gc heap, as `gc Vec(gc Node)`"
                )
            }
            AirError::FrozenNotSync { ty, .. } => {
                let ty = words.ty(*ty);
                write!(
                    f,
                    "`{ty}` isn't `Sync`, so a `frozen gc` object, which tasks may share, can't hold it: nothing reachable from one may change without synchronization, as through a `gc` or `rc` pointer, an `object` or a `dynamic`; a generic type needs the bound `T: Sync`"
                )
            }
            AirError::EndlessAssociatedType { .. } => f.write_str(
                "this associated type is defined by itself, so it is no type: give one of the `const`s it goes through a type of its own",
            ),
            AirError::InfiniteType { ty, .. } => {
                let ty = words.ty(*ty);
                write!(
                    f,
                    "`{ty}` holds itself, so its size would never end: put the one inside behind a pointer, such as `Box({ty})`, `rc {ty}` or `gc {ty}`"
                )
            }
            AirError::NotSized { ty, param, .. } => {
                let ty = words.ty(*ty);
                let param = words.name(*param);
                write!(
                f,
                "`{ty}` has no fixed size, so it can't fill `{param}`, which is `Sized` unless its bound says `?Sized`"
            )
            }
            AirError::UndeclaredLifetime { .. } => f.write_str(
                "this lifetime isn't declared: name it in the brackets, as in `fn f['a](x: &'a T)`; there is no `'static`",
            ),
            AirError::UnnamedFieldLifetime { .. } => f.write_str(
                "a reference in a field needs a named lifetime: give the type one, as `fn S('a) -> type { record { r: &'a T } }`",
            ),
            AirError::BuildsOtherKind {
                trait_built: true, ..
            } => f.write_str("this `fn` builds a trait, which is a `constraint`: return `constraint`"),
            AirError::BuildsOtherKind { .. } => {
                f.write_str("this `fn` builds a type, not a `constraint`: return `type`")
            }
            AirError::MaybeNotSized { .. } => f.write_str(
                "only `?Sized` and `?Plain` can be written: `?Sized` lifts the bound a parameter has without saying so, and `?Plain` lets a `fn` take `&mut` to it"
            ),
            AirError::MarkerImpl { marker, .. } => write!(
                f,
                "`{marker}` is computed from a type's fields: only `core` writes an `impl` of it, and a type gives it up in its header, as `record: !{marker} {{ .. }}`"
            ),
            AirError::BadCopy { ty, why, .. } => {
                let ty = words.ty(*ty);
                let why = Shown { what: why, words };
                write!(f, "`{ty}` can't be `Copy`: {why}")
            }
            AirError::DynNotImplemented { ty, name, .. } => {
                let ty = words.ty(*ty);
                let name = words.ty(*name);
                write!(
                f,
                "`{ty}` doesn't implement `{name}`, so it can't be seen as `dyn {name}`"
            )
            }
            AirError::DynIncompatible { name, why, .. } => {
                let name = words.ty(*name);
                let why = Shown { what: why, words };
                write!(
                f,
                "`{name}` can't be used as `dyn {name}`: {why}"
            )
            }
            AirError::DynUnsized { ty, .. } => {
                let ty = words.ty(*ty);
                write!(
                f,
                "`{ty}` has no size known while checking, so it can't be seen as a trait object"
            )
            }
            AirError::DynMethod { name, object, .. } => {
                let name = words.name(*name);
                let object = words.ty(*object);
                write!(
                f,
                "`{name}` can't be called through `{object}`: only a method taking `&self` or `&mut self`, with no parameters in brackets and no other `Self`, is in its vtable"
            )
            }
            AirError::DowncastTarget { object, target, .. } => {
                let object = words.ty(*object);
                let target = words.ty(*target);
                write!(
                f,
                "a `{object}` is found again as a reference to a sized type, as `as? &T`, and as `&mut` only through `&mut {object}`, not as `{target}`"
            )
            }
            AirError::DowncastNever { ty, object, .. } => {
                let ty = words.ty(*ty);
                let object = words.ty(*object);
                write!(
                f,
                "`{ty}` doesn't implement every trait of `{object}`, so a `{object}` is never one"
            )
            }
            AirError::DowncastBorrowed { ty, object, .. } => {
                let ty = words.ty(*ty);
                let object = words.ty(*object);
                write!(
                f,
                "`{ty}` holds a reference, so it can't be found again behind a `{object}`, which keeps none of its lifetimes"
            )
            }
            AirError::DynCoercionHere { .. } => f.write_str(
                "a value can't be seen as a trait object here yet: write it as `name: value`"
            ),
            AirError::CopyHeader { .. } => f.write_str(
                "a `Copy` impl takes no header: a type is `Copy` wherever each of its fields is, so `impl Copy for Pair {}` covers every `Pair(T)` that can be"
            ),
            AirError::CopyNotItem { .. } => f.write_str(
                "`impl Copy` names a type's item, as `impl Copy for Point {}`, or a type-building `fn` alone, as `impl Copy for Pair {}`"
            ),
            AirError::AmbiguousMethod { name, traits, .. } => {
                let name = words.name(*name);
                let traits = words.items(traits);
                write!(
                f,
                "`{name}` is given by more than one trait in scope, {traits}; name the trait, as in `Trait::{name}(x)`"
            )
            }
            AirError::ViewMissingField { field, source, .. } => {
                let field = words.name(*field);
                let source = words.ty(*source);
                write!(
                f,
                "`{source}` has no field `{field}`, which the view requires"
            )
            }
            AirError::ViewFieldType {
                field,
                view,
                found,
                source,
                ..
            } => {
                let field = words.name(*field);
                let view = words.ty(*view);
                let found = words.ty(*found);
                let source = words.ty(*source);
                write!(
                f,
                "the view's `{field}` is `{view}`, but `{source}`'s is `{found}`"
            )
            }
            AirError::ViewFieldMayBeMissing { field, source, .. } => {
                let field = words.name(*field);
                let source = words.ty(*source);
                write!(
                f,
                "field `{field}` may be missing at runtime: `{source}` doesn't guarantee it; mark it optional (`{field}?`) and handle the `Option`, or convert with `as?`"
            )
            }
            AirError::ViewOfBorrowed { source, .. } => {
                let source = words.ty(*source);
                write!(
                f,
                "`{source}` holds a reference, so it can't be seen as `dynamic`: a `dynamic` value holds no borrow"
            )
            }
            AirError::ViewFieldNever { field, source, .. } => {
                let field = words.name(*field);
                let source = words.ty(*source);
                write!(
                f,
                "`{source}` never has the view's `{field}?` as written: it is always missing"
            )
            }
            AirError::DeleteFixed { ty, name, .. } => {
                let ty = words.ty(*ty);
                let name = words.name(*name);
                write!(
                f,
                "`{name}` can't be deleted: `{ty}` guarantees it, so it always exists"
            )
            }
            AirError::MissingFields { names, .. } => {
                let names = words.names(names);
                write!(f, "missing fields: {names}")
            }
            AirError::ParamInType { routine, .. } => {
                let routine = words.item_name(*routine);
                write!(
                f,
                "a type needs this value while checking, but it depends on a parameter of \
                 `{routine}`, which is known only for each call"
            )
            }
            AirError::ConstArgumentUnknown { .. } => f.write_str(
                "this argument must be known while checking: it can use literals, `const`s, \
                 `const` parameters and what `fn`s compute from them, but no value only a run has",
            ),
            AirError::ConstTooLarge { value, ty, .. } => {
                let ty = words.ty(*ty);
                {
                write!(f, "this constant's value, {value}, doesn't fit in `{ty}`")
            }
            }
            AirError::LiteralTooLarge { ty, .. } => {
                let ty = ty.name();
                write!(f, "this literal doesn't fit in `{ty}`")
            }
            AirError::UnfixedLiteral { .. } => f.write_str(
                "nothing fixes this number's type; write it, as in `let x: i32 = ..`",
            ),
            AirError::BadOperand { op, ty, .. } => {
                let ty = words.ty(*ty);
                write!(f, "`{op}` doesn't apply to `{ty}`")
            }
            AirError::NoIndexMut { ty, .. } => {
                let ty = words.ty(*ty);
                write!(
                    f,
                    "what `[]` gives of `{ty}` can't be changed: it has `Index`, but not `IndexMut`"
                )
            }
            AirError::BadCast { from, to, .. } => {
                let from = words.ty(*from);
                let to = words.ty(*to);
                write!(f, "`{from}` can't be cast to `{to}` with `as`")
            }
            AirError::NarrowingCast { from, to, .. } => {
                write!(
                    f,
                    "`as` only widens, and not every `{from}` fits in `{to}`: `{to}::try_from(v)` \
                     gives a `Result`"
                )?;
                if from.is_int() && to.is_int() {
                    write!(f, ", and `{to}::truncate_from(v)` keeps the low bits")?;
                }
                Ok(())
            }
            AirError::NarrowingRange { from, to, .. } => {
                let from = words.ty(*from);
                let to = words.ty(*to);
                write!(
                    f,
                    "`as` only widens, and not every `{from}` fits in `{to}`: `v.try_into()` \
                     gives a `Result`"
                )
            }
            AirError::RangeBase { ty, .. } => {
                let ty = words.ty(*ty);
                write!(f, "only an integer type takes a range, and `{ty}` isn't one")
            }
            AirError::RangeEndOutside { value, ty, .. } => {
                write!(f, "a range of `{ty}` can't end at {value}")?;
                match ty.bits_anywhere() {
                    (least, most) if least != most => write!(
                        f,
                        ": `{ty}` is only {least} bits wide on some targets"
                    ),
                    _ => write!(f, ", which `{ty}` can't hold"),
                }
            }
            AirError::RangeEndNotInteger { .. } => {
                f.write_str("a range of integers ends at integers")
            }
            AirError::EmptyRange { .. } => {
                f.write_str("this range holds nothing: its start is past its end")
            }
            AirError::LiteralOutOfRange { ty, .. } => {
                let ty = words.ty(*ty);
                write!(f, "this literal isn't in `{ty}`")
            }
            AirError::CheckedNumberCast { to, .. } => write!(
                f,
                "`as?` doesn't convert numbers: `{to}::try_from(v)` or `v.try_into()` gives a \
                 `Result`"
            ),
            AirError::BadCheckedCast { from, to, .. } => {
                write!(f, "`{from}` can't be cast to `{to}` with `as?`")
            }
            AirError::TypeNeeded { .. } => f.write_str(
                "the type of this must be known here; write it, as in `let x: T = ..`",
            ),
            AirError::NoVariant { ty, name, .. } => {
                let ty = words.ty(*ty);
                let name = words.name(*name);
                write!(f, "`{ty}` has no variant `{name}`")
            }
            AirError::NoAssociated { ty, name, .. } => {
                let ty = words.ty(*ty);
                let name = words.name(*name);
                {
                write!(f, "`{ty}` has no variant, routine or `const` named `{name}`")
            }
            }
            AirError::AssociatedConstValue { .. } => f.write_str(
                "a `const` reached through its type can't be used as a value or a pattern yet",
            ),
            AirError::NotSpecializable { ty, .. } => {
                let ty = words.ty(*ty);
                write!(
                f,
                "`{ty}` can't be specialized with `.[..]`: only a generic routine, named by its path, can"
            )
            }
            AirError::VariantNeedsPayload { written, .. } => write!(
                f,
                "this variant holds a value, which the pattern must match: add {written} after its name"
            ),
            AirError::PatternMissingFields { names, .. } => {
                let names = words.names(names);
                write!(
                f,
                "this pattern leaves out {names}; list every field, or end it with `..`"
            )
            }
            AirError::NotAValue { .. } => f.write_str("this names a module, not a value"),
            AirError::GenericArgumentCount {
                expected, found, ..
            } => write!(
                f,
                "this routine's brackets take {expected} {}, but {found} {} given",
                if *expected == 1 { "argument" } else { "arguments" },
                if *found == 1 { "was" } else { "were" }
            ),
            AirError::TypeFnNotType { .. } => {
                f.write_str("a type-building `fn` must end with a type")
            }
            AirError::TypeTooDeep { .. } => write!(
                f,
                "expanding this type nests calls more than {} deep; does a type-building `fn` build an ever larger call of itself?",
                crate::types::MAX_NESTING
            ),
            AirError::TypeFuel { .. } => {
                f.write_str("expanding types ran out of fuel here")
            }
            AirError::EvalPanic { message, .. } => {
                write!(f, "evaluating this while checking panicked: {message}")
            }
            AirError::EvalFuel { .. } => write!(
                f,
                "evaluating this while checking took more than {} calls and loop iterations",
                crate::types::FUEL
            ),
            AirError::TypeFnNotRun { .. } => f.write_str(
                "this type-building `fn` can't be run while checking for the arguments a type \
                 gives it",
            ),
            AirError::EvalTooDeep { .. } => write!(
                f,
                "evaluating this while checking nested calls more than {} deep",
                crate::types::MAX_CALL_DEPTH
            ),
            AirError::ConstCycle { .. } => f.write_str("this `const`'s value needs itself"),
            AirError::TypeAliasCycle { .. } => {
                f.write_str("this type alias refers to itself")
            }
            AirError::WithoutNamedType { ty, .. } => {
                let ty = words.ty(*ty);
                write!(
                f,
                "`without` gives up a marker only on a record, object, view or enum written in place, not on `{ty}`: a named type gives it up in its own header"
            )
            }
            AirError::ProjectionInBuiltType { .. } => f.write_str(
                "an associated type of a parameter isn't supported yet in a type a `fn` builds",
            ),
            AirError::UnknownMarker { .. } => f.write_str(
                "not a computed marker: a type's header can give up `!Plain`, `!Owned`, `!Send` or `!Sync`",
            ),
            AirError::InlineNonExhaustive { .. } => f.write_str(
                "no other component can name a record written inline, so it can't be marked `_` to grow later; name the record with a `const`",
            ),
            AirError::InlineImpl { .. } => f.write_str(
                "a record or enum written here is a type of its own that nothing else can name, so this `impl` could never be used; name the type with a `const` and implement that",
            ),
            AirError::CapitalBinding { .. } => f.write_str(
                "no `const` of this name is in scope, so this is a new binding, which matches anything; a binding is named in lower case",
            ),
            AirError::PrivateInPublic { .. } => f.write_str(
                "this item isn't `pub`, but a `pub` item's interface names it: other components can't name it",
            ),
            AirError::NotExported { .. } => f.write_str(
                "this item isn't `pub`: it is visible only in its own component",
            ),
            AirError::SuperAtRoot { .. } => f.write_str("`super` in the root module"),
            AirError::UnknownLangItem { .. } => f.write_str("unknown lang item"),
            AirError::DuplicateLangItem { .. } => f.write_str("this lang item is already defined"),
            AirError::MissingLangItem { name } => write!(f, "`core` has no lang item `{name}`"),
            AirError::BreakOutsideLoop { .. } => f.write_str("`break` outside a loop"),
            AirError::ContinueOutsideLoop { .. } => f.write_str("`continue` outside a loop"),
            AirError::UndeclaredLabel { .. } => f.write_str("no enclosing loop or block has this label"),
            AirError::ContinueToBlock { .. } => {
                f.write_str("`continue` can only go to a loop, and this label is a block's")
            }
            AirError::BreakWithValueInLoop { kind, .. } => write!(
                f,
                "`break` with a value leaves a `{}` loop, whose value is always `()`",
                match kind {
                    LoopKind::While => "while",
                    LoopKind::For => "for",
                }
            ),
            AirError::UnlabeledJumpInLabeledBlock { .. } => f.write_str(
                "an unlabeled `break` or `continue` inside a labeled block; name the loop with a label",
            ),
            AirError::JumpInWhileCondition { .. } => f.write_str(
                "an unlabeled `break` or `continue` in a `while` condition; name the loop with a label",
            ),
        }
    }
}
