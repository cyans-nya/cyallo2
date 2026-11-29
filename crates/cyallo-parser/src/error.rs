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
}

impl fmt::Display for Qualifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Weak => f.write_str("`weak` must be followed by `gc` or `rc`"),
            Self::Pinned => f.write_str("`pinned` must be followed by `gc`"),
            Self::Indirect => f.write_str("`indirect` must be followed by `gc`"),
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

/// A problem found while parsing. Each variant carries the span to report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParseError {
    /// Something other than what the grammar allows here.
    Expected {
        /// What would have been accepted.
        expected: Expected,
        /// The kind of the token found instead.
        found: TokenKind,
        /// The token found.
        span: Span,
    },
    /// An opening delimiter with no matching closer.
    Unclosed {
        /// Which delimiter.
        delimiter: Delimiter,
        /// The opener.
        open: Span,
        /// Where the closer was expected.
        span: Span,
    },
    /// `a < b < c`: comparisons do not chain.
    ChainedComparison {
        /// The second comparison operator.
        span: Span,
    },
    /// `a..b..c`: ranges do not chain.
    ChainedRange {
        /// The second range operator.
        span: Span,
    },
    /// `a..=` with no end.
    InclusiveRangeWithoutEnd {
        /// The `..=`.
        span: Span,
    },
    /// `x as T?`, `x as T.f` or `x as T[i]`: a cast needs parentheses
    /// before a postfix operator.
    PostfixAfterCast {
        /// The postfix operator.
        span: Span,
    },
    /// A closure with neither `fn` nor `proc` before its parameters.
    ClosureWithoutKind {
        /// The closure.
        span: Span,
    },
    /// A `proc` closure without a capture list.
    ProcWithoutCaptures {
        /// Where the list should be.
        span: Span,
    },
    /// A `fn` closure with a capture list.
    FnWithCaptures {
        /// The list.
        span: Span,
    },
    /// A closure with `-> T` whose body is not a block.
    ClosureReturnNeedsBlock {
        /// The body.
        span: Span,
    },
    /// `name?: T` in a `record` or `object`.
    OptionalFieldOutsideDynamic {
        /// The shape the field is in.
        shape: ShapeKind,
        /// The `?`.
        span: Span,
    },
    /// `..` in a `record` or `object`.
    OpenShapeOutsideDynamic {
        /// The shape it is in.
        shape: ShapeKind,
        /// The `..`.
        span: Span,
    },
    /// `weak`, `pinned` or `indirect` without the pointer it needs.
    MissingPointer {
        /// Which word.
        qualifier: Qualifier,
        /// The word and what follows it.
        span: Span,
    },
    /// `let` outside an `if` or `while` condition.
    LetOutsideCondition {
        /// The `let` expression.
        span: Span,
    },
    /// A statement where only declarations are allowed: the top level of
    /// a file (S20), or an inline module.
    StatementOutsideBlock {
        /// The skipped statement.
        span: Span,
    },
    /// An item of a kind that `context` cannot hold, such as `use` in an
    /// `impl` or a `const` in a trait.
    ItemNotAllowed {
        /// Where it was written.
        context: ItemContext,
        /// The item.
        span: Span,
    },
    /// `pub` on a trait member or on a member of `impl Trait for Type`.
    VisibilityNotAllowed {
        /// The `pub`.
        span: Span,
    },
    /// `pub(..)`: `pub` is the only visibility (S18).
    RestrictedVisibility {
        /// The parenthesized part.
        span: Span,
    },
    /// A `fn` or `proc` with `;` instead of a body, outside a trait.
    MissingBody {
        /// The `;`.
        span: Span,
    },
    /// A `self` parameter that is not the first one.
    SelfNotFirst {
        /// The parameter.
        span: Span,
    },
    /// `const T: type = ..`: a `const` parameter takes no default.
    /// Inferred parameters go in brackets, `[T: Ord]` (S4).
    ConstParamDefault {
        /// From `=` to the end of the value.
        span: Span,
    },
    /// `const Name: T;` without a value outside a trait or a world.
    MissingConstValue {
        /// The `;`.
        span: Span,
    },
    /// `#![..]` anywhere but the start of a file (S29).
    InnerAttributeNotAtStart {
        /// The attribute.
        span: Span,
    },
    /// An `extern` item: native declarations are not designed yet (S26).
    ExternNotDesigned {
        /// The skipped item.
        span: Span,
    },
    /// `let x = if a { b } else { c } else { .. }`: the initializer of a
    /// `let .. else` may not end with `}`.
    LetElseAfterBrace {
        /// The `else`.
        span: Span,
    },
    /// `let x = a && b else { .. }`: `&&` or `||` directly before the
    /// `else` of a `let .. else`.
    LetElseAfterLazyBoolean {
        /// The `else`.
        span: Span,
    },
    /// `x.N` with an index that does not fit in `u32`.
    TupleIndexTooLarge {
        /// The number.
        span: Span,
    },
    /// Nesting deeper than the parser allows.
    TooDeeplyNested {
        /// Where the limit was reached.
        span: Span,
    },
    /// Tokens left after a complete expression, type or pattern.
    TrailingInput {
        /// The first token left over.
        span: Span,
    },
}

