//! Typed parse diagnostics. Parsing never aborts: each problem becomes a
//! [`ParseError`] in a list, next to an `Error` node in the tree.

use std::fmt;

use cyallo_lexer::{Span, TokenKind};

use crate::ast::ShapeKind;
use crate::describe::Describe;

/// What the parser was looking for when it found something else.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Expected {
    /// The start of an expression.
    Expression,
    /// The start of a type.
    Type,
    /// The start of a pattern.
    Pattern,
    /// One particular token.
    Token(TokenKind),
    /// An identifier.
    Identifier,
    /// A field name or a tuple index after `.`.
    FieldName,
    /// A block, `{ .. }`.
    Block,
    /// Closure parameters, `|..|` or `||`.
    ClosureParams,
    /// A variable or `self` in a capture list.
    CaptureTarget,
    /// `loop`, `while`, `for` or a block after a label.
    LabeledExpression,
    /// The end of a range pattern: a literal or a path.
    RangePatternEnd,
    /// An item: `const`, `fn`, `proc`, `impl`, `mod` or `use`.
    Item,
    /// A routine parameter.
    Param,
    /// A use tree: a path, `*` or `{ .. }`.
    UseTree,
    /// A world entry: `import`, `export` or `include` (S29).
    WorldEntry,
}

impl fmt::Display for Expected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Expression => f.write_str("an expression"),
            Self::Type => f.write_str("a type"),
            Self::Pattern => f.write_str("a pattern"),
            Self::Token(kind) => write!(f, "{}", Describe(*kind)),
            Self::Identifier => f.write_str("an identifier"),
            Self::FieldName => f.write_str("a field name or tuple index"),
            Self::Block => f.write_str("a block"),
            Self::ClosureParams => f.write_str("closure parameters `|..|`"),
            Self::CaptureTarget => f.write_str("a variable or `self` to capture"),
            Self::LabeledExpression => f.write_str("`loop`, `while`, `for` or a block"),
            Self::RangePatternEnd => f.write_str("a literal or path"),
            Self::Item => f.write_str("an item"),
            Self::Param => f.write_str("a parameter"),
            Self::UseTree => f.write_str("a path, `*` or `{`"),
            Self::WorldEntry => f.write_str("`import`, `export` or `include`"),
        }
    }
}

/// An opening delimiter that was not closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delimiter {
    /// `(`.
    Paren,
    /// `[`.
    Bracket,
    /// `{`.
    Brace,
    /// `.{`.
    DotBrace,
    /// The `|` that opens closure parameters.
    Bar,
}

impl Delimiter {
    /// The token that closes it.
    pub fn closer(self) -> TokenKind {
        match self {
            Self::Paren => TokenKind::RParen,
            Self::Bracket => TokenKind::RBracket,
            Self::Brace | Self::DotBrace => TokenKind::RBrace,
            Self::Bar => TokenKind::Or,
        }
    }

    /// The token that opens it.
    pub fn opener(self) -> TokenKind {
        match self {
            Self::Paren => TokenKind::LParen,
            Self::Bracket => TokenKind::LBracket,
            Self::Brace => TokenKind::LBrace,
            Self::DotBrace => TokenKind::DotBrace,
            Self::Bar => TokenKind::Or,
        }
    }
}

/// A pointer-type word that needs a particular pointer after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Qualifier {
    /// `weak`, followed by `gc` or `rc`.
    Weak,
    /// `pinned`, followed by `gc`.
    Pinned,
    /// `indirect`, followed by `gc`.
    Indirect,
    /// `frozen`, followed by `gc` (Q34).
    Frozen,
}

impl fmt::Display for Qualifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Weak => f.write_str("`weak` must be followed by `gc` or `rc`"),
            Self::Pinned => f.write_str("`pinned` must be followed by `gc`"),
            Self::Indirect => f.write_str("`indirect` must be followed by `gc`"),
            Self::Frozen => f.write_str("`frozen` must be followed by `gc`"),
        }
    }
}

