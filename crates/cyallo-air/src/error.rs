//! Typed AIR diagnostics.

use crate::reasons::{Impurity, NoLiteral, NotCopy, NotDyn};
use std::fmt;

use cyallo_lexer::{SourceError, Span};

use crate::options::ThreadError;
use crate::program::FileId;

/// A problem found while loading a component or resolving its names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AirError {
    /// The entry file could not be read.
    EntryNotFound {
        /// The path asked for.
        path: String,
    },
    /// A thread to parse a file on could not be started.
    Thread(ThreadError),
    /// A file is too large to hold.
    Source {
        /// The file.
        path: String,
        /// Why.
        error: SourceError,
    },
    /// `mod name;` with neither `name.ya` nor `name/mod.ya`.
    ModuleNotFound {
        /// The file with the `mod` item.
        file: FileId,
        /// The `mod` item.
        span: Span,
        /// The two paths tried.
        tried: [String; 2],
    },
    /// `mod name;` with both `name.ya` and `name/mod.ya`.
    ModuleFileConflict {
        /// The file with the `mod` item.
        file: FileId,
        /// The `mod` item.
        span: Span,
        /// The two files found.
        found: [String; 2],
    },
    /// Two items, or an item and an import, with one name in one module.
    DuplicateName {
        /// The file of the second one.
        file: FileId,
        /// The second one's name.
        span: Span,
    },
    /// A capture list that names one variable, or `self`, twice.
    DuplicateCapture {
        /// The file.
        file: FileId,
        /// The second capture of it.
        span: Span,
    },
    /// A variable, or `self`, used in a `proc` closure whose capture list
    /// does not have it.
    NotCaptured {
        /// The file.
        file: FileId,
        /// The use.
        span: Span,
    },
    /// `self` where no routine around it has a `self` parameter.
    NoSelf {
        /// The file.
        file: FileId,
        /// The `self`, or the capture of it.
        span: Span,
    },
    /// A name bound twice by one pattern or parameter list.
    DuplicateBinding {
        /// The file.
        file: FileId,
        /// The second binding.
        span: Span,
    },
    /// A name that only some alternatives of an or-pattern bind.
    NotInEveryAlternative {
        /// The file.
        file: FileId,
        /// The first binding of it.
        span: Span,
    },
    /// A name that alternatives of an or-pattern bind in different ways,
    /// such as `ref x` in one and `x` in another.
    BoundDifferently {
        /// The file.
        file: FileId,
        /// The binding that differs from the first.
        span: Span,
    },
    /// `mod` inside a block.
    ModuleInBlock {
        /// The file.
        file: FileId,
        /// The module's name.
        span: Span,
    },
    /// `#[lang = ".."]` on an item that is not `core`'s.
    LangOutsideCore {
        /// The file.
        file: FileId,
        /// The attribute.
        span: Span,
    },
    /// `return` with no routine or closure to leave.
    ReturnOutsideRoutine {
        /// The file.
        file: FileId,
        /// The `return`.
        span: Span,
    },
    /// `?` with no routine or closure to return from.
    QuestionOutsideRoutine {
        /// The file.
        file: FileId,
        /// The `?`.
        span: Span,
    },
    /// `#[cyallo::runtime]` in a component that is not built in.
    NativeOutsideBuiltin {
        /// The file.
        file: FileId,
        /// The attribute.
        span: Span,
    },
    /// A `priv` item named from outside its module (S18).
    Private {
        /// The file.
        file: FileId,
        /// The name.
        span: Span,
    },
    /// `priv` on a field of a record written inline, which is structural and
    /// belongs to no module (S18).
    InlineFieldVisibility {
        /// The file.
        file: FileId,
        /// The field.
        span: Span,
    },
    /// A path in type position that names no type: a value, a module, a
    /// variant or a routine that doesn't build a type.
    NotAType {
        /// The file.
        file: FileId,
        /// The path.
        span: Span,
    },
    /// Arguments on a type that no call builds: `i32(u8)`.
    ArgumentsOnType {
        /// The file.
        file: FileId,
        /// The type.
        span: Span,
    },
    /// A type-building call with the wrong number of arguments.
    TypeArgumentCount {
        /// The file.
        file: FileId,
        /// The call.
        span: Span,
        /// How many its parameters take.
        expected: u32,
        /// How many were given.
        found: u32,
    },
    /// An argument of a type-building call of the wrong kind: a value
    /// where a type goes, a type where a value goes, or a lifetime.
    TypeArgumentKind {
        /// The file.
        file: FileId,
        /// The argument.
        span: Span,
        /// What the parameter takes.
        expected: ArgKind,
    },
    /// A value whose type isn't the one expected (stage 3).
    TypeMismatch {
        /// The file.
        file: FileId,
        /// The value.
        span: Span,
        /// The type expected, as written.
        expected: String,
        /// The type found.
        found: String,
    },
    /// A call with the wrong number of arguments.
    ArgumentCount {
        /// The file.
        file: FileId,
        /// The call.
        span: Span,
        /// How many the routine takes.
        expected: u32,
        /// How many were given.
        found: u32,
    },
    /// A call of something that isn't a routine.
    NotCallable {
        /// The file.
        file: FileId,
        /// What was called.
        span: Span,
        /// Its type.
        ty: String,
    },
    /// A field that the type doesn't have.
    NoField {
        /// The file.
        file: FileId,
        /// The access, or the literal's field.
        span: Span,
        /// The type.
        ty: String,
        /// The field.
        name: String,
    },
    /// A method or associated item the type doesn't have.
    NoMethod {
        /// The file.
        file: FileId,
        /// The call or path.
        span: Span,
        /// The type.
        ty: String,
        /// The method.
        name: String,
    },
    /// `T::[..]` or `T::{ .. }` on a type without `FromList` or
    /// `FromFields`.
    NoInitializer {
        /// The file.
        file: FileId,
        /// The initializer.
        span: Span,
        /// The type.
        ty: String,
        /// True for `::[..]`, false for `::{ .. }`.
        list: bool,
    },
    /// `delete o.f` where `f` always exists: a record's field, an object's
    /// declared field, or a view's field listed without `?`.
    DeleteFixed {
        /// The file.
        file: FileId,
        /// The `delete`.
        span: Span,
        /// The type `f` is a field of.
        ty: String,
        /// The field.
        name: String,
    },
    /// A conversion to a view that requires a field the source has not.
    ViewMissingField {
        /// The file.
        file: FileId,
        /// The value converted.
        span: Span,
        /// The field.
        field: String,
        /// The source's type.
        source: String,
    },
    /// A conversion to a view whose field has another type in the source.
    ViewFieldType {
        /// The file.
        file: FileId,
        /// The value converted.
        span: Span,
        /// The field.
        field: String,
        /// Its type in the view.
        view: String,
        /// Its type in the source.
        found: String,
        /// The source's type.
        source: String,
    },
    /// A conversion to a view that requires a field the source has but
    /// doesn't guarantee.
    ViewFieldMayBeMissing {
        /// The file.
        file: FileId,
        /// The value converted.
        span: Span,
        /// The field.
        field: String,
        /// The source's type.
        source: String,
    },
    /// A conversion to a `dynamic` view of a value that holds a borrowed
    /// lifetime (Q45.6).
    ViewOfBorrowed {
        /// The file.
        file: FileId,
        /// The value converted.
        span: Span,
        /// The source's type.
        source: String,
    },
    /// A warning: a view's optional field a record can never have.
    ViewFieldNever {
        /// The file.
        file: FileId,
        /// The value converted.
        span: Span,
        /// The field.
        field: String,
        /// The source's type.
        source: String,
    },
    /// `x.m()` where several traits in scope give `m` (Q35.5).
    AmbiguousMethod {
        /// The file.
        file: FileId,
        /// The call or path.
        span: Span,
        /// The method.
        name: String,
        /// The traits, as text.
        traits: String,
    },
    /// A field used where it is hidden (Q30.1).
    HiddenField {
        /// The file.
        file: FileId,
        /// The use.
        span: Span,
        /// The record.
        ty: String,
        /// The field.
        name: String,
    },
    /// A literal of a record it can't build here (Q30.2, Q30.8).
    CantBuild {
        /// The file.
        file: FileId,
        /// The literal.
        span: Span,
        /// The record.
        ty: String,
        /// Why.
        why: NoLiteral,
    },
    /// A record pattern without `..` where some fields are hidden or more
    /// may come (Q30.1, Q30.8).
    PatternNeedsRest {
        /// The file.
        file: FileId,
        /// The pattern.
        span: Span,
        /// The record.
        ty: String,
    },
    /// A `match` on another component's enum marked `_` without a
    /// catch-all (Q30.8).
    MatchNeedsCatchAll {
        /// The file.
        file: FileId,
        /// The `match`.
        span: Span,
        /// The enum.
        ty: String,
    },
    /// `delete` through `&` or `frozen gc` (Q36.7).
    DeleteNeedsMut {
        /// The file.
        file: FileId,
        /// The `delete`.
        span: Span,
        /// What the field is reached through.
        ty: String,
    },
    /// Code run while checking built more than the memory limit allows.
    EvalMemory {
        /// The file.
        file: FileId,
        /// What was being evaluated.
        span: Span,
    },
    /// A conversion between a named and a structural record where a field
    /// of the named one is hidden (Q30.3).
    HiddenConversion {
        /// The file.
        file: FileId,
        /// The value converted.
        span: Span,
        /// The hidden field.
        field: String,
        /// The named record.
        ty: String,
    },
    /// A write into a `frozen gc` object (Q34.2).
    FrozenWrite {
        /// The file.
        file: FileId,
        /// What is written to.
        span: Span,
        /// The frozen pointer's type.
        ty: String,
    },
    /// A trait member implemented as a `fn` where the trait says `proc`,
    /// or the other way round.
    MemberKind {
        /// The file.
        file: FileId,
        /// The member's name in the `impl`.
        span: Span,
        /// The member.
        name: String,
        /// What the trait declares: `fn` or `proc`.
        declared: &'static str,
    },
    /// A `proc` operator method, or `proc` member taking `&mut self`, on
    /// plain data (Q35.4).
    ProcMemberOnPlain {
        /// The file.
        file: FileId,
        /// The member's name in the `impl`.
        span: Span,
        /// The self type.
        ty: String,
        /// True for an operator's method.
        operator: bool,
    },
    /// A call of an `unsafe proc` outside an `unsafe` block.
    UnsafeCall {
        /// The file.
        file: FileId,
        /// The call.
        span: Span,
    },
    /// Something a pure context can't do (Q17, Q36).
    Impure {
        /// The file.
        file: FileId,
        /// What does it.
        span: Span,
        /// `fn` or `const`.
        context: &'static str,
        /// What it does.
        why: Impurity,
    },
    /// A generic routine used with a type that doesn't meet a bound.
    BoundNotMet {
        /// The file.
        file: FileId,
        /// The routine's name where it is used.
        span: Span,
        /// The type inferred.
        ty: String,
        /// The trait it doesn't implement.
        bound: String,
        /// The parameter.
        param: String,
    },
    /// A type that isn't `Sized` given for a parameter that needs it: every
    /// generic parameter does unless its bound says `?Sized` (Q41.3).
    NotSized {
        /// The file.
        file: FileId,
        /// Where the type is given.
        span: Span,
        /// The type.
        ty: String,
        /// The parameter.
        param: String,
    },
    /// A reference in a field whose lifetime is elided or `'_`: elision
    /// applies only to signatures (Q33.3).
    UnnamedFieldLifetime {
        /// The file.
        file: FileId,
        /// The reference, or the `'_`.
        span: Span,
    },
    /// A type-building `fn` whose return type doesn't say what it builds:
    /// a trait is a `constraint`, any other type a `type` (Q42.2).
    BuildsOtherKind {
        /// The file.
        file: FileId,
        /// The return type.
        span: Span,
        /// True if the body builds a trait.
        trait_built: bool,
    },
    /// `?` on a bound other than `Sized`, the one a parameter has without
    /// saying so, and `Plain`, which a `fn` needs for `&mut` (Q36.8).
    MaybeNotSized {
        /// The file.
        file: FileId,
        /// The bound.
        span: Span,
    },
    /// An `impl` of a computed marker outside `core` (Q36.1).
    MarkerImpl {
        /// The file.
        file: FileId,
        /// The trait written.
        span: Span,
        /// The marker.
        marker: &'static str,
    },
    /// A value seen as a trait object whose type doesn't implement one
    /// of its traits.
    DynNotImplemented {
        /// The file.
        file: FileId,
        /// The coerced expression.
        span: Span,
        /// The value's type.
        ty: String,
        /// The trait.
        name: String,
    },
    /// A trait a trait object can't stand for.
    DynIncompatible {
        /// The file.
        file: FileId,
        /// The coerced expression.
        span: Span,
        /// The trait.
        name: String,
        /// Why not.
        why: NotDyn,
    },
    /// An unsized value, as a slice, seen as a trait object.
    DynUnsized {
        /// The file.
        file: FileId,
        /// The coerced expression.
        span: Span,
        /// The value's type.
        ty: String,
    },
    /// A method called through a trait object that isn't in its vtable.
    DynMethod {
        /// The file.
        file: FileId,
        /// The call.
        span: Span,
        /// The method.
        name: String,
        /// The trait object.
        object: String,
    },
    /// `d as? T` on a reference to a trait object, where `T` isn't a
    /// reference to a sized type, or is `&mut` where `d` is `&`.
    DowncastTarget {
        /// The file.
        file: FileId,
        /// The cast.
        span: Span,
        /// The trait object.
        object: String,
        /// What was asked for.
        target: String,
    },
    /// `d as? &P` where `P` doesn't implement the trait object's traits.
    DowncastNever {
        /// The file.
        file: FileId,
        /// The cast.
        span: Span,
        /// The type asked for.
        ty: String,
        /// The trait object.
        object: String,
    },
    /// `d as? &P` where `P` holds a borrow.
    DowncastBorrowed {
        /// The file.
        file: FileId,
        /// The cast.
        span: Span,
        /// The type asked for.
        ty: String,
        /// The trait object.
        object: String,
    },
    /// A coercion to a trait object where nothing records it, as a field
    /// given by shorthand.
    DynCoercionHere {
        /// The file.
        file: FileId,
        /// Where.
        span: Span,
    },
    /// `impl Copy` with a header, `impl[T] Copy for ..` (Q45.7).
    CopyHeader {
        /// The file.
        file: FileId,
        /// The trait written.
        span: Span,
    },
    /// `impl Copy` for something other than a type's item, as
    /// `Pair(i32)` or `(i32, i32)` (Q45.7).
    CopyNotItem {
        /// The file.
        file: FileId,
        /// The self type written.
        span: Span,
    },
    /// `impl Copy` for a type that can't be `Copy` (Q36.3).
    BadCopy {
        /// The file.
        file: FileId,
        /// The trait written.
        span: Span,
        /// The type.
        ty: String,
        /// Why not.
        why: NotCopy,
    },
    /// A literal of a record that leaves out fields.
    MissingFields {
        /// The file.
        file: FileId,
        /// The literal.
        span: Span,
        /// The fields left out, as `` `a`, `b` ``.
        names: String,
    },
    /// An argument of a `const` parameter that can't be known while
    /// checking.
    ConstArgumentUnknown {
        /// The file.
        file: FileId,
        /// The argument.
        span: Span,
    },
    /// An untyped integer `const` used where its value doesn't fit.
    ConstTooLarge {
        /// The file.
        file: FileId,
        /// The use.
        span: Span,
        /// The `const`'s value.
        value: dashu_int::IBig,
        /// The type the use gives it.
        ty: String,
    },
    /// An integer literal too large, or negative, for its type.
    LiteralTooLarge {
        /// The file.
        file: FileId,
        /// The literal.
        span: Span,
        /// Its type.
        ty: String,
    },
    /// A `let` whose literal type nothing fixed (Q26.3).
    UnfixedLiteral {
        /// The file.
        file: FileId,
        /// The binding.
        span: Span,
    },
    /// An operator on a primitive type it doesn't apply to.
    BadOperand {
        /// The file.
        file: FileId,
        /// The operation.
        span: Span,
        /// The operator.
        op: String,
        /// The type.
        ty: String,
    },
    /// An `as` cast between types it doesn't convert.
    BadCast {
        /// The file.
        file: FileId,
        /// The cast.
        span: Span,
        /// The value's type.
        from: String,
        /// The target type.
        to: String,
    },
    /// A type-building `fn` whose body ends with something that isn't a
    /// type, or with nothing.
    TypeFnNotType {
        /// The file.
        file: FileId,
        /// The value, or the `fn`'s name.
        span: Span,
    },
    /// A type whose calls nest deeper than the limit while expanding, as
    /// one that builds `Grow(List(T))` inside `Grow(T)` does.
    TypeTooDeep {
        /// The file.
        file: FileId,
        /// The type written where expanding started.
        span: Span,
    },
    /// Expanding types used up the fuel for the program.
    TypeFuel {
        /// The file.
        file: FileId,
        /// The type being expanded when it ran out.
        span: Span,
    },
    /// Code run while checking panicked.
    EvalPanic {
        /// The file.
        file: FileId,
        /// Where it panicked.
        span: Span,
        /// Why.
        message: String,
    },
    /// Code run while checking used more than its fuel.
    EvalFuel {
        /// The file.
        file: FileId,
        /// What was being evaluated.
        span: Span,
    },
    /// Code run while checking nested calls too deeply.
    EvalTooDeep {
        /// The file.
        file: FileId,
        /// What was being evaluated.
        span: Span,
    },
    /// A type-building `fn` that couldn't be run while checking for the
    /// arguments a type gives it, with nothing else to say why: never
    /// left as a type quietly not built.
    TypeFnNotRun {
        /// The file.
        file: FileId,
        /// The `fn`'s name.
        span: Span,
    },
    /// A `const` whose value, evaluated while checking, needs itself
    /// (Q44.2).
    ConstCycle {
        /// The file.
        file: FileId,
        /// The `const`'s name.
        span: Span,
    },
    /// A `const` type alias whose value comes back to itself.
    TypeAliasCycle {
        /// The file.
        file: FileId,
        /// The alias's name.
        span: Span,
    },
    /// A type in a header's `: !..` that isn't a computed marker (Q34.4).
    UnknownMarker {
        /// The file.
        file: FileId,
        /// The name.
        span: Span,
    },
    /// A type a run gave back with markers given up, as by
    /// `core::marker::without`, that isn't a record, object, view or enum
    /// written in place (Q34.4): found once a parameter's argument is in.
    WithoutNamedType {
        /// The file.
        file: FileId,
        /// The type-building `fn` or `const` the run made it for.
        span: Span,
        /// The type given.
        ty: String,
    },
    /// `_` on a record written inline, which is structural, so it can't
    /// grow without becoming another type (Q30.8).
    InlineNonExhaustive {
        /// The file.
        file: FileId,
        /// The record.
        span: Span,
    },
    /// A warning: a new binding whose name starts with an upper-case
    /// letter, probably a `const` that isn't in scope (Q24, AIR 3).
    CapitalBinding {
        /// The file.
        file: FileId,
        /// The binding's name.
        span: Span,
    },
    /// A warning: a `pub` item's interface names an item that isn't `pub`,
    /// which other components can't name (Q30.7).
    PrivateInPublic {
        /// The file.
        file: FileId,
        /// The path in the interface.
        span: Span,
    },
    /// An item of another component that is not `pub` (S18).
    NotExported {
        /// The file.
        file: FileId,
        /// The name.
        span: Span,
    },
    /// A name that two `*` imports give different meanings.
    Ambiguous {
        /// The file.
        file: FileId,
        /// The name.
        span: Span,
    },
    /// A name or path that refers to nothing.
    Unresolved {
        /// The file.
        file: FileId,
        /// The name, or the path segment that failed.
        span: Span,
    },
    /// `super` in the root module.
    SuperAtRoot {
        /// The file.
        file: FileId,
        /// The `super` segment.
        span: Span,
    },
    /// `#[lang = ".."]` with a name the compiler doesn't know.
    UnknownLangItem {
        /// The file.
        file: FileId,
        /// The attribute.
        span: Span,
    },
    /// `#[lang = ".."]` given twice for one name.
    DuplicateLangItem {
        /// The file of the second one.
        file: FileId,
        /// The second attribute.
        span: Span,
    },
    /// A lang item `core` must provide is missing, or lacks a member that
    /// desugared code uses (such as `Iterator`'s `next`).
    MissingLangItem {
        /// The name, as written in `#[lang = ".."]`, or `Name::member`.
        name: &'static str,
    },
    /// `break` outside a loop or labeled block.
    BreakOutsideLoop {
        /// The file.
        file: FileId,
        /// The `break`.
        span: Span,
    },
    /// `continue` outside a loop.
    ContinueOutsideLoop {
        /// The file.
        file: FileId,
        /// The `continue`.
        span: Span,
    },
    /// `break 'a` or `continue 'a` with no enclosing `'a:`.
    UndeclaredLabel {
        /// The file.
        file: FileId,
        /// The label.
        span: Span,
    },
    /// `continue 'a` where `'a` labels a block, not a loop.
    ContinueToBlock {
        /// The file.
        file: FileId,
        /// The `continue`.
        span: Span,
    },
    /// `break value` that leaves a `while` or `for` loop, which evaluates
    /// to `()`.
    BreakWithValueInLoop {
        /// The file.
        file: FileId,
        /// The `break`.
        span: Span,
        /// `while` or `for`.
        kind: LoopKind,
    },
    /// An unlabeled `break` or `continue` directly inside a labeled block:
    /// it would leave the loop around the block, which is easy to misread.
    UnlabeledJumpInLabeledBlock {
        /// The file.
        file: FileId,
        /// The `break` or `continue`.
        span: Span,
    },
    /// An unlabeled `break` or `continue` in a `while` condition.
    JumpInWhileCondition {
        /// The file.
        file: FileId,
        /// The `break` or `continue`.
        span: Span,
    },
}

/// The loops whose value is always `()`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopKind {
    /// `while` and `while let`.
    While,
    /// `for`.
    For,
}

/// What a parameter of a type-building `fn` takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArgKind {
    /// A type, for `const T: type`.
    Type,
    /// A value, for `const N: usize`.
    Value,
    /// A lifetime, for `'a`.
    Lifetime,
}

impl fmt::Display for ArgKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Type => "a type",
            Self::Value => "a value",
            Self::Lifetime => "a lifetime",
        })
    }
}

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
            | Self::NotAType { file, span }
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
            | Self::UnfixedLiteral { file, span }
            | Self::BadOperand { file, span, .. }
            | Self::BadCast { file, span, .. }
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
                "a record written inline belongs to no module, so its fields take no `priv`; name the record with a `const` to hide a field",
            ),
            Self::NotAType { .. } => f.write_str("this names no type"),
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
                "`{ty}` and a structural record convert only where every field is visible, and `{field}` is hidden here"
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
                "a record written inline is structural, so it can't be marked `_` to grow later; name the record with a `const`",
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
