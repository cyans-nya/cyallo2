//! The trait method each operator calls (Q35).
//!
//! One table, so that the type checker, MIR and lowering agree on which
//! trait and method an operator is, and on how the method takes `self`.
//! An operator with no method (`&&`, `||`, plain `=`) has none here
//! rather than a default one.

use crate::lang::LangDecl;
use cyallo_parser::ast::{AssignOp, BinaryOp, UnaryOp};

/// How an operator's method takes `self`, as `core` declares it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Receiver {
    /// `fn add(self, ..)`: the operand itself.
    Value,
    /// `fn eq(&self, ..)` or `fn add_assign(&mut self, ..)`: a reference
    /// to it.
    Ref,
}

/// A method of an operator's trait: what `a + b`, `a == b`, `-a`, `a += b`
/// and `a[i]` call.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Operator {
    /// `Add::add`.
    Add,
    /// `Sub::sub`.
    Sub,
    /// `Mul::mul`.
    Mul,
    /// `Div::div`.
    Div,
    /// `Rem::rem`.
    Rem,
    /// `BitAnd::bitand`.
    BitAnd,
    /// `BitOr::bitor`.
    BitOr,
    /// `BitXor::bitxor`.
    BitXor,
    /// `Shl::shl`.
    Shl,
    /// `Shr::shr`.
    Shr,
    /// `PartialEq::eq`.
    Eq,
    /// `PartialEq::ne`.
    Ne,
    /// `PartialOrd::lt`.
    Lt,
    /// `PartialOrd::le`.
    Le,
    /// `PartialOrd::gt`.
    Gt,
    /// `PartialOrd::ge`.
    Ge,
    /// `Neg::neg`.
    Neg,
    /// `Not::not`.
    Not,
    /// `AddAssign::add_assign`.
    AddAssign,
    /// `SubAssign::sub_assign`.
    SubAssign,
    /// `MulAssign::mul_assign`.
    MulAssign,
    /// `DivAssign::div_assign`.
    DivAssign,
    /// `RemAssign::rem_assign`.
    RemAssign,
    /// `BitAndAssign::bitand_assign`.
    BitAndAssign,
    /// `BitOrAssign::bitor_assign`.
    BitOrAssign,
    /// `BitXorAssign::bitxor_assign`.
    BitXorAssign,
    /// `ShlAssign::shl_assign`.
    ShlAssign,
    /// `ShrAssign::shr_assign`.
    ShrAssign,
    /// `Index::index`.
    Index,
    /// `IndexMut::index_mut`: `a[i]` where it is changed.
    IndexMut,
}

impl Operator {
    /// Every operator method.
    pub const ALL: [Operator; 30] = [
        Self::Add,
        Self::Sub,
        Self::Mul,
        Self::Div,
        Self::Rem,
        Self::BitAnd,
        Self::BitOr,
        Self::BitXor,
        Self::Shl,
        Self::Shr,
        Self::Eq,
        Self::Ne,
        Self::Lt,
        Self::Le,
        Self::Gt,
        Self::Ge,
        Self::Neg,
        Self::Not,
        Self::AddAssign,
        Self::SubAssign,
        Self::MulAssign,
        Self::DivAssign,
        Self::RemAssign,
        Self::BitAndAssign,
        Self::BitOrAssign,
        Self::BitXorAssign,
        Self::ShlAssign,
        Self::ShrAssign,
        Self::Index,
        Self::IndexMut,
    ];

    /// The method an arithmetic, bit, shift or comparison operator calls.
    /// `&&` and `||` call none: they are control flow.
    pub fn binary(op: BinaryOp) -> Option<Self> {
        Some(match op {
            BinaryOp::Add => Self::Add,
            BinaryOp::Sub => Self::Sub,
            BinaryOp::Mul => Self::Mul,
            BinaryOp::Div => Self::Div,
            BinaryOp::Rem => Self::Rem,
            BinaryOp::BitAnd => Self::BitAnd,
            BinaryOp::BitOr => Self::BitOr,
            BinaryOp::BitXor => Self::BitXor,
            BinaryOp::Shl => Self::Shl,
            BinaryOp::Shr => Self::Shr,
            BinaryOp::Eq => Self::Eq,
            BinaryOp::Ne => Self::Ne,
            BinaryOp::Lt => Self::Lt,
            BinaryOp::Le => Self::Le,
            BinaryOp::Gt => Self::Gt,
            BinaryOp::Ge => Self::Ge,
            BinaryOp::And | BinaryOp::Or => return None,
        })
    }

