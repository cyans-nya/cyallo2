//! How each [`AirError`] is located and written.

use super::{AirError, FileId, LoopKind, Span, Unassignable, fmt};

impl AirError {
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
            | Self::Ambiguous { file, span }
            | Self::Private { file, span }
            | Self::NotExported { file, span }
            | Self::InlineFieldVisibility { file, span }
            | Self::PrivateInPublic { file, span }
            | Self::CapitalBinding { file, span }
            | Self::InlineNonExhaustive { file, span }
            | Self::InlineImpl { file, span }
            | Self::NotAType { file, span }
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
            | Self::UnsafeCall { file, span }
            | Self::FrozenWrite { file, span, .. }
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
            | Self::NotSized { file, span, .. }
            | Self::MaybeNotSized { file, span }
            | Self::BuildsOtherKind { file, span, .. }
            | Self::UnnamedFieldLifetime { file, span }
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
            | Self::BadCast { file, span, .. }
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

impl fmt::Display for AirError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EntryNotFound { path } => write!(f, "cannot read the entry file `{path}`"),
            Self::Thread(error) => write!(f, "{error}"),
            Self::Source { path, error } => write!(f, "`{path}`: {error}"),
            Self::ModuleNotFound { tried, .. } => write!(
                f,
                "module file not found: neither `{}` nor `{}` exists",
                tried[0], tried[1]
            ),
            Self::ModuleFileConflict { found, .. } => write!(
                f,
                "module is in two files, `{}` and `{}`; remove one",
                found[0], found[1]
            ),
            Self::DuplicateName { .. } => {
                f.write_str("this name is already defined in this module or block")
            }
            Self::DuplicateCapture { .. } => f.write_str("this is already captured"),
            Self::NotCaptured { .. } => {
                f.write_str("this is not in the capture list of the `proc` closure")
            }
            Self::NoSelf { .. } => {
                f.write_str("there is no `self` here: this routine has no `self` parameter")
            }
            Self::DuplicateBinding { .. } => {
                f.write_str("this name is already bound by this pattern or parameter list")
            }
            Self::NotInEveryAlternative { .. } => {
                f.write_str("not every alternative of the or-pattern binds this name")
            }
            Self::BoundDifferently { .. } => f.write_str(
                "the alternatives bind this name differently: use the same `ref` and `mut` in each",
            ),
            Self::ModuleInBlock { .. } => f.write_str("a module can't be declared in a block"),
            Self::LangOutsideCore { .. } => f.write_str("only `core` can bind lang items"),
            Self::ReturnOutsideRoutine { .. } => {
                f.write_str("`return` outside a routine or closure")
            }
            Self::QuestionOutsideRoutine { .. } => f.write_str(
                "`?` returns on failure, and there is no routine or closure to return from",
            ),
            Self::Ambiguous { .. } => f.write_str(
                "this name comes from more than one `*` import; import the one you mean by name",
            ),
            Self::Unresolved { .. } => f.write_str("cannot find this name"),
            Self::NativeOutsideBuiltin { .. } => f.write_str(
                "only built-in components may declare `#[cyallo::runtime]` routines",
            ),
            Self::Private { .. } => f.write_str(
                "this item is `priv`: it is visible only in its module and the modules inside it",
            ),
            Self::InlineFieldVisibility { .. } => f.write_str(
                "a record written inline has no routines of its own to build it, so its fields take no `priv`; name the record with a `const` to hide a field",
            ),
            Self::NotAType { .. } => f.write_str("this names no type"),
            Self::ShadowedPrimitive { hider, .. } => write!(
                f,
                "this names a {hider}, not the built-in type: the {hider} of this name hides it, so rename the {hider}"
            ),
            Self::ArgumentsOnType { .. } => {
                f.write_str("this type takes no arguments: only a call of a type-building `fn` does")
            }
            Self::TypeArgumentCount {
                expected, found, ..
            } => write!(
                f,
                "this type takes {expected} {}, but {found} {} given",
                if *expected == 1 { "argument" } else { "arguments" },
                if *found == 1 { "was" } else { "were" }
            ),
            Self::TypeArgumentKind { expected, .. } => write!(f, "expected {expected} here"),
            Self::TypeMismatch {
                expected, found, ..
            } => write!(f, "expected `{expected}`, found `{found}`"),
            Self::ArgumentCount {
                expected, found, ..
            } => write!(
                f,
                "this takes {expected} {}, but {found} {} given",
                if *expected == 1 { "argument" } else { "arguments" },
                if *found == 1 { "was" } else { "were" }
            ),
            Self::NotCallable { ty, .. } => write!(f, "`{ty}` is not a routine, so it can't be called"),
            Self::NoField { ty, name, .. } => write!(f, "`{ty}` has no field `{name}`"),
            Self::NoMethod { ty, name, .. } => write!(f, "`{ty}` has no method `{name}`"),
            Self::NoInitializer { ty, list: true, .. } => {
                write!(f, "`{ty}` has no list initializer: it doesn't implement `FromList`")
            }
            Self::NoInitializer { ty, list: false, .. } => {
                write!(f, "`{ty}` has no field initializer: it doesn't implement `FromFields`")
            }
            Self::Impure { context, why, .. } => write!(f, "a `{context}` can't {why}"),
            Self::HiddenField { ty, name, .. } => {
                write!(f, "`{ty}`'s field `{name}` is hidden here")
            }
            Self::CantBuild { ty, why, .. } => {
                write!(f, "a literal can't build `{ty}` here: {why}")
            }
            Self::PatternNeedsRest { ty, .. } => write!(
                f,
                "`{ty}` has fields this pattern can't name here, so it needs `..`"
            ),
            Self::MatchNeedsCatchAll { ty, .. } => write!(
                f,
                "`{ty}` may gain variants (`_`), so a `match` on it here needs a catch-all arm, `_ => ..`"
            ),
            Self::DeleteNeedsMut { ty, .. } => write!(
                f,
                "`delete` changes what it deletes from, and `{ty}` gives no mutable access; use `&mut` or a `gc` pointer"
            ),
            Self::EvalMemory { .. } => write!(
                f,
                "evaluating this while checking takes more than {} bytes of memory",
                crate::types::comptime::EVAL_AREA_BYTES
            ),
            Self::HiddenConversion { field, ty, .. } => write!(
                f,
                "an anonymous record becomes a `{ty}` only where every field is visible, and `{field}` is hidden here"
            ),
            Self::Unassignable {
                why: Unassignable::NotAPlace,
                ..
            } => f.write_str(
                "this can't be assigned to: only a variable, a field, an element or `pointer.*` can",
            ),
            Self::Unassignable {
                why: Unassignable::Temporary,
                ..
            } => f.write_str(
                "this writes into a temporary value, which is then dropped: bind it with `let mut` first",
            ),
            Self::FrozenWrite { ty, .. } => write!(
                f,
                "this writes into a `{ty}` object, whose fields never change once it is made"
            ),
            Self::MemberKind { name, declared, .. } => write!(
                f,
                "the trait declares `{name}` a `{declared}`, so its `impl` keeps it one"
            ),
            Self::ProcMemberOnPlain {
                ty, operator: true, ..
            } => write!(
                f,
                "`{ty}` is plain data, so its operator methods stay `fn`s; a `proc` operator is for data that isn't plain, such as a `gc string`"
            ),
            Self::ProcMemberOnPlain { ty, .. } => write!(
                f,
                "`{ty}` is plain data, so this member stays a `fn`; a `proc` one is for data that isn't plain, such as a sink that writes to the host"
            ),
            Self::UnsafeCall { .. } => f.write_str(
                "this calls an `unsafe proc`, so it goes in an `unsafe { .. }` block, where its caller answers for what the compiler can't check"
            ),
            Self::BoundNotMet {
                ty, bound, param, ..
            } => write!(
                f,
                "`{ty}` doesn't implement `{bound}`, which `{param}` requires here"
            ),
            Self::NotSized { ty, param, .. } => write!(
                f,
                "`{ty}` has no fixed size, so it can't fill `{param}`, which is `Sized` unless its bound says `?Sized`"
            ),
            Self::UnnamedFieldLifetime { .. } => f.write_str(
                "a reference in a field needs a named lifetime: give the type one, as `fn S('a) -> type { record { r: &'a T } }`",
            ),
            Self::BuildsOtherKind {
                trait_built: true, ..
            } => f.write_str("this `fn` builds a trait, which is a `constraint`: return `constraint`"),
            Self::BuildsOtherKind { .. } => {
                f.write_str("this `fn` builds a type, not a `constraint`: return `type`")
            }
            Self::MaybeNotSized { .. } => f.write_str(
                "only `?Sized` and `?Plain` can be written: `?Sized` lifts the bound a parameter has without saying so, and `?Plain` lets a `fn` take `&mut` to it"
            ),
            Self::MarkerImpl { marker, .. } => write!(
                f,
                "`{marker}` is computed from a type's fields: only `core` writes an `impl` of it, and a type gives it up in its header, as `record: !{marker} {{ .. }}`"
            ),
            Self::BadCopy { ty, why, .. } => write!(f, "`{ty}` can't be `Copy`: {why}"),
            Self::DynNotImplemented { ty, name, .. } => write!(
                f,
                "`{ty}` doesn't implement `{name}`, so it can't be seen as `dyn {name}`"
            ),
            Self::DynIncompatible { name, why, .. } => write!(
                f,
                "`{name}` can't be used as `dyn {name}`: {why}"
            ),
            Self::DynUnsized { ty, .. } => write!(
                f,
                "`{ty}` has no size known while checking, so it can't be seen as a trait object"
            ),
            Self::DynMethod { name, object, .. } => write!(
                f,
                "`{name}` can't be called through `{object}`: only a method taking `&self` or `&mut self`, with no parameters in brackets and no other `Self`, is in its vtable"
            ),
            Self::DowncastTarget { object, target, .. } => write!(
                f,
                "a `{object}` is found again as a reference to a sized type, as `as? &T`, and as `&mut` only through `&mut {object}`, not as `{target}`"
            ),
            Self::DowncastNever { ty, object, .. } => write!(
                f,
                "`{ty}` doesn't implement every trait of `{object}`, so a `{object}` is never one"
            ),
            Self::DowncastBorrowed { ty, object, .. } => write!(
                f,
                "`{ty}` holds a reference, so it can't be found again behind a `{object}`, which keeps none of its lifetimes"
            ),
            Self::DynCoercionHere { .. } => f.write_str(
                "a value can't be seen as a trait object here yet: write it as `name: value`"
            ),
            Self::CopyHeader { .. } => f.write_str(
                "a `Copy` impl takes no header: a type is `Copy` wherever each of its fields is, so `impl Copy for Pair {}` covers every `Pair(T)` that can be"
            ),
            Self::CopyNotItem { .. } => f.write_str(
                "`impl Copy` names a type's item, as `impl Copy for Point {}`, or a type-building `fn` alone, as `impl Copy for Pair {}`"
            ),
            Self::AmbiguousMethod { name, traits, .. } => write!(
                f,
                "`{name}` is given by more than one trait in scope, {traits}; name the trait, as in `Trait::{name}(x)`"
            ),
            Self::ViewMissingField { field, source, .. } => write!(
                f,
                "`{source}` has no field `{field}`, which the view requires"
            ),
            Self::ViewFieldType {
                field,
                view,
                found,
                source,
                ..
            } => write!(
                f,
                "the view's `{field}` is `{view}`, but `{source}`'s is `{found}`"
            ),
            Self::ViewFieldMayBeMissing { field, source, .. } => write!(
                f,
                "field `{field}` may be missing at runtime: `{source}` doesn't guarantee it; mark it optional (`{field}?`) and handle the `Option`, or convert with `as?`"
            ),
            Self::ViewOfBorrowed { source, .. } => write!(
                f,
                "`{source}` holds a reference, so it can't be seen as `dynamic`: a `dynamic` value holds no borrow"
            ),
            Self::ViewFieldNever { field, source, .. } => write!(
                f,
                "`{source}` never has the view's `{field}?` as written: it is always missing"
            ),
            Self::DeleteFixed { ty, name, .. } => write!(
                f,
                "`{name}` can't be deleted: `{ty}` guarantees it, so it always exists"
            ),
            Self::MissingFields { names, .. } => write!(f, "missing fields: {names}"),
            Self::ParamInType { routine, .. } => write!(
                f,
                "a type needs this value while checking, but it depends on a parameter of \
                 `{routine}`, which is known only for each call"
            ),
            Self::ConstArgumentUnknown { .. } => f.write_str(
                "this argument must be known while checking: it can use literals, `const`s, \
                 `const` parameters and what `fn`s compute from them, but no value only a run has",
            ),
            Self::ConstTooLarge { value, ty, .. } => {
                write!(f, "this constant's value, {value}, doesn't fit in `{ty}`")
            }
            Self::LiteralTooLarge { ty, .. } => write!(f, "this literal doesn't fit in `{ty}`"),
            Self::UnfixedLiteral { .. } => f.write_str(
                "nothing fixes this number's type; write it, as in `let x: i32 = ..`",
            ),
            Self::BadOperand { op, ty, .. } => write!(f, "`{op}` doesn't apply to `{ty}`"),
            Self::BadCast { from, to, .. } => write!(f, "`{from}` can't be cast to `{to}` with `as`"),
            Self::TypeNeeded { .. } => f.write_str(
                "the type of this must be known here; write it, as in `let x: T = ..`",
            ),
            Self::NoVariant { ty, name, .. } => write!(f, "`{ty}` has no variant `{name}`"),
            Self::NoAssociated { ty, name, .. } => {
                write!(f, "`{ty}` has no variant, routine or `const` named `{name}`")
            }
            Self::AssociatedConstValue { .. } => f.write_str(
                "a `const` reached through its type can't be used as a value or a pattern yet",
            ),
            Self::NotSpecializable { ty, .. } => write!(
                f,
                "`{ty}` can't be specialized with `.[..]`: only a generic routine, named by its path, can"
            ),
            Self::VariantNeedsPayload { written, .. } => write!(
                f,
                "this variant holds a value, which the pattern must match: add {written} after its name"
            ),
            Self::PatternMissingFields { names, .. } => write!(
                f,
                "this pattern leaves out {names}; list every field, or end it with `..`"
            ),
            Self::NotAValue { .. } => f.write_str("this names a module, not a value"),
            Self::GenericArgumentCount {
                expected, found, ..
            } => write!(
                f,
                "this routine's brackets take {expected} {}, but {found} {} given",
                if *expected == 1 { "argument" } else { "arguments" },
                if *found == 1 { "was" } else { "were" }
            ),
            Self::TypeFnNotType { .. } => {
                f.write_str("a type-building `fn` must end with a type")
            }
            Self::TypeTooDeep { .. } => write!(
                f,
                "expanding this type nests calls more than {} deep; does a type-building `fn` build an ever larger call of itself?",
                crate::types::MAX_NESTING
            ),
            Self::TypeFuel { .. } => {
                f.write_str("expanding types ran out of fuel here")
            }
            Self::EvalPanic { message, .. } => {
                write!(f, "evaluating this while checking panicked: {message}")
            }
            Self::EvalFuel { .. } => write!(
                f,
                "evaluating this while checking took more than {} calls and loop iterations",
                crate::types::FUEL
            ),
            Self::TypeFnNotRun { .. } => f.write_str(
                "this type-building `fn` can't be run while checking for the arguments a type \
                 gives it",
            ),
            Self::EvalTooDeep { .. } => write!(
                f,
                "evaluating this while checking nested calls more than {} deep",
                crate::types::MAX_CALL_DEPTH
            ),
            Self::ConstCycle { .. } => f.write_str("this `const`'s value needs itself"),
            Self::TypeAliasCycle { .. } => {
                f.write_str("this type alias refers to itself")
            }
            Self::WithoutNamedType { ty, .. } => write!(
                f,
                "`without` gives up a marker only on a record, object, view or enum written in place, not on `{ty}`: a named type gives it up in its own header"
            ),
            Self::UnknownMarker { .. } => f.write_str(
                "not a computed marker: a type's header can give up `!Plain`, `!Owned`, `!Send` or `!Sync`",
            ),
            Self::InlineNonExhaustive { .. } => f.write_str(
                "no other component can name a record written inline, so it can't be marked `_` to grow later; name the record with a `const`",
            ),
            Self::InlineImpl { .. } => f.write_str(
                "a record or enum written here is a type of its own that nothing else can name, so this `impl` could never be used; name the type with a `const` and implement that",
            ),
            Self::CapitalBinding { .. } => f.write_str(
                "no `const` of this name is in scope, so this is a new binding, which matches anything; a binding is named in lower case",
            ),
            Self::PrivateInPublic { .. } => f.write_str(
                "this item isn't `pub`, but a `pub` item's interface names it: other components can't name it",
            ),
            Self::NotExported { .. } => f.write_str(
                "this item isn't `pub`: it is visible only in its own component",
            ),
            Self::SuperAtRoot { .. } => f.write_str("`super` in the root module"),
            Self::UnknownLangItem { .. } => f.write_str("unknown lang item"),
            Self::DuplicateLangItem { .. } => f.write_str("this lang item is already defined"),
            Self::MissingLangItem { name } => write!(f, "`core` has no lang item `{name}`"),
            Self::BreakOutsideLoop { .. } => f.write_str("`break` outside a loop"),
            Self::ContinueOutsideLoop { .. } => f.write_str("`continue` outside a loop"),
            Self::UndeclaredLabel { .. } => f.write_str("no enclosing loop or block has this label"),
            Self::ContinueToBlock { .. } => {
                f.write_str("`continue` can only go to a loop, and this label is a block's")
            }
            Self::BreakWithValueInLoop { kind, .. } => write!(
                f,
                "`break` with a value leaves a `{}` loop, whose value is always `()`",
                match kind {
                    LoopKind::While => "while",
                    LoopKind::For => "for",
                }
            ),
            Self::UnlabeledJumpInLabeledBlock { .. } => f.write_str(
                "an unlabeled `break` or `continue` inside a labeled block; name the loop with a label",
            ),
            Self::JumpInWhileCondition { .. } => f.write_str(
                "an unlabeled `break` or `continue` in a `while` condition; name the loop with a label",
            ),
        }
    }
}

impl std::error::Error for AirError {}