/// Where an item is written, for [`ParseError::ItemNotAllowed`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemContext {
    /// The top level of a file.
    File,
    /// An inline `mod name { .. }`.
    Module,
    /// A block.
    Block,
    /// `impl Type { .. }`.
    Impl,
    /// `impl Trait for Type { .. }`.
    TraitImpl,
    /// `trait { .. }`.
    Trait,
    /// `world { .. }`: an `export`, or the members of an `import` (S29).
    World,
}

/// One text edit: replace `span` with `text`. An empty span inserts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    /// The range replaced.
    pub span: Span,
    /// What goes there.
    pub text: String,
}

/// A suggested replacement that fixes a problem: edits that apply
/// together, in source order, with no overlap.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fix {
    /// The edits.
    pub edits: Vec<Edit>,
}

impl Edit {
    /// Replaces `span` with `text`.
    pub fn replace(span: Span, text: impl Into<String>) -> Self {
        Self {
            span,
            text: text.into(),
        }
    }

    /// Inserts `text` at `at`.
    pub fn insert(at: u32, text: impl Into<String>) -> Self {
        Self::replace(Span { start: at, end: at }, text)
    }

    /// Removes `span`.
    pub fn delete(span: Span) -> Self {
        Self::replace(span, String::new())
    }
}

impl Fix {
    /// A fix of one edit.
    pub fn one(edit: Edit) -> Self {
        Self { edits: vec![edit] }
    }

    /// A fix of several edits, in source order.
    pub fn many(edits: Vec<Edit>) -> Self {
        Self { edits }
    }
}