    /// The method a compound assignment calls. Plain `=` calls none.
    pub fn assign(op: AssignOp) -> Option<Self> {
        Some(match op {
            AssignOp::Assign => return None,
            AssignOp::Add => Self::AddAssign,
            AssignOp::Sub => Self::SubAssign,
            AssignOp::Mul => Self::MulAssign,
            AssignOp::Div => Self::DivAssign,
            AssignOp::Rem => Self::RemAssign,
            AssignOp::BitXor => Self::BitXorAssign,
            AssignOp::BitAnd => Self::BitAndAssign,
            AssignOp::BitOr => Self::BitOrAssign,
            AssignOp::Shl => Self::ShlAssign,
            AssignOp::Shr => Self::ShrAssign,
        })
    }

    /// The binary operator a compound assignment applies: `+` for `+=`.
    /// Plain `=` applies none.
    pub fn applied(op: AssignOp) -> Option<BinaryOp> {
        Some(match op {
            AssignOp::Assign => return None,
            AssignOp::Add => BinaryOp::Add,
            AssignOp::Sub => BinaryOp::Sub,
            AssignOp::Mul => BinaryOp::Mul,
            AssignOp::Div => BinaryOp::Div,
            AssignOp::Rem => BinaryOp::Rem,
            AssignOp::BitXor => BinaryOp::BitXor,
            AssignOp::BitAnd => BinaryOp::BitAnd,
            AssignOp::BitOr => BinaryOp::BitOr,
            AssignOp::Shl => BinaryOp::Shl,
            AssignOp::Shr => BinaryOp::Shr,
        })
    }

    /// The method a prefix operator calls. Only `-` and `!` call one: the
    /// others are built in.
    pub fn unary(op: UnaryOp) -> Option<Self> {
        match op {
            UnaryOp::Neg => Some(Self::Neg),
            UnaryOp::Not => Some(Self::Not),
            UnaryOp::Deref | UnaryOp::Ref | UnaryOp::RefMut => None,
        }
    }

    /// The trait, as `#[lang]` names it.
    pub fn lang_trait(self) -> LangDecl {
        match self {
            Self::Add => LangDecl::Add,
            Self::Sub => LangDecl::Sub,
            Self::Mul => LangDecl::Mul,
            Self::Div => LangDecl::Div,
            Self::Rem => LangDecl::Rem,
            Self::BitAnd => LangDecl::BitAnd,
            Self::BitOr => LangDecl::BitOr,
            Self::BitXor => LangDecl::BitXor,
            Self::Shl => LangDecl::Shl,
            Self::Shr => LangDecl::Shr,
            Self::Eq | Self::Ne => LangDecl::PartialEq,
            Self::Lt | Self::Le | Self::Gt | Self::Ge => LangDecl::PartialOrd,
            Self::Neg => LangDecl::Neg,
            Self::Not => LangDecl::Not,
            Self::AddAssign => LangDecl::AddAssign,
            Self::SubAssign => LangDecl::SubAssign,
            Self::MulAssign => LangDecl::MulAssign,
            Self::DivAssign => LangDecl::DivAssign,
            Self::RemAssign => LangDecl::RemAssign,
            Self::BitAndAssign => LangDecl::BitAndAssign,
            Self::BitOrAssign => LangDecl::BitOrAssign,
            Self::BitXorAssign => LangDecl::BitXorAssign,
            Self::ShlAssign => LangDecl::ShlAssign,
            Self::ShrAssign => LangDecl::ShrAssign,
            Self::Index => LangDecl::Index,
            Self::IndexMut => LangDecl::IndexMut,
        }
    }

