//! Expression nodes.

use cyallo_lexer::Span;

use super::{
    AllocKind, AssignOp, BinaryOp, Capture, CastKind, ClosureKind, ConstArg, ExprId, GenLocal,
    Ident, Label, List, LitKind, PatId, PathRef, Safety, StmtId, TypeId, UnaryOp,
};
use crate::lang::{Desugaring, LangField};

/// An expression, its source range, and the desugaring that made it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Expr {
    /// What the expression is.
    pub kind: ExprKind,
    /// The source the expression came from. For a generated node, the
    /// construct it was generated from.
    pub span: Span,
    /// `None` if the user wrote it; otherwise the desugaring that made it.
    pub desugaring: Option<Desugaring>,
}

/// The kinds of expression.
///
/// The same as the AST's, minus `Range`, `While`, `For` and `Try` (`?`),
/// which are desugared, plus [`ExprKind::Generated`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExprKind {
    /// Code that could not be parsed. The parser reported it.
    Error,
    /// A literal; its value is the source text at the span. Its type and
    /// value are left to AIR.
    Lit(LitKind),
    /// A path as written, or a lang item.
    Path(PathRef),
    /// A read of the generated binding `<_n>`.
    Generated(GenLocal),
    /// `_`, as on the left of a destructuring assignment.
    Underscore,
    /// `()`, `(a,)` or `(a, b)`.
    Tuple(List<ExprId>),
    /// `[a, b]`.
    Array(List<ExprId>),
    /// `[value; count]`.
    Repeat {
        /// The repeated value.
        value: ExprId,
        /// How many times.
        count: ExprId,
    },
    /// `.{ a: 1, b }`, a literal whose type comes from context.
    AnonLiteral {
        /// The fields, in source order.
        fields: List<FieldInit>,
        /// A trailing `..` or `..base`.
        rest: Option<LiteralRest>,
    },
    /// `Type{ a: 1 }`, or a generated `<lang Range>{ start: a, end: b }`.
    TypedLiteral {
        /// The type's path, or a lang item.
        path: PathRef,
        /// The fields, in order.
        fields: List<FieldInit>,
        /// A trailing `..` or `..base`.
        rest: Option<LiteralRest>,
    },
    /// `-e`, `!e`, `e.*`, `&e` or `&mut e`.
    Unary {
        /// The operator.
        op: UnaryOp,
        /// The operand.
        operand: ExprId,
    },
    /// `gc e` or `rc e`. Not desugared: allocation is not designed yet.
    Alloc {
        /// Which heap.
        kind: AllocKind,
        /// The value to allocate.
        value: ExprId,
    },
    /// `gc ref place` or `frozen gc ref place` (Q34.5).
    GcRef {
        /// Written `frozen gc ref`.
        frozen: bool,
        /// The place.
        place: ExprId,
    },
    /// `delete place`. Not desugared.
    Delete(ExprId),
    /// A run of binary operators of one precedence level, other than
    /// assignment, applied left to right: `a + b - c` is `(a + b) - c`.
    Binary {
        /// The leftmost operand.
        first: ExprId,
        /// The operators and their right operands, never empty.
        rest: List<BinaryTerm>,
    },
    /// `place = value`, or a compound assignment such as `place += value`,
    /// which is not desugared.
    Assign {
        /// `=` or the compound operator.
        op: AssignOp,
        /// The left side.
        place: ExprId,
        /// The right side.
        value: ExprId,
    },
    /// `value as T` or `value as? T`. Not desugared.
    Cast {
        /// `as` or `as?`.
        kind: CastKind,
        /// The converted value.
        value: ExprId,
        /// The target type.
        ty: TypeId,
    },
    /// `callee(args)`.
    Call {
        /// What is called.
        callee: ExprId,
        /// The arguments.
        args: List<ExprId>,
    },
    /// `receiver.method(args)`.
    MethodCall {
        /// The value before the dot.
        receiver: ExprId,
        /// The method name.
        method: Ident,
        /// `::[..]` after the name: explicit `const` arguments.
        generics: Option<List<ConstArg>>,
        /// The arguments.
        args: List<ExprId>,
    },
    /// `target::[args](..)`: explicit instantiation of a generic routine,
    /// always the callee of a call. Not resolved: AIR decides what `target`
    /// is.
    Instantiate {
        /// What is instantiated, a path expression.
        target: ExprId,
        /// The `const` arguments.
        args: List<ConstArg>,
    },
    /// `target::[a, b]`: a list initializer. Not desugared: what it calls
    /// is not designed yet.
    ListInit {
        /// A path or call expression.
        target: ExprId,
        /// The elements, in order: one for the repeat form.
        elements: List<ExprId>,
        /// `n` in the repeat form `target::[x; n]`.
        count: Option<ExprId>,
    },
    /// `target::{ a: 1, b }`: a user-defined initializer. Not desugared:
    /// what it calls is not designed yet.
    ObjectInit {
        /// A path expression.
        target: ExprId,
        /// The fields, in source order.
        fields: List<FieldInit>,
        /// A trailing `..` or `..base`.
        rest: Option<LiteralRest>,
    },
    /// `base.[args]`: dynamic specialization through `Specialize`. Not
    /// desugared yet: its signature is open (Q21).
    Specialize {
        /// The specialized value.
        base: ExprId,
        /// The arguments.
        args: List<ConstArg>,
    },
    /// `base.name`.
    Field {
        /// The value before the dot.
        base: ExprId,
        /// The field name.
        name: Ident,
    },
    /// `base.0`.
    TupleIndex {
        /// The value before the dot.
        base: ExprId,
        /// The element number.
        index: u32,
        /// The number's token.
        index_span: Span,
    },
    /// `base[index]`.
    Index {
        /// The indexed value.
        base: ExprId,
        /// The index.
        index: ExprId,
    },
    /// `fn |x| e` or `proc [captures] |x| e`, carried as written.
    Closure(Closure),
    /// `if cond { .. } else if cond { .. } else { .. }`. `if let` and `let`
    /// chains are not desugared: a condition keeps its `let`, as in
    /// rustc's HIR.
    If {
        /// The `if` and every `else if`, in order, never empty.
        arms: List<IfArm>,
        /// The final `else` block.
        otherwise: Option<ExprId>,
    },
    /// `let pat = scrutinee`, only inside an `if` condition or a `match`
    /// guard, alone or in a `&&` chain.
    Let {
        /// The pattern to match.
        pat: PatId,
        /// The value matched.
        scrutinee: ExprId,
    },
    /// `match scrutinee { arms }`.
    Match {
        /// The value matched.
        scrutinee: ExprId,
        /// The arms, in order.
        arms: List<MatchArm>,
    },
    /// `{ stmts tail }`, `unsafe { .. }` or `'label: { .. }`.
    Block {
        /// `'label:` before the block.
        label: Option<Label>,
        /// Whether the block is `unsafe`.
        safety: Safety,
        /// The statements, in order.
        stmts: List<StmtId>,
        /// The last expression, written without `;`: the block's value.
        tail: Option<ExprId>,
    },
    /// `loop { .. }`, written or generated.
    Loop {
        /// `'label:` before the loop. A `for` or `while` label moves here.
        label: Option<Label>,
        /// The body block.
        body: ExprId,
    },
    /// `break`, `break 'label`, `break value`. Labels are not resolved.
    Break {
        /// The target loop or block.
        label: Option<Label>,
        /// The value given to the loop.
        value: Option<ExprId>,
    },
    /// `continue` or `continue 'label`.
    Continue {
        /// The target loop.
        label: Option<Label>,
    },
    /// `return` or `return value`, written or generated by `?`.
    Return(Option<ExprId>),
    /// A type written where an expression goes.
    Type(TypeId),
}

