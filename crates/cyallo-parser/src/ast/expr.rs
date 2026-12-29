//! Expression nodes.

use cyallo_lexer::{Span, Symbol};

use super::PointerKind;
use super::{
    ConstArg, ExprId, Ident, Label, List, LitKind, PatId, Path, RangeKind, StmtId, TypeId,
};

/// An expression and its source range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Expr {
    /// What the expression is.
    pub kind: ExprKind,
    /// From its first token to its last.
    pub span: Span,
}

/// The kinds of expression.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExprKind {
    /// Code that could not be parsed. A diagnostic explains it.
    Error,
    /// A literal; its value is the source text at the span.
    Lit(LitKind),
    /// A path, `a` or `a::b::c`.
    Path(Path),
    /// `_`, as on the left of a destructuring assignment.
    Underscore,
    /// `(e)`, kept so that diagnostics and printing see the parentheses.
    Paren(ExprId),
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
    /// `Type{ a: 1 }`, a literal of a named type.
    TypedLiteral {
        /// The type's path.
        path: Path,
        /// The fields, in source order.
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
    /// `gc e` or `rc e`: allocates the value.
    Alloc {
        /// Which heap.
        kind: AllocKind,
        /// The value to allocate.
        value: ExprId,
    },
    /// `gc ref place` or `frozen gc ref place`: the place inside a `gc`
    /// object, as the object and an offset (Q34.5).
    GcRef {
        /// Written `frozen gc ref`.
        frozen: bool,
        /// The place.
        place: ExprId,
    },
    /// `delete place`.
    Delete(ExprId),
    /// A run of binary operators of one precedence level, other than
    /// assignment, applied left to right: `a + b - c` is `(a + b) - c`. It
    /// is one node however long it is, so chains do not deepen the tree.
    Binary {
        /// The leftmost operand.
        first: ExprId,
        /// The operators and their right operands, never empty.
        rest: List<BinaryTerm>,
    },
    /// A chain of `|>`, applied left to right: `a |> f($) |> g` is `g(f(a))`.
    /// One node however long it is, as a [`ExprKind::Binary`] run is.
    Pipe {
        /// The value piped first.
        first: ExprId,
        /// Each `|> rhs`, never empty.
        stages: List<PipeStage>,
    },
    /// `$`: the value piped into the right side of the nearest `|>`.
    Topic,
    /// `place = value` or a compound assignment such as `place += value`.
    Assign {
        /// `=` or the compound operator.
        op: AssignOp,
        /// The left side.
        place: ExprId,
        /// The right side.
        value: ExprId,
    },
    /// `value as T` or `value as? T`.
    Cast {
        /// `as` or `as?`.
        kind: CastKind,
        /// The converted value.
        value: ExprId,
        /// The target type.
        ty: TypeId,
    },
    /// `e?`.
    Try(ExprId),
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
        /// `::[..]` after the name: explicit `const` arguments (S4).
        generics: Option<List<ConstArg>>,
        /// The arguments.
        args: List<ExprId>,
    },
    /// `target::[args](..)`: a generic routine instantiated explicitly (S4).
    /// `target` is a path expression. It is always the callee of a call:
    /// without a `(` after the `]`, `::[..]` is a list initializer.
    Instantiate {
        /// What is instantiated.
        target: ExprId,
        /// The `const` arguments in the brackets.
        args: List<ConstArg>,
    },
    /// `target::[a, b]`, with no `(` after it, or `target::[x; n]`: a list
    /// initializer, which what `target` names defines (Q27). `target` is a
    /// path, or a type-building call such as `Vec(i32)`.
    ListInit {
        /// A path or call expression.
        target: ExprId,
        /// The elements, in order: one for the repeat form.
        elements: List<ExprId>,
        /// `n` in the repeat form `target::[x; n]`.
        count: Option<ExprId>,
    },
    /// `target::{ a: 1, b }`: an initializer that what `target` names
    /// defines, a call in another form. `Type{ .. }` is the language's own.
    ObjectInit {
        /// A path or call expression.
        target: ExprId,
        /// The fields, written as in a literal.
        fields: List<FieldInit>,
        /// A trailing `..` or `..base`.
        rest: Option<LiteralRest>,
    },
    /// `base.[args]`: dynamic specialization through the `Specialize`
    /// trait (S28), the runtime counterpart of `::[..]`.
    Specialize {
        /// The specialized value.
        base: ExprId,
        /// The arguments in the brackets.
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
    /// `a..b`, `a..=b`, and the forms with open ends.
    Range {
        /// Whether the end is included.
        kind: RangeKind,
        /// The start, if written.
        start: Option<ExprId>,
        /// The end, if written.
        end: Option<ExprId>,
    },
    /// `fn |x| e` or `proc [captures] |x| e`.
    Closure(Closure),
    /// `if cond { .. } else if cond { .. } else { .. }`.
    If {
        /// The `if` and every `else if`, in order, never empty.
        arms: List<IfArm>,
        /// The final `else` block.
        otherwise: Option<ExprId>,
    },
    /// `let pat = scrutinee`, only inside an `if` or `while` condition or a
    /// `match` guard.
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
        /// Whether the block is `unsafe` (S25).
        safety: Safety,
        /// The statements, in order.
        stmts: List<StmtId>,
        /// The last expression, written without `;`: the block's value (S2).
        tail: Option<ExprId>,
    },
    /// `loop { .. }`.
    Loop {
        /// `'label:` before the loop.
        label: Option<Label>,
        /// The body block.
        body: ExprId,
    },
    /// `while cond { .. }`.
    While {
        /// `'label:` before the loop.
        label: Option<Label>,
        /// The condition, possibly with `let`.
        cond: ExprId,
        /// The body block.
        body: ExprId,
    },
    /// `for pat in iter { .. }`.
    For {
        /// `'label:` before the loop.
        label: Option<Label>,
        /// The pattern for each item.
        pat: PatId,
        /// The iterated value.
        iter: ExprId,
        /// The body block.
        body: ExprId,
    },
    /// `break`, `break 'label`, `break value`.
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
    /// `return` or `return value`.
    Return(Option<ExprId>),
    /// A type written where an expression goes, such as `record { a: i32 }`
    /// as the value of a type-building `fn`. Only the forms that start with
    /// a word that can begin nothing but a type are read this way.
    Type(TypeId),
}

