//! What lowering doesn't build or call yet, as [`super::Unlowered`] names it.

use std::fmt;

/// A kind of value MIR builds that lowering doesn't yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Built {
    /// An array.
    Array,
    /// A constant of an array type.
    ArrayConstant,
    /// This kind of value of an array type.
    ArrayValueKind,
    /// A record with a bare `..`.
    BareRest,
    /// A `Box` of a trait object.
    BoxedTraitObject,
    /// An `as?` conversion.
    CheckedCast,
    /// A closure.
    Closure,
    /// A literal of a compound type.
    CompoundLiteral,
    /// A `match` on a compound value.
    CompoundMatch,
    /// An operator on a compound value.
    CompoundOperator,
    /// An operand whose type lowering couldn't work out, so has no width.
    UntypedOperand,
    /// A `const` argument here.
    ConstArgHere,
    /// A `const` argument of this kind.
    ConstArgKind,
    /// A `const` parameter of this type.
    ConstParamOfType,
    /// An expression with an error.
    ErrorExpr,
    /// A `gc` value of this type.
    GcOfType,
    /// A helper without `core`.
    HelperWithoutCore,
    /// This operator on an `Int`.
    IntOperator,
    /// A literal.
    Literal,
    /// This operator.
    Operator,
    /// A property of an object or view.
    Property,
    /// An `rc` value of this type.
    RcOfType,
    /// A routine value.
    RoutineValue,
    /// A specialization.
    Specialization,
    /// A text literal not as a reference.
    TextByValue,
    /// A trait object of this kind.
    TraitObjectKind,
    /// This operator on a type.
    TypeOperator,
    /// A type value.
    TypeValue,
    /// A value parameter.
    ValueParam,
    /// A variant's constructor.
    VariantConstructor,
}

impl fmt::Display for Built {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Array => "an array",
            Self::ArrayConstant => "a constant of an array type",
            Self::ArrayValueKind => "this kind of value of an array type",
            Self::BareRest => "a record with a bare `..`",
            Self::BoxedTraitObject => "a `Box` of a trait object",
            Self::CheckedCast => "an `as?` conversion",
            Self::Closure => "a closure",
            Self::CompoundLiteral => "a literal of a compound type",
            Self::CompoundMatch => "a `match` on a compound value",
            Self::CompoundOperator => "an operator on a compound value",
            Self::UntypedOperand => "a value whose type isn't known here",
            Self::ConstArgHere => "a `const` argument here",
            Self::ConstArgKind => "a `const` argument of this kind",
            Self::ConstParamOfType => "a `const` parameter of this type",
            Self::ErrorExpr => "an expression with an error",
            Self::GcOfType => "a `gc` value of this type",
            Self::HelperWithoutCore => "a helper without `core`",
            Self::IntOperator => "this operator on an `Int`",
            Self::Literal => "a literal",
            Self::Operator => "this operator",
            Self::Property => "a property of an object or view",
            Self::RcOfType => "an `rc` value of this type",
            Self::RoutineValue => "a routine value",
            Self::Specialization => "a specialization",
            Self::TextByValue => "a text literal not as a reference",
            Self::TraitObjectKind => "a trait object of this kind",
            Self::TypeOperator => "this operator on a type",
            Self::TypeValue => "a type value",
            Self::ValueParam => "a value parameter",
            Self::VariantConstructor => "a variant's constructor",
        })
    }
}

/// A kind of call lowering doesn't make yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallKind {
    /// A built-in rule on a compound value.
    BuiltinRuleOnCompound,
    /// A built-in rule on this type.
    BuiltinRuleOnType,
    /// `cmp` with `Ordering` in another order.
    CmpOrderingOrder,
    /// `cmp` without an `Ordering`.
    CmpWithoutOrdering,
    /// `index` by something not a range.
    IndexByNonRange,
    /// `index` of something not a slice.
    IndexOfNonSlice,
    /// An initializer.
    Initializer,
    /// A method its trait object doesn't have.
    MissingDynMethod,
    /// A native method of this shape.
    NativeMethodShape,
    /// A native method through a trait object.
    NativeMethodThroughDyn,
    /// A native routine taking a value in memory.
    NativeTakingMemory,
    /// An operator's trait method.
    OperatorMethod,
    /// A method of an object or view.
    PropertyMethod,
    /// A range without its fields.
    RangeWithoutFields,
    /// A routine value.
    RoutineValue,
    /// A routine named as a value whose parameters or result go in memory.
    RoutineItemInMemory,
    /// A routine named as a value that lowering makes itself, or a
    /// built-in rule.
    RoutineItemTarget,
    /// A trait object's method.
    TraitObjectMethod,
    /// A path not resolved yet.
    UnresolvedPath,
}

impl fmt::Display for CallKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::BuiltinRuleOnCompound => "a built-in rule on a compound value",
            Self::BuiltinRuleOnType => "a built-in rule on this type",
            Self::CmpOrderingOrder => "`cmp` with `Ordering` in another order",
            Self::CmpWithoutOrdering => "`cmp` without an `Ordering`",
            Self::IndexByNonRange => "`index` by something not a range",
            Self::IndexOfNonSlice => "`index` of something not a slice",
            Self::Initializer => "an initializer",
            Self::MissingDynMethod => "a method its trait object doesn't have",
            Self::NativeMethodShape => "a native method of this shape",
            Self::NativeMethodThroughDyn => "a native method through a trait object",
            Self::NativeTakingMemory => "a native routine taking a value in memory",
            Self::OperatorMethod => "an operator's trait method",
            Self::PropertyMethod => "a method of an object or view",
            Self::RangeWithoutFields => "a range without its fields",
            Self::RoutineValue => "a routine value",
            Self::RoutineItemInMemory => {
                "a routine named as a value whose parameters or result go in memory"
            }
            Self::RoutineItemTarget => "a routine named as a value that lowering makes itself",
            Self::TraitObjectMethod => "a trait object's method",
            Self::UnresolvedPath => "a path not resolved yet",
        })
    }
}
