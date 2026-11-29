//! What a name resolves to.

use cyallo_hir::{ItemId, LangItem, PatId};
use cyallo_lexer::Symbol;

use crate::program::{ComponentId, FileId, ModuleId};

/// An item, named by where it is: a file and the item's id in that file's
/// HIR. Items in modules, in `impl` blocks, in traits and in blocks all
/// have one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DefId {
    /// The file.
    pub file: FileId,
    /// The item.
    pub item: ItemId,
}

/// A local name: a binding in a pattern, or a parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Local {
    /// A binding pattern, `x` in `let x = ..`, a parameter or a match arm.
    Binding {
        /// The file.
        file: FileId,
        /// The binding pattern.
        pat: PatId,
    },
    /// `const N: T`, the `index`-th parameter of `def`.
    ConstParam {
        /// The routine.
        def: DefId,
        /// Its position among the parameters.
        index: u32,
    },
    /// `[T: Bound]`, the `index`-th generic parameter of `def`.
    GenericParam {
        /// The routine or `impl`.
        def: DefId,
        /// Its position among the generic parameters.
        index: u32,
    },
}

/// What a name or path refers to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Res {
    /// A module.
    Module(ModuleId),
    /// Another component, reached by name: `core`.
    Component(ComponentId),
    /// An item.
    Def(DefId),
    /// The `index`-th variant of the enum that `def` defines, found in its
    /// source: `Shape::Rect` for `const Shape = enum { .., Rect: .. }`.
    Variant {
        /// The item that defines the enum.
        def: DefId,
        /// The variant's position.
        index: u32,
    },
    /// A local name.
    Local(Local),
    /// A built-in type, such as `i32` or `type`.
    Primitive(Symbol),
    /// A lang item named by desugared code.
    Lang(LangItem),
    /// `self`, the receiver.
    SelfValue,
    /// `Self`, the type of an `impl` or trait.
    SelfType,
    /// A path that goes on into something only type checking can see:
    /// `T::Item`, `Self::Some`, `i64::MIN`, or `Option::Some` where
    /// `Option` is built by a `fn`. `base` is the item the path went
    /// through, if it went through one.
    Deferred {
        /// The last item the path named before it could go no further.
        base: Option<DefId>,
    },
}