/// Whether a block is `unsafe`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Safety {
    /// A plain block.
    Safe,
    /// `unsafe { .. }`: the only place the `raw` component may be called (S25).
    Unsafe,
}

/// An operator with one operand: all prefix but `.*`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnaryOp {
    /// `-e`.
    Neg,
    /// `!e`.
    Not,
    /// `e.*` (S39).
    Deref,
    /// `&e`.
    Ref,
    /// `&mut e`.
    RefMut,
}

/// Where `gc` or `rc` allocates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AllocKind {
    /// `gc e`: the traced heap.
    Gc,
    /// `rc e`: reference counted.
    Rc,
    /// `frozen gc e`: the traced heap, frozen from the start (Q34).
    FrozenGc,
}

impl AllocKind {
    /// The kind of pointer the allocation gives.
    pub fn pointer(self) -> PointerKind {
        match self {
            Self::Gc => PointerKind::Gc,
            Self::Rc => PointerKind::Rc,
            Self::FrozenGc => PointerKind::FrozenGc,
        }
    }
}

/// A binary operator other than assignment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinaryOp {
    /// `*`.
    Mul,
    /// `/`.
    Div,
    /// `%`.
    Rem,
    /// `+`.
    Add,
    /// `-`.
    Sub,
    /// `<<`.
    Shl,
    /// `>>`.
    Shr,
    /// `&`.
    BitAnd,
    /// `^`.
    BitXor,
    /// `|`.
    BitOr,
    /// `==`.
    Eq,
    /// `!=`.
    Ne,
    /// `<`.
    Lt,
    /// `<=`.
    Le,
    /// `>`.
    Gt,
    /// `>=`.
    Ge,
    /// `&&`.
    And,
    /// `||`.
    Or,
}

