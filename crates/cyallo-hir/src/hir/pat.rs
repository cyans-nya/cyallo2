//! Pattern nodes.

use cyallo_lexer::Span;

use super::{BindingMode, GenLocal, Ident, List, LitKind, PatId, PathRef, RangeKind};
use crate::lang::Desugaring;

/// A pattern, its source range, and the desugaring that made it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pat {
    /// What the pattern is.
    pub kind: PatKind,
    /// The source the pattern came from. For a generated node, the
    /// construct it was generated from.
    pub span: Span,
    /// `None` if the user wrote it; otherwise the desugaring that made it.
    pub desugaring: Option<Desugaring>,
}

/// The kinds of pattern, the same as the AST's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PatKind {
    /// A pattern that could not be parsed. The parser reported it.
    Error,
    /// `_`.
    Wild,
    /// `..` inside a tuple or a tuple variant.
    Rest,
    /// `x`, `mut x`, `ref x`, `ref mut x`, each with an optional `@ p`; or
    /// a generated `<_n>`.
    Binding {
        /// How the value is bound.
        mode: BindingMode,
        /// The bound name.
        name: BindingName,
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
    /// `a..b`, `a..=b`, `a..`, `..=b` or `..b`. Range patterns are not
    /// range literals and are not desugared.
    Range {
        /// Whether the end is included.
        kind: RangeKind,
        /// The start, if written.
        start: Option<PatId>,
        /// The end, if written.
        end: Option<PatId>,
    },
    /// A path that is not a lone identifier, such as `Shape::Point`, or a
    /// lang item such as `<lang None>`.
    Path(PathRef),
    /// `()`, `(p,)` or `(p, q)`.
    Tuple(List<PatId>),
    /// `(p)`.
    Paren(PatId),
    /// `Variant(p, q)`, or a generated `<lang Some>(<_n>)`.
    TupleStruct {
        /// The variant or type.
        path: PathRef,
        /// The element patterns.
        elems: List<PatId>,
    },
    /// `Type{ f, g: p, .. }`.
    Struct {
        /// The type or variant.
        path: PathRef,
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

/// The name a binding pattern binds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindingName {
    /// A name the user wrote. Not resolved: whether it binds or names a
    /// constant is decided later.
    Ident(Ident),
    /// A generated, hygienic binding `<_n>`.
    Generated(GenLocal),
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
