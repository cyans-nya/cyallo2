//! What MIR asks of AIR's types, read only: fields, variants, what a
//! reference or pointer points to, and whether a type is `Copy`.

use crate::mir::{MirAlloc, Projection};
use cyallo_air::DefId;
use cyallo_air::prim::Prim;
use cyallo_air::program::Program;
use cyallo_air::types::{ConstClass, Expansion, FieldTy, NominalKind, TyId, TyKind, TypeTable};
use cyallo_hir::LangDecl;
use cyallo_hir::hir::{ExprKind, ItemKind, PointerKind, ShapeKind};
use cyallo_lexer::Symbol;

/// AIR's types, with the program they describe.
#[derive(Clone, Copy)]
pub(crate) struct Types<'a> {
    pub program: &'a Program,
    pub table: &'a TypeTable,
}

/// How a field is reached: at a fixed offset, or through the value's
/// shape at runtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FieldAccess {
    /// A record's field, or an object's declared field.
    Fixed,
    /// A property of an object, or any field of a `dynamic` view.
    Dynamic,
}

impl<'a> Types<'a> {
    /// What `ty` is; an error for [`TyId::NONE`]. A call that makes no
    /// new type is the type it names.
    pub fn kind(&self, ty: TyId) -> &'a TyKind {
        static ERROR: TyKind = TyKind::Error;
        if ty == TyId::NONE {
            return &ERROR;
        }
        self.table.kind(self.table.named(ty))
    }

    /// The structure of a named type or of a call that builds one.
    fn body(&self, ty: TyId) -> Option<TyId> {
        // As in `kind`: a type not known has no structure.
        if ty == TyId::NONE {
            return None;
        }
        let ty = self.table.named(ty);
        match self.kind(ty) {
            TyKind::Shape { .. } | TyKind::Enum(..) => Some(ty),
            TyKind::Named(def) => self.named_body(*def),
            TyKind::Apply { .. } => match self.table.expansion(ty)? {
                Expansion::Nominal { body, .. } => Some(*body),
                _ => None,
            },
            _ => None,
        }
    }

    /// The structure a `const` named type is written with.
    fn named_body(&self, def: DefId) -> Option<TyId> {
        let file = self.program.file(def.file);
        let ItemKind::Const {
            value: Some(value), ..
        } = file.hir.item(def.item).kind
        else {
            return None;
        };
        match file.hir.expr(value).kind {
            ExprKind::Type(t) => self.table.of(def.file, t),
            _ => None,
        }
    }

    /// True if the header of a named type, or of one a call builds, gives
    /// up `marker` (`record: !Plain { .. }`, Q34.4).
    pub fn gives_up(&self, ty: TyId, marker: LangDecl) -> bool {
        match self.body(ty).map(|b| self.kind(b)) {
            Some(TyKind::Shape { given_up, .. } | TyKind::Enum(_, given_up, _)) => {
                given_up.contains(marker)
            }
            _ => false,
        }
    }

    /// The fields of a record, object or view type, with its arguments in.
    pub fn fields(&self, ty: TyId) -> Option<&'a [FieldTy]> {
        match self.kind(self.body(ty)?) {
            TyKind::Shape { fields, .. } => Some(fields),
            _ => None,
        }
    }

    /// The variants of an enum type, with its arguments in.
    pub fn variants(&self, ty: TyId) -> Option<&'a [(Symbol, Option<TyId>)]> {
        match self.kind(self.body(ty)?) {
            TyKind::Enum(variants, ..) => Some(variants),
            _ => None,
        }
    }

    /// The type of the field `name` of `ty`.
    pub fn field(&self, ty: TyId, name: Symbol) -> Option<TyId> {
        self.fields(ty)?
            .iter()
            .find(|f| f.name == name)
            .map(|f| f.ty)
    }

    /// The payload type of the `index`-th variant of `ty`.
    pub fn payload(&self, ty: TyId, index: u32) -> Option<TyId> {
        self.variants(ty)?.get(index as usize)?.1
    }

    /// The `index`-th element of a tuple type.
    pub fn element(&self, ty: TyId, index: u32) -> Option<TyId> {
        match self.kind(ty) {
            TyKind::Tuple(items) => items.get(index as usize).copied(),
            _ => None,
        }
    }

    /// What a reference, or a pointer that field access looks through,
    /// points to.
    pub fn deref(&self, ty: TyId) -> Option<TyId> {
        match self.kind(ty) {
            TyKind::Ref { inner, .. }
            | TyKind::Pointer {
                kind:
                    PointerKind::Gc
                    | PointerKind::FrozenGc
                    | PointerKind::Rc
                    | PointerKind::GcRef
                    | PointerKind::FrozenGcRef,
                inner,
            } => Some(*inner),
            _ => None,
        }
    }

    /// True for a pointer into an object the collector frees: `gc T`,
    /// `frozen gc T` or a `gc ref`.
    pub fn is_collected(&self, ty: TyId) -> bool {
        matches!(
            self.kind(ty),
            TyKind::Pointer {
                kind: PointerKind::Gc
                    | PointerKind::FrozenGc
                    | PointerKind::GcRef
                    | PointerKind::FrozenGcRef,
                ..
            }
        )
    }

    /// B5.7: each dereference of `projection`, by its position, and whether
    /// it is a lasting one: of a `frozen gc ref` reached through nothing
    /// but references and other such. `ty_at(i)` is the type dereferenced
    /// at `i`, or `None` if it is known to be a reference's.
    pub fn derefs(
        self,
        projection: &[Projection],
        mut ty_at: impl FnMut(usize) -> Option<TyId>,
    ) -> impl Iterator<Item = (usize, bool)> {
        let mut changeable = false;
        projection
            .iter()
            .enumerate()
            .filter(|(_, step)| **step == Projection::Deref)
            .map(move |(i, _)| {
                let Some(ty) = ty_at(i) else {
                    return (i, false);
                };
                let lasting = match self.kind(ty) {
                    TyKind::Ref { .. } => false,
                    TyKind::Pointer {
                        kind: PointerKind::FrozenGcRef,
                        ..
                    } => !changeable,
                    _ => {
                        changeable = true;
                        false
                    }
                };
                (i, lasting)
            })
    }

    /// `usize`, which AIR has made wherever MIR indexes by itself.
    pub fn usize_ty(&self) -> TyId {
        self.table.prim_id(Prim::Usize).unwrap_or(TyId::NONE)
    }

    /// The element of an array or slice type.
    pub fn elem(&self, ty: TyId) -> Option<TyId> {
        match self.kind(ty) {
            TyKind::Array { elem, .. } | TyKind::Slice(elem) => Some(*elem),
            _ => None,
        }
    }

    /// True if `ty`, an index's type, is a record, as a range is: an
    /// array or slice indexed by it goes through `Index`, not to an
    /// element.
    pub fn is_record_index(&self, ty: TyId) -> bool {
        matches!(self.kind(ty), TyKind::Named(_) | TyKind::Apply { .. })
    }

    /// True for a reference, false for a pointer, `None` for neither.
    pub fn is_reference(&self, ty: TyId) -> Option<bool> {
        match self.kind(ty) {
            TyKind::Ref { .. } => Some(true),
            TyKind::Pointer { .. } => Some(false),
            _ => None,
        }
    }

    /// The built-in type `ty` is, if it is one.
    pub fn prim(&self, ty: TyId) -> Option<Prim> {
        match self.kind(ty) {
            TyKind::Prim(p) => Some(*p),
            _ => None,
        }
    }

    /// True for a built-in type, a ranged integer, or a literal type no annotation fixed:
    /// operators on these are the machine's, not a trait's.
    pub fn is_primitive(&self, ty: TyId) -> bool {
        matches!(
            self.kind(ty),
            TyKind::Prim(_)
                | TyKind::Ranged(_)
                | TyKind::Literal(_)
                | TyKind::Error
                | TyKind::Unknown
                | TyKind::Var(_)
        ) || ty == TyId::NONE
    }

    /// How a field `name` of a value of type `ty` (after looking through
    /// references and pointers) is reached.
    pub fn field_access(&self, ty: TyId, name: Symbol) -> FieldAccess {
        let shape = |kind: ShapeKind, declared: bool| match kind {
            ShapeKind::Record => FieldAccess::Fixed,
            ShapeKind::Object if declared => FieldAccess::Fixed,
            ShapeKind::Object | ShapeKind::Dynamic => FieldAccess::Dynamic,
        };
        let Some(body) = self.body(ty) else {
            return FieldAccess::Fixed;
        };
        match self.kind(body) {
            TyKind::Shape { kind, fields, .. } => {
                let declared = fields.iter().any(|f| f.name == name);
                match (self.kind(ty), self.nominal(ty)) {
                    (_, Some(NominalKind::Dynamic)) => FieldAccess::Dynamic,
                    (_, Some(NominalKind::Object)) => shape(ShapeKind::Object, declared),
                    _ => shape(*kind, declared),
                }
            }
            _ => FieldAccess::Fixed,
        }
    }

    /// What kind of named type `ty` is, if it is a named one.
    fn nominal(&self, ty: TyId) -> Option<NominalKind> {
        match self.kind(ty) {
            TyKind::Named(def) => match self.table.consts.get(def)? {
                ConstClass::Nominal(kind) => Some(*kind),
                _ => None,
            },
            TyKind::Apply { .. } => match self.table.expansion(self.table.named(ty))? {
                Expansion::Nominal { kind, .. } => Some(*kind),
                _ => None,
            },
            _ => None,
        }
    }

    /// True if `ty` may hold an `object` or a `dynamic` view, whose
    /// methods are looked up at runtime.
    pub fn is_dynamic(&self, ty: TyId) -> bool {
        let shape = match self.body(ty).map(|b| self.kind(b)) {
            Some(TyKind::Shape { kind, .. }) => {
                matches!(kind, ShapeKind::Object | ShapeKind::Dynamic)
            }
            _ => false,
        };
        shape
            || matches!(
                self.nominal(ty),
                Some(NominalKind::Object | NominalKind::Dynamic)
            )
    }

    /// True if reading a value of type `ty` copies it rather than moving
    /// it, as AIR answered for every type it made. Otherwise only a
    /// primitive is known to: a value of any other, or of none
    /// ([`TyId::NONE`]), is moved, so a second use of it is reported
    /// rather than passed unchecked.
    pub fn is_copy(&self, ty: TyId) -> bool {
        if ty == TyId::NONE {
            return false;
        }
        self.table
            .copy
            .get(&ty)
            .copied()
            .unwrap_or_else(|| match self.kind(ty) {
                TyKind::Prim(p) => !p.is_text(),
                TyKind::Ranged(_) => true,
                _ => false,
            })
    }
}