/// A problem found while parsing. Each variant carries the span to report.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ParseError {
    /// Something other than what the grammar allows here.
    #[error("expected {expected}, found {}", Describe(*.found))]
    Expected {
        /// What would have been accepted.
        expected: Expected,
        /// The kind of the token found instead.
        found: TokenKind,
        /// The token found.
        span: Span,
    },
    /// An opening delimiter with no matching closer.
    #[error(
        "{} is not closed: expected {}",
        Describe(.delimiter.opener()),
        Describe(.delimiter.closer())
    )]
    Unclosed {
        /// Which delimiter.
        delimiter: Delimiter,
        /// The opener.
        open: Span,
        /// Where the closer was expected.
        span: Span,
        /// The suggested replacement.
        fix: Fix,
    },
    /// `return + 1` or `continue | x`: an operator after a jump with no
    /// value, which nothing can come of (Q24, parser 14).
    #[error("{} with no value can't be combined with an operator", Describe(*.jump))]
    OperatorAfterJump {
        /// `return`, `break` or `continue`.
        jump: TokenKind,
        /// The operator.
        span: Span,
    },
    /// An array or slice type right after `impl`, where brackets are
    /// generics (S37).
    #[error("brackets right after `impl` are generics: put an array or slice type in parentheses")]
    ImplBracketType {
        /// The type.
        span: Span,
        /// The suggested replacement.
        fix: Fix,
    },
    /// `delete x` where `x` is not a field: `delete` takes a field path,
    /// `delete o.score` (S13).
    #[error("`delete` takes a field: write `delete value.field`")]
    DeleteNotField {
        /// The operand.
        span: Span,
    },
    /// `#![world(..)]`: a component's world is declared in its
    /// `cyallo.toml` (Q31).
    #[error(
        "a component's world is declared in its `cyallo.toml`, under `[world]`, not with an attribute"
    )]
    WorldAttribute {
        /// The attribute.
        span: Span,
        /// The suggested replacement.
        fix: Fix,
    },
    /// Rust's `[T; N]` or `[T]`: Cyallo writes `[N]T` and `[]T` (S37).
    #[error(
        "the length goes before the element type: write `[N]T` for an array and `[]T` for a slice"
    )]
    RustBracketType {
        /// The type.
        span: Span,
        /// The suggested replacement.
        fix: Fix,
    },
    /// `a < b < c`: comparisons do not chain.
    #[error("comparison operators cannot be chained; use parentheses")]
    ChainedComparison {
        /// The second comparison operator.
        span: Span,
    },
    /// `a..b..c`: ranges do not chain.
    #[error("range operators cannot be chained; use parentheses")]
    ChainedRange {
        /// The second range operator.
        span: Span,
    },
    /// `a..=` with no end.
    #[error("`..=` needs an end")]
    InclusiveRangeWithoutEnd {
        /// The `..=`.
        span: Span,
        /// The suggested replacement.
        fix: Fix,
    },
    /// `u8 in 0..10`: a ranged integer's end is included, so that one range
    /// has one spelling (S44).
    #[error("a ranged integer includes its end: write `0..=9`, not `0..10`")]
    ExclusiveRangeType {
        /// The `..`.
        span: Span,
        /// The suggested replacement.
        fix: Fix,
    },
    /// `&u8 in 0..=9`: a range after a prefixed type (S44).
    #[error(
        "a range can't follow a type with a prefix, such as `&` or `[4]`: name the ranged type, as in `const Digit = u8 in 0..=9;`, and write `&Digit`"
    )]
    RangeAfterPrefix {
        /// The type, with its range.
        span: Span,
    },
    /// `f(x) in 0..=9`: `in` gives a type its range, and tests nothing
    /// (S44).
    #[error(
        "`in` gives an integer type its range, and doesn't test a value: write `(0..=9).contains(&x)`"
    )]
    RangeAfterValue {
        /// The `in`.
        span: Span,
    },
    /// `x as T?`, `x as T.f` or `x as T[i]`: a cast needs parentheses
    /// before a postfix operator.
    #[error("a cast must be put in parentheses before a postfix operator")]
    PostfixAfterCast {
        /// The postfix operator.
        span: Span,
        /// The suggested replacement.
        fix: Fix,
    },
    /// `*e`, Rust's dereference, which is written `e.*` (S39).
    #[error("a dereference is written after its operand: `x.*`, not `*x`")]
    PrefixDeref {
        /// The `*`.
        span: Span,
        /// The suggested replacement.
        fix: Fix,
    },
    /// `<..>`, `::<..>` or `::[..]` after a type, whose arguments go in
    /// parentheses.
    #[error("a type takes its arguments in parentheses, as in `List(i32)`")]
    TypeArgumentsNotInParens {
        /// The `<` or `[`.
        span: Span,
        /// The suggested replacement.
        fix: Fix,
    },
    /// `Iterator(Item = T)`: a constraint on an associated `const` in
    /// parentheses, where a call's arguments go (S34).
    #[error(
        "a constraint on an associated `const` goes in brackets after the trait: write `Iterator[Item = T]`, not `Iterator(Item = T)`"
    )]
    ConstraintNotInBrackets {
        /// From the first misplaced constraint to the end of the last.
        span: Span,
        /// The path type rewritten with every constraint in brackets.
        fix: Fix,
    },
    /// `-` before a literal pattern that is not a number.
    #[error("only a number can be negated")]
    NegatedPattern {
        /// The `-` and the literal.
        span: Span,
    },
    /// `..` as a pattern anywhere but in a tuple or variant pattern.
    #[error("`..` can only be an element of a tuple or variant pattern")]
    RestPatternOutsideTuple {
        /// The `..`.
        span: Span,
    },
    /// `..` twice in one tuple or variant pattern.
    #[error("`..` can be used only once here")]
    SecondRestPattern {
        /// The second one.
        span: Span,
        /// The suggested replacement.
        fix: Fix,
    },
    /// `use *;`, `use {};`, `use self;` and the like.
    #[error("this `use` names nothing to import")]
    UseNamesNothing {
        /// The tree.
        span: Span,
    },
    /// `unsafe { .. }` in the body of a `fn` or a `fn` closure (S25).
    #[error("a `fn` has nothing unsafe to do: unchecked operations are all `proc`s")]
    UnsafeBlockInFn {
        /// The word.
        span: Span,
        /// `fn` made a `proc`, for a routine; none for a closure, whose
        /// capture list a `proc` would need.
        fix: Option<Fix>,
    },
    /// `unsafe { .. }` in a `const` declaration, which is a pure context
    /// (S25).
    #[error("a `const` has to be pure: unchecked operations are all `proc`s")]
    UnsafeBlockInConst {
        /// The word.
        span: Span,
    },
    /// `unsafe fn`: a `fn` is never unsafe (S25).
    #[error("a `fn` can't be `unsafe`: unchecked operations are all `proc`s")]
    UnsafeFn {
        /// The word.
        span: Span,
        /// The suggested replacement.
        fix: Fix,
    },
    /// `unsafe impl`: only a `proc` or a block takes the word (S25).
    #[error("an `impl` can't be `unsafe`: only a `proc` or a block can")]
    UnsafeImpl {
        /// The word.
        span: Span,
        /// The suggested replacement.
        fix: Fix,
    },
    /// `::<..>`, Rust's way to write explicit arguments.
    #[error("explicit arguments are written `::[..]`, not `::<..>`")]
    AngleBracketArguments {
        /// The `<`.
        span: Span,
        /// The suggested replacement.
        fix: Fix,
    },
    /// A closure with neither `fn` nor `proc` before its parameters.
    #[error("a closure must start with `fn` or `proc`")]
    ClosureWithoutKind {
        /// The closure.
        span: Span,
        /// The suggested replacement.
        fix: Fix,
    },
    /// A `proc` closure without a capture list.
    #[error("a `proc` closure needs a capture list, such as `[]`")]
    ProcWithoutCaptures {
        /// Where the list should be.
        span: Span,
        /// The suggested replacement.
        fix: Fix,
    },
    /// A `fn` closure with a capture list.
    #[error("a `fn` closure captures by copy and takes no capture list")]
    FnWithCaptures {
        /// The list.
        span: Span,
        /// The suggested replacement.
        fix: Fix,
    },
    /// A closure with `-> T` whose body is not a block.
    #[error("a closure with a return type needs a block body")]
    ClosureReturnNeedsBlock {
        /// The body.
        span: Span,
        /// The suggested replacement.
        fix: Fix,
    },
    /// `name?: T` in a `record` or `object`.
    #[error("only `dynamic` fields can be optional, not `{}` fields", shape_word(*.shape))]
    OptionalFieldOutsideDynamic {
        /// The shape the field is in.
        shape: ShapeKind,
        /// The `?`.
        span: Span,
        /// The suggested replacement.
        fix: Fix,
    },
    /// `pub` on a field: a field takes its record's visibility, and only
    /// `priv` narrows it.
    #[error("a field takes its record's visibility: only `priv` narrows it")]
    PubOnField {
        /// The `pub`.
        span: Span,
        /// The suggested replacement.
        fix: Fix,
    },
    /// `pub` or `priv` on an enum variant, which takes the enum's
    /// visibility.
    #[error("a variant takes its enum's visibility: write no `pub` or `priv` on it")]
    VisibilityOnVariant {
        /// The `pub` or `priv`.
        span: Span,
        /// The suggested replacement.
        fix: Fix,
    },
    /// `pub` or `priv` on a field of `dynamic { .. }`, which is a view of
    /// another value's fields.
    #[error("a `dynamic` field takes no visibility: it is a view of what the viewed value has")]
    PubFieldInView {
        /// The `pub`.
        span: Span,
        /// The suggested replacement.
        fix: Fix,
    },
    /// `_` in `dynamic { .. }`, which is a view: it is open with `..`.
    #[error(
        "`_` marks a record or enum that may grow; a `dynamic` view that allows more fields is open with `..`"
    )]
    NonExhaustiveView {
        /// The `_`.
        span: Span,
        /// The suggested replacement.
        fix: Fix,
    },
    /// A marker in a type's header without its `!`: `record: Plain {}`.
    #[error(
        "a type's header lists the markers it gives up, each after `!`: `record: !Plain {{ .. }}`"
    )]
    MarkerWithoutBang {
        /// The marker's first token.
        span: Span,
        /// The suggested insertion: `!`.
        fix: Fix,
    },
    /// `..` in a `record`: only an `object` or `dynamic` view is open.
    #[error(
        "a record's fields are fixed: only an `object` or `dynamic` view can be open with `..`"
    )]
    OpenRecord {
        /// The `..`.
        span: Span,
        /// The suggested replacement.
        fix: Fix,
    },
    /// `weak`, `pinned` or `indirect` without the pointer it needs.
    #[error("{qualifier}")]
    MissingPointer {
        /// Which word.
        qualifier: Qualifier,
        /// The word and what follows it.
        span: Span,
        /// The suggested replacement.
        fix: Fix,
    },
    /// `let` outside an `if` or `while` condition and a `match` guard.
    #[error("`let` is only allowed in an `if` or `while` condition, or a `match` guard")]
    LetOutsideCondition {
        /// The `let` expression.
        span: Span,
    },
    /// A `let` as an operand of anything but `&&`.
    #[error("a `let` can only be joined with `&&`")]
    LetNotUnderAnd {
        /// The operator.
        span: Span,
    },
    /// A statement where only declarations are allowed: the top level of
    /// a file (S20), or an inline module.
    #[error("only declarations are allowed here, not statements")]
    StatementOutsideBlock {
        /// The skipped statement.
        span: Span,
    },
    /// Rust's `struct Name`, which Cyallo writes as a `record` (S3).
    #[error("there is no `struct`: write `const {name} = record {{ .. }};`")]
    NoStruct {
        /// The name written after `struct`.
        name: String,
        /// The word `struct`.
        span: Span,
    },
    /// An item of a kind that `context` cannot hold, such as `use` in an
    /// `impl` or a `const` in a trait.
    #[error("{}", not_allowed(*.context))]
    ItemNotAllowed {
        /// Where it was written.
        context: ItemContext,
        /// The item.
        span: Span,
    },
    /// `pub` on a trait member or on a member of `impl Trait for Type`.
    #[error(
        "`pub` and `priv` are not allowed on trait members, trait implementations or world entries"
    )]
    VisibilityNotAllowed {
        /// The `pub`.
        span: Span,
        /// The suggested replacement.
        fix: Fix,
    },
    /// `pub(..)`: `pub` is the only visibility (S18).
    #[error("`pub` takes no restriction: an item is `pub`, `priv`, or visible in its component")]
    RestrictedVisibility {
        /// The parenthesized part.
        span: Span,
        /// The suggested replacement.
        fix: Fix,
    },
    /// A `fn` or `proc` with `;` instead of a body, outside a trait.
    #[error("a `fn` or `proc` needs a body here, unless it is `#[cyallo::runtime]`")]
    MissingBody {
        /// The `;`.
        span: Span,
        /// The suggested replacement.
        fix: Fix,
    },
    /// A `#[cyallo::runtime]` routine with a body: the runtime implements it.
    #[error("a `#[cyallo::runtime]` routine has no body: the runtime implements it")]
    NativeWithBody {
        /// The body.
        span: Span,
        /// The suggested replacement: `;`.
        fix: Fix,
    },
    /// `$` outside the right side of a `|>`.
    #[error("`$` is the value piped by `|>`, so it goes only on a `|>`'s right side")]
    TopicOutsidePipe {
        /// The `$`.
        span: Span,
    },
    /// A right side of `|>` that uses no `$` and isn't a callee.
    #[error(
        "the right side of `|>` uses no `$`: write `$` where the value goes, or a function to call with it"
    )]
    PipeWithoutTopic {
        /// The right side.
        span: Span,
    },
    /// `#[cyallo::runtime]` on an item that is not a `fn` or `proc`.
    #[error("only a `fn` or `proc` can be `#[cyallo::runtime]`")]
    NativeNotRoutine {
        /// The attribute.
        span: Span,
    },
    /// A `self` parameter that is not the first one.
    #[error("`self` must be the first parameter")]
    SelfNotFirst {
        /// The parameter.
        span: Span,
    },
    /// `const T: type = ..`: a `const` parameter takes no default.
    /// Inferred parameters go in brackets, `[T: Ord]` (S4).
    #[error("a `const` parameter takes no default; inferred parameters go in brackets, `[T: Ord]`")]
    ConstParamDefault {
        /// From `=` to the end of the value.
        span: Span,
        /// The suggested replacement.
        fix: Fix,
    },
    /// `const Name: T;` without a value outside a trait or a world.
    #[error("a `const` needs a value, except in a trait or a world")]
    MissingConstValue {
        /// The `;`.
        span: Span,
    },
    /// `#![..]` anywhere but the start of a file (S29).
    #[error("`#![..]` is only allowed at the start of a file")]
    InnerAttributeNotAtStart {
        /// The attribute.
        span: Span,
    },
    /// `let x = if a { b } else { c } else { .. }`: the initializer of a
    /// `let .. else` may not end with `}`.
    #[error("the value of a `let .. else` cannot end with `}}`; put it in parentheses")]
    LetElseAfterBrace {
        /// The `else`.
        span: Span,
        /// The suggested replacement.
        fix: Fix,
    },
    /// `let x = a && b else { .. }`: `&&` or `||` directly before the
    /// `else` of a `let .. else`.
    #[error(
        "the value of a `let .. else` cannot be a `&&` or `||` expression; put it in parentheses"
    )]
    LetElseAfterLazyBoolean {
        /// The `else`.
        span: Span,
        /// The suggested replacement.
        fix: Fix,
    },
    /// `x.N` with an index that does not fit in `u32`.
    #[error("tuple index is too large")]
    TupleIndexTooLarge {
        /// The number.
        span: Span,
    },
    /// Nesting deeper than the parser allows.
    #[error("nesting is too deep")]
    TooDeeplyNested {
        /// Where the limit was reached.
        span: Span,
    },
    /// A chain or nesting that would make the tree taller than
    /// [`ParseOptions::max_tree_height`](crate::ParseOptions).
    #[error("this is more than {max_height} levels deep; split it into smaller parts")]
    TreeTooTall {
        /// The first node over the limit, which became an `Error` node.
        span: Span,
        /// The limit.
        max_height: u32,
    },
    /// Tokens left after a complete expression, type or pattern.
    #[error("unexpected input after the end")]
    TrailingInput {
        /// The first token left over.
        span: Span,
    },
}