/// The name in one field of a literal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldName {
    /// A name the user wrote.
    Ident(Ident),
    /// A field of a lang item, in a generated literal.
    Lang(LangField),
}

/// One field of a literal: `name: value`, or the shorthand `name`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FieldInit {
    /// The field name.
    pub name: FieldName,
    /// The value; `None` for the shorthand, which reads the variable `name`.
    /// The shorthand is kept as written.
    pub value: Option<ExprId>,
    /// The whole field, or the construct a generated field came from.
    pub span: Span,
    /// `None` if the user wrote it; otherwise the desugaring that made it.
    pub desugaring: Option<Desugaring>,
}

/// A trailing `..` or `..base` in a literal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiteralRest {
    /// The value the other fields come from; `None` for a bare `..`.
    pub base: Option<ExprId>,
    /// From `..` to the end of the base.
    pub span: Span,
}

/// A closure, carried as written: captures are not analysed in HIR.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Closure {
    /// `fn` or `proc`.
    pub kind: ClosureKind,
    /// The capture list, as the parser gave it.
    pub captures: Option<List<Capture>>,
    /// The parameters between the bars.
    pub params: List<ClosureParam>,
    /// `-> T`, if written.
    pub ret: Option<TypeId>,
    /// The body.
    pub body: ExprId,
}

/// One closure parameter: a pattern and an optional type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClosureParam {
    /// The pattern.
    pub pat: PatId,
    /// `: T`, if written.
    pub ty: Option<TypeId>,
    /// The whole parameter.
    pub span: Span,
}

/// One step of a [`ExprKind::Binary`] run: `+ b`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BinaryTerm {
    /// The operator.
    pub op: BinaryOp,
    /// The right operand.
    pub operand: ExprId,
    /// From the operator to the operand.
    pub span: Span,
}

/// One condition of an `if` and the block it guards.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IfArm {
    /// The condition, possibly with `let`.
    pub cond: ExprId,
    /// The block run when the condition holds.
    pub then: ExprId,
    /// From the `if` to the end of the block, or the construct a generated
    /// arm came from.
    pub span: Span,
}

/// One arm of a `match`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MatchArm {
    /// The pattern, possibly an or-pattern.
    pub pat: PatId,
    /// `if guard`, if written, possibly with `let`.
    pub guard: Option<ExprId>,
    /// The value of the arm.
    pub body: ExprId,
    /// From the pattern to the body, or the construct a generated arm
    /// came from.
    pub span: Span,
    /// `None` if the user wrote it; otherwise the desugaring that made it.
    pub desugaring: Option<Desugaring>,
}