/// The type of `place` in `body`, from its local's type and its steps;
/// [`TyId::NONE`] where a step's type isn't known.
pub(crate) fn place_ty<A: MirAlloc>(
    types: Types<'_>,
    body: &crate::mir::Body<A>,
    place: &crate::mir::Place<A>,
) -> TyId {
    steps_ty(types, body, place.local, &place.projection)
}

/// The type of the place `local` then `steps`, as [`place_ty`]: for a
/// prefix of a place, with no place built for it.
pub(crate) fn derefed_ty<A: MirAlloc>(
    types: Types<'_>,
    body: &crate::mir::Body<A>,
    local: crate::mir::LocalId,
    steps: &[Projection],
) -> Option<TyId> {
    // A borrow MIR took has no type of its own: it is a reference.
    if steps.is_empty() && body.local(local).borrow.is_some() {
        return None;
    }
    Some(steps_ty(types, body, local, steps))
}

pub(crate) fn steps_ty<A: MirAlloc>(
    types: Types<'_>,
    body: &crate::mir::Body<A>,
    local: crate::mir::LocalId,
    steps: &[crate::mir::Projection],
) -> TyId {
    use crate::mir::Projection;
    let decl = body.local(local);
    let ty = decl.ty;
    let mut steps = steps;
    // A borrow MIR took has no type of its own, only what it refers to.
    if let Some(borrow) = decl.borrow {
        match steps.split_first() {
            Some((Projection::Deref, rest)) if !borrow.slice => steps = rest,
            _ => return TyId::NONE,
        }
    }
    walk_ty(types, ty, steps)
}

/// The type `steps` reach from a value of type `ty`.
pub(crate) fn walk_ty(types: Types<'_>, mut ty: TyId, steps: &[crate::mir::Projection]) -> TyId {
    use crate::mir::Projection;
    for step in steps {
        ty = match step {
            Projection::Deref => types.deref(ty),
            Projection::Field(name) => types.field(ty, *name),
            Projection::TupleField(i) => types.element(ty, *i),
            Projection::Index(_) => types.elem(ty),
            Projection::Downcast { index, .. } => types.payload(ty, *index),
        }
        .unwrap_or(TyId::NONE);
    }
    ty
}
