//! Typed AIR diagnostics.

mod show;

use crate::prim::Prim;
use crate::reasons::{Impurity, NoLiteral, NotCopy, NotDyn, PatternKind};
use crate::res::DefId;
use crate::types::TyId;
use cyallo_hir::LangDecl;
use cyallo_lexer::Symbol;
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
    /// `Self` where no `impl`, trait or constraint around it gives it a
    /// meaning.
    NoSelfType {
        /// The file.
        file: FileId,
        /// The `Self`.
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
    /// `priv` on a field of a record written inline, which has no routines
    /// of its own to build it (S18).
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
    /// Something that isn't a trait where one is named: after `dyn`, as
    /// a bound or supertrait, or as an `impl`'s trait.
    NotATrait {
        /// The file.
        file: FileId,
        /// What is written there.
        span: Span,
    },
    /// A built-in type's name in type position that names something else
    /// in scope, which hides the type: `f64` with a `proc f64` declared.
    ShadowedPrimitive {
        /// The file.
        file: FileId,
        /// The name.
        span: Span,
        /// What the name names.
        hider: crate::reasons::Hider,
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
    /// A pattern that can't match the type it is matched against, as a
    /// tuple pattern against a number (stage 3).
    PatternMismatch {
        /// The file.
        file: FileId,
        /// The pattern.
        span: Span,
        /// The type matched.
        expected: TyId,
        /// What the pattern is.
        found: PatternKind,
    },
    /// A value whose type isn't the one expected (stage 3).
    TypeMismatch {
        /// The file.
        file: FileId,
        /// The value.
        span: Span,
        /// The type expected, as written.
        expected: TyId,
        /// The type found.
        found: TyId,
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
        ty: TyId,
    },
    /// A field that the type doesn't have.
    NoField {
        /// The file.
        file: FileId,
        /// The access, or the literal's field.
        span: Span,
        /// The type.
        ty: TyId,
        /// The field.
        name: FieldKey,
    },
    /// A method or associated item the type doesn't have.
    NoMethod {
        /// The file.
        file: FileId,
        /// The call or path.
        span: Span,
        /// The type.
        ty: TyId,
        /// The method.
        name: Symbol,
    },
    /// `T::[..]` or `T::{ .. }` on a type without `FromList` or
    /// `FromFields`.
    NoInitializer {
        /// The file.
        file: FileId,
        /// The initializer.
        span: Span,
        /// The type.
        ty: TyId,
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
        ty: TyId,
        /// The field.
        name: Symbol,
    },
    /// A conversion to a view that requires a field the source has not.
    ViewMissingField {
        /// The file.
        file: FileId,
        /// The value converted.
        span: Span,
        /// The field.
        field: Symbol,
        /// The source's type.
        source: TyId,
    },
    /// A conversion to a view whose field has another type in the source.
    ViewFieldType {
        /// The file.
        file: FileId,
        /// The value converted.
        span: Span,
        /// The field.
        field: Symbol,
        /// Its type in the view.
        view: TyId,
        /// Its type in the source.
        found: TyId,
        /// The source's type.
        source: TyId,
    },
    /// A conversion to a view that requires a field the source has but
    /// doesn't guarantee.
    ViewFieldMayBeMissing {
        /// The file.
        file: FileId,
        /// The value converted.
        span: Span,
        /// The field.
        field: Symbol,
        /// The source's type.
        source: TyId,
    },
    /// A conversion to a `dynamic` view of a value that holds a borrowed
    /// lifetime (Q45.6).
    ViewOfBorrowed {
        /// The file.
        file: FileId,
        /// The value converted.
        span: Span,
        /// The source's type.
        source: TyId,
    },
    /// A warning: a view's optional field a record can never have.
    ViewFieldNever {
        /// The file.
        file: FileId,
        /// The value converted.
        span: Span,
        /// The field.
        field: Symbol,
        /// The source's type.
        source: TyId,
    },
    /// `x.m()` where several traits in scope give `m` (Q35.5).
    AmbiguousMethod {
        /// The file.
        file: FileId,
        /// The call or path.
        span: Span,
        /// The method.
        name: Symbol,
        /// The traits, as text.
        traits: Vec<DefId>,
    },
    /// A field used where it is hidden (Q30.1).
    HiddenField {
        /// The file.
        file: FileId,
        /// The use.
        span: Span,
        /// The record.
        ty: TyId,
        /// The field.
        name: Symbol,
    },
    /// A literal of a type it can't build here: a record (Q30.2, Q30.8),
    /// or a variant that holds none.
    CantBuild {
        /// The file.
        file: FileId,
        /// The literal.
        span: Span,
        /// The type.
        ty: TyId,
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
        ty: TyId,
    },
    /// A `match` on another component's enum marked `_` without a
    /// catch-all (Q30.8).
    MatchNeedsCatchAll {
        /// The file.
        file: FileId,
        /// The `match`.
        span: Span,
        /// The enum.
        ty: TyId,
    },
    /// `delete` through `&` or `frozen gc` (Q36.7).
    DeleteNeedsMut {
        /// The file.
        file: FileId,
        /// The `delete`.
        span: Span,
        /// What the field is reached through.
        ty: TyId,
    },
    /// Code run while checking built more than the memory limit allows.
    EvalMemory {
        /// The file.
        file: FileId,
        /// What was being evaluated.
        span: Span,
    },
    /// An anonymous record as a named one where a field of the named one
    /// is hidden (Q30.3).
    HiddenConversion {
        /// The file.
        file: FileId,
        /// The value converted.
        span: Span,
        /// The hidden field.
        field: Symbol,
        /// The named record.
        ty: TyId,
    },
    /// An assignment to something that can't keep the value.
    Unassignable {
        /// The file.
        file: FileId,
        /// What is assigned to.
        span: Span,
        /// Why it can't be.
        why: Unassignable,
    },
    /// A write into a `frozen gc` object (Q34.2).
    FrozenWrite {
        /// The file.
        file: FileId,
        /// What is written to.
        span: Span,
        /// The frozen pointer's type.
        ty: TyId,
    },
    /// A `gc ref` that can't be made or written (Q34.5).
    BadGcRef {
        /// The file.
        file: FileId,
        /// The `gc ref`.
        span: Span,
        /// Why not.
        why: GcRefWhy,
    },
    /// A trait member implemented as a `fn` where the trait says `proc`,
    /// or the other way round.
    MemberKind {
        /// The file.
        file: FileId,
        /// The member's name in the `impl`.
        span: Span,
        /// The member.
        name: Symbol,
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
        ty: TyId,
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
    /// `R::Item` where nothing gives `R` an associated type `Item`.
    NoAssociatedType {
        /// The file.
        file: FileId,
        /// The path.
        span: Span,
        /// The type it starts with.
        ty: TyId,
        /// The name.
        name: Symbol,
    },
    /// An associated type whose value leads back to itself, or to ever
    /// larger types: `const Item = <R as T>::Item;` in `impl T for R`.
    EndlessAssociatedType {
        /// The file.
        file: FileId,
        /// The path.
        span: Span,
    },
    /// `R::Item` where several traits give `R` an `Item`.
    AmbiguousAssociatedType {
        /// The file.
        file: FileId,
        /// The path.
        span: Span,
        /// The name.
        name: Symbol,
        /// Each trait and self type that gives it.
        impls: Box<[(TyId, TyId)]>,
    },
    /// Several `impl`s of one trait fit a use, and nothing says which.
    AmbiguousImpl {
        /// The file.
        file: FileId,
        /// The use.
        span: Span,
        /// Each one's trait and self type, as written.
        impls: Box<[(TyId, TyId)]>,
    },
    /// An `impl` of a trait for a type an earlier `impl` of it may be for.
    OverlappingImpls {
        /// The file of the later one.
        file: FileId,
        /// Its self type.
        span: Span,
        /// Its self type, as written.
        ty: TyId,
        /// Its trait, as written.
        trait_ty: TyId,
    },
    /// A generic routine used with a type that doesn't meet a bound.
    BoundNotMet {
        /// The file.
        file: FileId,
        /// The routine's name where it is used.
        span: Span,
        /// The type inferred.
        ty: TyId,
        /// The trait it doesn't implement.
        bound: TyId,
        /// The parameter.
        param: Symbol,
    },
    /// A parameter of an `impl` that neither its self type nor its trait
    /// names.
    UnconstrainedParam {
        /// The file.
        file: FileId,
        /// The parameter.
        span: Span,
        /// Its name.
        name: Symbol,
    },
    /// A trait member used, as `Trait::m(x)`, `for` or `?` do, on a type
    /// that doesn't implement the trait.
    NotImplemented {
        /// The file.
        file: FileId,
        /// The call.
        span: Span,
        /// The type it is used on.
        ty: TyId,
        /// The trait.
        bound: TyId,
    },
    /// A trait `impl` without a member its trait has no default for.
    MissingMember {
        /// The file.
        file: FileId,
        /// The `impl`'s self type.
        span: Span,
        /// The member.
        name: Symbol,
    },
    /// A member whose parameters or result aren't what its trait declares.
    MemberSignature {
        /// The file.
        file: FileId,
        /// The member.
        span: Span,
        /// Its name.
        name: Symbol,
        /// The trait.
        trait_ty: TyId,
    },
    /// A member of a trait `impl` that its trait doesn't declare.
    NotAMember {
        /// The file.
        file: FileId,
        /// The member.
        span: Span,
        /// Its name.
        name: Symbol,
        /// The trait.
        trait_ty: TyId,
    },
    /// A type that keeps a `gc` pointer in memory the collector doesn't
    /// scan: `rc X`, `weak rc X`, `Box(X)` or `Vec(X)` where `X` holds a
    /// `gc T`, `frozen gc T` or `weak gc T` (Q60.8).
    PlainGcInHeap {
        /// The file.
        file: FileId,
        /// Where the type is written, or the expression that has it.
        span: Span,
        /// The `rc`, `Box` or `Vec`.
        ty: TyId,
        /// What it keeps.
        inner: TyId,
    },
    /// A `frozen gc` object whose type isn't `Sync`: tasks share it, so
    /// nothing in it may change without synchronization (Q34.2).
    FrozenNotSync {
        /// The file.
        file: FileId,
        /// Where the type is written, or the object is allocated.
        span: Span,
        /// What the object holds.
        ty: TyId,
    },
    /// A type that holds itself by value, and so has no size.
    InfiniteType {
        /// The file.
        file: FileId,
        /// The name of the type.
        span: Span,
        /// The type.
        ty: TyId,
    },
    /// A type that isn't `Sized` given for a parameter that needs it: every
    /// generic parameter does unless its bound says `?Sized` (Q41.3).
    NotSized {
        /// The file.
        file: FileId,
        /// Where the type is given.
        span: Span,
        /// The type.
        ty: TyId,
        /// The parameter.
        param: Symbol,
    },
    /// A lifetime that nothing around it declares (Q33).
    UndeclaredLifetime {
        /// The file.
        file: FileId,
        /// The lifetime.
        span: Span,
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
        marker: LangDecl,
    },
    /// A value seen as a trait object whose type doesn't implement one
    /// of its traits.
    DynNotImplemented {
        /// The file.
        file: FileId,
        /// The coerced expression.
        span: Span,
        /// The value's type.
        ty: TyId,
        /// The trait.
        name: TyId,
    },
    /// A trait a trait object can't stand for.
    DynIncompatible {
        /// The file.
        file: FileId,
        /// The coerced expression.
        span: Span,
        /// The trait.
        name: TyId,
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
        ty: TyId,
    },
    /// A method called through a trait object that isn't in its vtable.
    DynMethod {
        /// The file.
        file: FileId,
        /// The call.
        span: Span,
        /// The method.
        name: Symbol,
        /// The trait object.
        object: TyId,
    },
    /// `d as? T` on a reference to a trait object, where `T` isn't a
    /// reference to a sized type, or is `&mut` where `d` is `&`.
    DowncastTarget {
        /// The file.
        file: FileId,
        /// The cast.
        span: Span,
        /// The trait object.
        object: TyId,
        /// What was asked for.
        target: TyId,
    },
    /// `d as? &P` where `P` doesn't implement the trait object's traits.
    DowncastNever {
        /// The file.
        file: FileId,
        /// The cast.
        span: Span,
        /// The type asked for.
        ty: TyId,
        /// The trait object.
        object: TyId,
    },
    /// `d as? &P` where `P` holds a borrow.
    DowncastBorrowed {
        /// The file.
        file: FileId,
        /// The cast.
        span: Span,
        /// The type asked for.
        ty: TyId,
        /// The trait object.
        object: TyId,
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
        ty: TyId,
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
        names: Vec<Symbol>,
    },
    /// An argument of a `const` parameter that can't be known while
    /// checking.
    ConstArgumentUnknown {
        /// The file.
        file: FileId,
        /// The argument.
        span: Span,
    },
    /// A value a type needs while checking that depends on a parameter of
    /// a routine that isn't a type-building `fn`, known only for each call
    /// (Q44.10): `N + 1` in `fn g(const N: usize) -> [N + 1]u8`, or `N` in
    /// `fn h(const N: usize) -> MyVec(N)` when `MyVec` computes from it.
    ParamInType {
        /// The file.
        file: FileId,
        /// The value.
        span: Span,
        /// The routine whose parameter it depends on.
        routine: DefId,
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
        ty: TyId,
    },
    /// An integer literal too large, or negative, for its type.
    LiteralTooLarge {
        /// The file.
        file: FileId,
        /// The literal.
        span: Span,
        /// Its type.
        ty: Prim,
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
        op: &'static str,
        /// The type.
        ty: TyId,
    },
    /// A change to `a[i]`, where `a`'s type has `Index` but no
    /// `IndexMut`.
    NoIndexMut {
        /// The file.
        file: FileId,
        /// The indexing.
        span: Span,
        /// The type indexed.
        ty: TyId,
    },
    /// An operation on a value whose type nothing fixed by the end of the
    /// body, as Rust's E0282.
    TypeNeeded {
        /// The file.
        file: FileId,
        /// The operation.
        span: Span,
    },
    /// `f::[..]` with another number of arguments than `f`'s brackets
    /// take.
    GenericArgumentCount {
        /// The file.
        file: FileId,
        /// The instantiation.
        span: Span,
        /// How many its brackets take.
        expected: u32,
        /// How many were given.
        found: u32,
    },
    /// A path in value position that names no value: a module or a
    /// component.
    NotAValue {
        /// The file.
        file: FileId,
        /// The path.
        span: Span,
    },
    /// A path naming a variant its enum doesn't have.
    NoVariant {
        /// The file.
        file: FileId,
        /// The path.
        span: Span,
        /// The enum.
        ty: TyId,
        /// The name.
        name: Symbol,
    },
    /// `T::NAME` where `T` has no variant, routine or `const` `NAME`.
    NoAssociated {
        /// The file.
        file: FileId,
        /// The path.
        span: Span,
        /// The type.
        ty: TyId,
        /// The name.
        name: Symbol,
    },
    /// A `const` of an `impl`, reached through its type as `P::ZERO`, used
    /// as a value or a pattern, which isn't built yet.
    AssociatedConstValue {
        /// The file.
        file: FileId,
        /// The path.
        span: Span,
    },
    /// `e.[..]` on a value that isn't a generic routine named by its path:
    /// no `Specialize` trait exists yet (Q21).
    NotSpecializable {
        /// The file.
        file: FileId,
        /// The expression.
        span: Span,
        /// The value's type.
        ty: TyId,
    },
    /// A variant holding a value, matched by its path alone, as `Some`.
    VariantNeedsPayload {
        /// The file.
        file: FileId,
        /// The pattern.
        span: Span,
        /// How to match the value: `(..)` or `{ .. }`.
        written: &'static str,
    },
    /// A struct pattern without `..` that leaves out fields.
    PatternMissingFields {
        /// The file.
        file: FileId,
        /// The pattern.
        span: Span,
        /// The fields left out, as `` `a`, `b` ``.
        names: Vec<Symbol>,
    },
    /// An `as` cast between types it doesn't convert.
    BadCast {
        /// The file.
        file: FileId,
        /// The cast.
        span: Span,
        /// The value's type.
        from: TyId,
        /// The target type.
        to: TyId,
    },
    /// `as` from a number to one that can't hold each of its values: `as`
    /// only widens (Q47).
    NarrowingCast {
        /// The file.
        file: FileId,
        /// The cast.
        span: Span,
        /// The value's type.
        from: Prim,
        /// The target type.
        to: Prim,
    },
    /// [`Self::NarrowingCast`] where a type is a ranged integer (Q61).
    NarrowingRange {
        /// The file.
        file: FileId,
        /// The cast.
        span: Span,
        /// The value's type.
        from: TyId,
        /// The target type.
        to: TyId,
    },
    /// `bool in 0..=1`: only an integer type takes a range (Q61).
    RangeBase {
        /// The file.
        file: FileId,
        /// The range's first written end.
        span: Span,
        /// The type.
        ty: TyId,
    },
    /// An end of a ranged integer its base can't hold on every target.
    RangeEndOutside {
        /// The file.
        file: FileId,
        /// The range's first written end.
        span: Span,
        /// The end.
        value: dashu_int::IBig,
        /// The base.
        ty: Prim,
    },
    /// An end of a ranged integer that isn't an integer.
    RangeEndNotInteger {
        /// The file.
        file: FileId,
        /// The end.
        span: Span,
    },
    /// `u8 in 9..=0`, which holds nothing.
    EmptyRange {
        /// The file.
        file: FileId,
        /// The range's first end.
        span: Span,
    },
    /// An integer literal that isn't in its ranged type.
    LiteralOutOfRange {
        /// The file.
        file: FileId,
        /// The literal.
        span: Span,
        /// Its type.
        ty: TyId,
    },
    /// `as?` between numbers, which convert with `TryFrom` (Q47).
    CheckedNumberCast {
        /// The file.
        file: FileId,
        /// The cast.
        span: Span,
        /// The target type.
        to: Prim,
    },
    /// `as?` between types it doesn't convert.
    BadCheckedCast {
        /// The file.
        file: FileId,
        /// The cast.
        span: Span,
        /// The value's type.
        from: Prim,
        /// The target type.
        to: Prim,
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
    /// A field or variant of a type-building `fn`'s type written as a path
    /// through one of its parameters, `T::Item`, which a call of the `fn`
    /// can't work out yet.
    ProjectionInBuiltType {
        /// The file.
        file: FileId,
        /// The path.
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
        ty: TyId,
    },
    /// `_` on a record written inline, which no other component can name
    /// (Q30.8).
    InlineNonExhaustive {
        /// The file.
        file: FileId,
        /// The record.
        span: Span,
    },
    /// An `impl` for a record or enum written in its header: a type of its
    /// own that nothing else can name, so the `impl` could never be used
    /// ("Type identity").
    InlineImpl {
        /// The file.
        file: FileId,
        /// The record or enum.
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
/// A field as an access names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldKey {
    /// A record's, object's or view's field.
    Name(Symbol),
    /// A tuple's, as the `1` in `t.1`.
    Index(u32),
}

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

/// Why there can be no such `gc ref`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GcRefWhy {
    /// The place doesn't lie inline in a `gc` object.
    NotInGc,
    /// The object is frozen, so only a `frozen gc ref` refers into it.
    Frozen,
    /// The object may change, so no `frozen gc ref` refers into it.
    NotFrozen,
    /// What it refers to has no fixed size.
    Unsized,
}

/// Why an expression can't be assigned to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unassignable {
    /// It isn't a place: a value, such as a call's, or an item's name.
    NotAPlace,
    /// It is part of a temporary value, dropped with whatever is written.
    Temporary,
}