    /// The method's name in the trait.
    pub fn method_name(self) -> &'static str {
        match self {
            Self::Add => "add",
            Self::Sub => "sub",
            Self::Mul => "mul",
            Self::Div => "div",
            Self::Rem => "rem",
            Self::BitAnd => "bitand",
            Self::BitOr => "bitor",
            Self::BitXor => "bitxor",
            Self::Shl => "shl",
            Self::Shr => "shr",
            Self::Eq => "eq",
            Self::Ne => "ne",
            Self::Lt => "lt",
            Self::Le => "le",
            Self::Gt => "gt",
            Self::Ge => "ge",
            Self::Neg => "neg",
            Self::Not => "not",
            Self::AddAssign => "add_assign",
            Self::SubAssign => "sub_assign",
            Self::MulAssign => "mul_assign",
            Self::DivAssign => "div_assign",
            Self::RemAssign => "rem_assign",
            Self::BitAndAssign => "bitand_assign",
            Self::BitOrAssign => "bitor_assign",
            Self::BitXorAssign => "bitxor_assign",
            Self::ShlAssign => "shl_assign",
            Self::ShrAssign => "shr_assign",
            Self::Index => "index",
            Self::IndexMut => "index_mut",
        }
    }

    /// How the method takes `self`.
    pub fn receiver(self) -> Receiver {
        match self {
            Self::Add
            | Self::Sub
            | Self::Mul
            | Self::Div
            | Self::Rem
            | Self::BitAnd
            | Self::BitOr
            | Self::BitXor
            | Self::Shl
            | Self::Shr
            | Self::Neg
            | Self::Not => Receiver::Value,
            Self::Eq
            | Self::Ne
            | Self::Lt
            | Self::Le
            | Self::Gt
            | Self::Ge
            | Self::AddAssign
            | Self::SubAssign
            | Self::MulAssign
            | Self::DivAssign
            | Self::RemAssign
            | Self::BitAndAssign
            | Self::BitOrAssign
            | Self::BitXorAssign
            | Self::ShlAssign
            | Self::ShrAssign
            | Self::Index
            | Self::IndexMut => Receiver::Ref,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `core` declares each operator method, so the table can be checked
    /// against it rather than against a second copy of itself.
    const CORE: [&str; 2] = [
        include_str!("../../../core/ops.ya"),
        include_str!("../../../core/cmp.ya"),
    ];

    /// How `core` declares `method`'s receiver: the text after `(`.
    fn declared_receiver(method: &str) -> Receiver {
        let needle = format!("fn {method}(");
        let mut found = CORE
            .iter()
            .flat_map(|text| text.lines())
            .filter_map(|line| line.trim().strip_prefix(needle.as_str()))
            .map(|rest| {
                if rest.starts_with("self") {
                    Receiver::Value
                } else {
                    assert!(
                        rest.starts_with("&self") || rest.starts_with("&mut self"),
                        "`{method}` takes `{rest}`"
                    );
                    Receiver::Ref
                }
            });
        let first = found
            .next()
            .unwrap_or_else(|| panic!("`core` has no `{method}`"));
        assert!(
            found.all(|r| r == first),
            "`core` declares `{method}` twice, differently"
        );
        first
    }

    #[test]
    fn every_operator_takes_self_as_core_declares() {
        for op in Operator::ALL {
            assert_eq!(op.receiver(), declared_receiver(op.method_name()), "{op:?}");
        }
    }

    #[test]
    fn every_operator_is_listed_once() {
        for (i, op) in Operator::ALL.iter().enumerate() {
            assert!(!Operator::ALL[..i].contains(op), "{op:?}");
        }
    }

    #[test]
    fn every_binary_operator_but_the_lazy_ones_has_a_method() {
        use BinaryOp::*;
        let all = [
            Mul, Div, Rem, Add, Sub, Shl, Shr, BitAnd, BitXor, BitOr, Eq, Ne, Lt, Le, Gt, Ge, And,
            Or,
        ];
        for op in all {
            let found = Operator::binary(op);
            assert_eq!(found.is_none(), matches!(op, And | Or), "{op:?}");
            if let Some(found) = found {
                assert!(!found.lang_trait().name().ends_with("Assign"), "{op:?}");
            }
        }
    }

    #[test]
    fn every_compound_assignment_has_an_assign_method() {
        use AssignOp::*;
        for op in [
            Assign, Add, Sub, Mul, Div, Rem, BitXor, BitAnd, BitOr, Shl, Shr,
        ] {
            let found = Operator::assign(op);
            assert_eq!(found.is_none(), op == Assign, "{op:?}");
            if let Some(found) = found {
                assert!(found.lang_trait().name().ends_with("Assign"), "{op:?}");
                assert_eq!(found.receiver(), Receiver::Ref, "{op:?}");
                // `a op= b` calls the assign form of what `a op b` calls.
                let applied = Operator::applied(op).and_then(Operator::binary);
                let binary = applied.map(|b| b.lang_trait());
                assert_eq!(
                    binary.map(|name| format!("{name}Assign")),
                    Some(found.lang_trait().name().to_owned()),
                    "{op:?}"
                );
            }
        }
    }

    #[test]
    fn only_neg_and_not_call_a_method() {
        for op in [
            UnaryOp::Neg,
            UnaryOp::Not,
            UnaryOp::Deref,
            UnaryOp::Ref,
            UnaryOp::RefMut,
        ] {
            assert_eq!(
                Operator::unary(op).is_some(),
                matches!(op, UnaryOp::Neg | UnaryOp::Not),
                "{op:?}"
            );
        }
    }
}
