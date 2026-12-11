//! Pattern nodes.

use cyallo_lexer::Span;

use super::{Ident, List, LitKind, PatId, Path, RangeKind};

/// A pattern and its source range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pat {
    /// What the pattern is.
    pub kind: PatKind,
    /// From its first token to its last.
    pub span: Span,
}

/// The kinds of pattern.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PatKind {
    /// A pattern that could not be parsed. A diagnostic explains it.
    Error,
    /// `_`.
    Wild,
    /// `..` inside a tuple or a tuple variant.
    Rest,
    /// `x`, `mut x`, `ref x`, `ref mut x`, each with an optional `@ p`.
    Binding {
        /// How the value is bound.
        mode: BindingMode,
        /// The bound name.
        name: Ident,
        /// `@ p`, if written.
        sub: Option<PatId>,
    },
    /// A literal, or a negated number such as `-1`.
    Lit {
        /// True if a `-` came first.
        negative: bool,
        /// The literal's kind.
        kind: LitKind,
        /// The literal's own token, after any `-` and what lies between,
        /// so its text is the number or character alone.
        lit: Span,
    },
    /// `a..b`, `a..=b`, `a..`, `..=b` or `..b`. The ends are literal or
    /// path patterns.
    Range {
        /// Whether the end is included.
        kind: RangeKind,
        /// The start, if written.
        start: Option<PatId>,
        /// The end, if written.
        end: Option<PatId>,
    },
    /// A path that is not a lone identifier, such as `Shape::Point`.
    Path(Path),
    /// `()`, `(p,)` or `(p, q)`.
    Tuple(List<PatId>),
    /// `(p)`.
    Paren(PatId),
    /// `Variant(p, q)`.
    TupleStruct {
        /// The variant or type.
        path: Path,
        /// The element patterns.
        elems: List<PatId>,
    },
    /// `Type{ f, g: p, .. }`.
    Struct {
        /// The type or variant.
        path: Path,
        /// The fields, in source order.
        fields: List<FieldPat>,
        /// True if the list ends with `..`.
        rest: bool,
    },
    /// `.{ f, g: p, .. }`, the type coming from context.
    AnonStruct {
        /// The fields, in source order.
        fields: List<FieldPat>,
        /// True if the list ends with `..`.
        rest: bool,
    },
    /// `p | q | r`.
    Or(List<PatId>),
}

/// How a binding pattern binds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindingMode {
    /// `x`.
    Value,
    /// `mut x`.
    ValueMut,
    /// `ref x`.
    Ref,
    /// `ref mut x`.
    RefMut,
}

/// One field of a struct pattern: `f: p`, or a shorthand such as `f` or
/// `ref mut f`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FieldPat {
    /// The field name.
    pub name: Ident,
    /// The field's pattern. For a shorthand this is the binding pattern of
    /// the same name.
    pub pat: PatId,
    /// True for the shorthand forms, where no `:` was written.
    pub shorthand: bool,
    /// The whole field.
    pub span: Span,
}