impl ParseError {
    /// The source range this error is about.
    pub fn span(&self) -> Span {
        match self {
            Self::Expected { span, .. }
            | Self::Unclosed { span, .. }
            | Self::ChainedComparison { span }
            | Self::ChainedRange { span }
            | Self::InclusiveRangeWithoutEnd { span }
            | Self::PostfixAfterCast { span }
            | Self::ClosureWithoutKind { span }
            | Self::ProcWithoutCaptures { span }
            | Self::FnWithCaptures { span }
            | Self::ClosureReturnNeedsBlock { span }
            | Self::OptionalFieldOutsideDynamic { span, .. }
            | Self::OpenShapeOutsideDynamic { span, .. }
            | Self::MissingPointer { span, .. }
            | Self::LetOutsideCondition { span }
            | Self::StatementOutsideBlock { span }
            | Self::ItemNotAllowed { span, .. }
            | Self::VisibilityNotAllowed { span }
            | Self::RestrictedVisibility { span }
            | Self::MissingBody { span }
            | Self::SelfNotFirst { span }
            | Self::ConstParamDefault { span }
            | Self::MissingConstValue { span }
            | Self::InnerAttributeNotAtStart { span }
            | Self::ExternNotDesigned { span }
            | Self::LetElseAfterBrace { span }
            | Self::LetElseAfterLazyBoolean { span }
            | Self::TupleIndexTooLarge { span }
            | Self::TooDeeplyNested { span }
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

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Expected {
                expected, found, ..
            } => write!(f, "expected {expected}, found {}", Describe(*found)),
            Self::Unclosed { delimiter, .. } => write!(
                f,
                "{} is not closed: expected {}",
                Describe(delimiter.opener()),
                Describe(delimiter.closer())
            ),
            Self::ChainedComparison { .. } => {
                f.write_str("comparison operators cannot be chained; use parentheses")
            }
            Self::ChainedRange { .. } => {
                f.write_str("range operators cannot be chained; use parentheses")
            }
            Self::InclusiveRangeWithoutEnd { .. } => f.write_str("`..=` needs an end"),
            Self::PostfixAfterCast { .. } => {
                f.write_str("a cast must be put in parentheses before a postfix operator")
            }
            Self::ClosureWithoutKind { .. } => {
                f.write_str("a closure must start with `fn` or `proc`")
            }
            Self::ProcWithoutCaptures { .. } => {
                f.write_str("a `proc` closure needs a capture list, such as `[]`")
            }
            Self::FnWithCaptures { .. } => {
                f.write_str("a `fn` closure captures by copy and takes no capture list")
            }
            Self::ClosureReturnNeedsBlock { .. } => {
                f.write_str("a closure with a return type needs a block body")
            }
            Self::OptionalFieldOutsideDynamic { shape, .. } => write!(
                f,
                "only `dynamic` fields can be optional, not `{}` fields",
                shape_word(*shape)
            ),
            Self::OpenShapeOutsideDynamic { shape, .. } => write!(
                f,
                "only `dynamic` can be open with `..`, not `{}`",
                shape_word(*shape)
            ),
            Self::MissingPointer { qualifier, .. } => write!(f, "{qualifier}"),
            Self::LetOutsideCondition { .. } => {
                f.write_str("`let` is only allowed in an `if` or `while` condition")
            }
            Self::StatementOutsideBlock { .. } => {
                f.write_str("only declarations are allowed here, not statements")
            }
            Self::ItemNotAllowed { context, .. } => f.write_str(match context {
                ItemContext::File | ItemContext::Module | ItemContext::Block => {
                    "this item is not allowed here"
                }
                ItemContext::Impl | ItemContext::TraitImpl => {
                    "only `fn`, `proc` and `const` items are allowed in an `impl`"
                }
                ItemContext::Trait => {
                    "only `fn`, `proc` and `const` members are allowed in a trait"
                }
                ItemContext::World => {
                    "only `fn`, `proc` and `const` declarations are allowed in a world"
                }
            }),
            Self::VisibilityNotAllowed { .. } => f.write_str(
                "`pub` is not allowed on trait members, trait implementations or world entries",
            ),
            Self::RestrictedVisibility { .. } => {
                f.write_str("`pub` takes no restriction: `pub` is the only visibility")
            }
            Self::MissingBody { .. } => f.write_str("a `fn` or `proc` needs a body here"),
            Self::SelfNotFirst { .. } => f.write_str("`self` must be the first parameter"),
            Self::ConstParamDefault { .. } => f.write_str(
                "a `const` parameter takes no default; inferred parameters go in brackets, `[T: Ord]`",
            ),
            Self::MissingConstValue { .. } => {
                f.write_str("a `const` needs a value, except in a trait or a world")
            }
            Self::InnerAttributeNotAtStart { .. } => {
                f.write_str("`#![..]` is only allowed at the start of a file")
            }
            Self::ExternNotDesigned { .. } => {
                f.write_str("`extern` declarations are not designed yet")
            }
            Self::LetElseAfterBrace { .. } => f.write_str(
                "the value of a `let .. else` cannot end with `}`; put it in parentheses",
            ),
            Self::LetElseAfterLazyBoolean { .. } => f.write_str(
                "the value of a `let .. else` cannot be a `&&` or `||` expression; put it in parentheses",
            ),
            Self::TupleIndexTooLarge { .. } => f.write_str("tuple index is too large"),
            Self::TooDeeplyNested { .. } => f.write_str("nesting is too deep"),
            Self::TrailingInput { .. } => f.write_str("unexpected input after the end"),
        }
    }
}

impl std::error::Error for ParseError {}