impl ParseError {
    /// A replacement that fixes the problem, if the parser knows one.
    pub fn fix(&self) -> Option<&Fix> {
        match self {
            Self::ConstraintNotInBrackets { fix, .. }
            | Self::RustBracketType { fix, .. }
            | Self::WorldAttribute { fix, .. }
            | Self::ImplBracketType { fix, .. }
            | Self::Unclosed { fix, .. }
            | Self::InclusiveRangeWithoutEnd { fix, .. }
            | Self::ExclusiveRangeType { fix, .. }
            | Self::PostfixAfterCast { fix, .. }
            | Self::PrefixDeref { fix, .. }
            | Self::TypeArgumentsNotInParens { fix, .. }
            | Self::SecondRestPattern { fix, .. }
            | Self::UnsafeFn { fix, .. }
            | Self::UnsafeImpl { fix, .. }
            | Self::AngleBracketArguments { fix, .. }
            | Self::ClosureWithoutKind { fix, .. }
            | Self::ProcWithoutCaptures { fix, .. }
            | Self::FnWithCaptures { fix, .. }
            | Self::ClosureReturnNeedsBlock { fix, .. }
            | Self::OptionalFieldOutsideDynamic { fix, .. }
            | Self::OpenRecord { fix, .. }
            | Self::NonExhaustiveView { fix, .. }
            | Self::MarkerWithoutBang { fix, .. }
            | Self::PubFieldInView { fix, .. }
            | Self::PubOnField { fix, .. }
            | Self::VisibilityOnVariant { fix, .. }
            | Self::MissingPointer { fix, .. }
            | Self::VisibilityNotAllowed { fix, .. }
            | Self::RestrictedVisibility { fix, .. }
            | Self::MissingBody { fix, .. }
            | Self::NativeWithBody { fix, .. }
            | Self::ConstParamDefault { fix, .. }
            | Self::LetElseAfterBrace { fix, .. }
            | Self::LetElseAfterLazyBoolean { fix, .. } => Some(fix),
            Self::UnsafeBlockInFn { fix, .. } => fix.as_ref(),
            _ => None,
        }
    }