impl BinaryOp {
    /// True for `==`, `!=`, `<`, `<=`, `>` and `>=`, which do not chain.
    pub fn is_comparison(self) -> bool {
        matches!(
            self,
            Self::Eq | Self::Ne | Self::Lt | Self::Le | Self::Gt | Self::Ge
        )
    }
}

/// `=` or a compound assignment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssignOp {
    /// `=`.
    Assign,
    /// `+=`.
    Add,
    /// `-=`.
    Sub,
    /// `*=`.
    Mul,
    /// `/=`.
    Div,
    /// `%=`.
    Rem,
    /// `^=`.
    BitXor,
    /// `&=`.
    BitAnd,
    /// `|=`.
    BitOr,
    /// `<<=`.
    Shl,
    /// `>>=`.
    Shr,
}

/// `as` or `as?`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CastKind {
    /// `as`: a conversion that cannot fail.
    As,
    /// `as?`: a checked conversion that gives an `Option`.
    Checked,
}

/// One field of a literal: `name: value`, or the shorthand `name`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FieldInit {
    /// The field name.
    pub name: Ident,
    /// The value; `None` for the shorthand, which reads the variable `name`.
    pub value: Option<ExprId>,
    /// The whole field.
    pub span: Span,
}

/// A trailing `..` or `..base` in a literal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiteralRest {
    /// The value the other fields come from; `None` for a bare `..`.
    pub base: Option<ExprId>,
    /// From `..` to the end of the base.
    pub span: Span,
}

/// A closure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Closure {
    /// `fn` or `proc`.
    pub kind: ClosureKind,
    /// The capture list. Always `Some` for a `proc` closure after a
    /// successful parse, and always `None` for a `fn` closure.
    pub captures: Option<List<Capture>>,
    /// The parameters between the bars.
    pub params: List<ClosureParam>,
    /// `-> T`, if written.
    pub ret: Option<TypeId>,
    /// The body.
    pub body: ExprId,
}

/// Whether a closure is pure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClosureKind {
    /// `fn |x| ..`: pure, captures implicitly by copy.
    Fn,
    /// `proc [..] |x| ..`: general, captures only what it lists.
    Proc,
    /// `unsafe proc [..] |x| ..`: a `proc` closure marked `unsafe`, as an
    /// `unsafe proc` routine is (Q17.7).
    UnsafeProc,
}

/// One entry of a `proc` closure's capture list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capture {
    /// How the variable is captured.
    pub mode: CaptureMode,
    /// The captured variable.
    pub target: CaptureTarget,
    /// The whole entry, mode included.
    pub span: Span,
}

/// How a `proc` closure captures a variable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureMode {
    /// `x`: by value.
    Value,
    /// `&x`.
    Ref,
    /// `&mut x`.
    RefMut,
    /// `weak x`, for a `gc` or `rc` pointer.
    Weak,
}

/// What a capture names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureTarget {
    /// A local variable.
    Ident(Symbol),
    /// `self`.
    SelfValue,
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

/// One step of a [`ExprKind::Pipe`] chain: `|> rhs`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PipeStage {
    /// The right side: an expression using `$`, or, if `bare`, a callee.
    pub rhs: ExprId,
    /// True if `rhs` uses no `$` and is called with the value: `x |> f`
    /// is `f(x)`.
    pub bare: bool,
    /// From the `|>` to the right side.
    pub span: Span,
}

/// One condition of an `if` and the block it guards.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IfArm {
    /// The condition, possibly with `let`.
    pub cond: ExprId,
    /// The block run when the condition holds.
    pub then: ExprId,
    /// From the `if` to the end of the block.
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
    /// From the pattern to the body.
    pub span: Span,
}