    /// The source range this error is about.
    pub fn span(&self) -> Span {
        match self {
            Self::Expected { span, .. }
            | Self::Unclosed { span, .. }
            | Self::ChainedComparison { span }
            | Self::OperatorAfterJump { span, .. }
            | Self::RustBracketType { span, .. }
            | Self::WorldAttribute { span, .. }
            | Self::DeleteNotField { span }
            | Self::ImplBracketType { span, .. }
            | Self::ChainedRange { span }
            | Self::InclusiveRangeWithoutEnd { span, .. }
            | Self::ExclusiveRangeType { span, .. }
            | Self::RangeAfterPrefix { span }
            | Self::RangeAfterValue { span }
            | Self::PostfixAfterCast { span, .. }
            | Self::PrefixDeref { span, .. }
            | Self::AngleBracketArguments { span, .. }
            | Self::UnsafeBlockInFn { span, .. }
            | Self::UnsafeBlockInConst { span }
            | Self::UnsafeFn { span, .. }
            | Self::UnsafeImpl { span, .. }
            | Self::UseNamesNothing { span }
            | Self::TypeArgumentsNotInParens { span, .. }
            | Self::ConstraintNotInBrackets { span, .. }
            | Self::NegatedPattern { span }
            | Self::RestPatternOutsideTuple { span }
            | Self::SecondRestPattern { span, .. }
            | Self::ClosureWithoutKind { span, .. }
            | Self::ProcWithoutCaptures { span, .. }
            | Self::FnWithCaptures { span, .. }
            | Self::ClosureReturnNeedsBlock { span, .. }
            | Self::OptionalFieldOutsideDynamic { span, .. }
            | Self::OpenRecord { span, .. }
            | Self::NonExhaustiveView { span, .. }
            | Self::MarkerWithoutBang { span, .. }
            | Self::PubFieldInView { span, .. }
            | Self::PubOnField { span, .. }
            | Self::VisibilityOnVariant { span, .. }
            | Self::MissingPointer { span, .. }
            | Self::LetOutsideCondition { span }
            | Self::LetNotUnderAnd { span }
            | Self::StatementOutsideBlock { span }
            | Self::NoStruct { span, .. }
            | Self::ItemNotAllowed { span, .. }
            | Self::VisibilityNotAllowed { span, .. }
            | Self::RestrictedVisibility { span, .. }
            | Self::MissingBody { span, .. }
            | Self::NativeWithBody { span, .. }
            | Self::NativeNotRoutine { span }
            | Self::TopicOutsidePipe { span }
            | Self::PipeWithoutTopic { span }
            | Self::SelfNotFirst { span }
            | Self::ConstParamDefault { span, .. }
            | Self::MissingConstValue { span }
            | Self::InnerAttributeNotAtStart { span }
            | Self::LetElseAfterBrace { span, .. }
            | Self::LetElseAfterLazyBoolean { span, .. }
            | Self::TupleIndexTooLarge { span }
            | Self::TooDeeplyNested { span }
            | Self::TreeTooTall { span, .. }
            | Self::TrailingInput { span } => *span,
        }
    }
}

/// The keyword of a shape kind, for messages.
fn shape_word(shape: ShapeKind) -> &'static str {
    match shape {
        ShapeKind::Record => "record",
        ShapeKind::Object => "object",
        ShapeKind::Dynamic => "dynamic",
    }
}

/// The message of [`ParseError::ItemNotAllowed`].
fn not_allowed(context: ItemContext) -> &'static str {
    match context {
        ItemContext::File | ItemContext::Module | ItemContext::Block => {
            "this item is not allowed here"
        }
        ItemContext::Impl | ItemContext::TraitImpl => {
            "only `fn`, `proc` and `const` items are allowed in an `impl`"
        }
        ItemContext::Trait => "only `fn`, `proc` and `const` members are allowed in a trait",
        ItemContext::World => "only `fn`, `proc` and `const` declarations are allowed in a world",
    }
}
