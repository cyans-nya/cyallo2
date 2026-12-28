//! The type table: every type in a program, each stored once, and every
//! item's signature.

use super::*;

/// Every type in a program, and every item's signature.
#[derive(Debug, Default)]
pub struct TypeTable {
    pub(super) kinds: Vec<TyKind>,
    pub(super) ids: HashMap<TyKind, TyId>,
    /// For each type, whether an inference variable is inside it, so
    /// resolving a type without one costs nothing.
    pub(super) has_var: Vec<bool>,
    /// `TyKind::Var(n)` at `n`. A variable's id is [`VAR_FLAG`] plus its
    /// number, which counts from zero in each body: once a body is finished
    /// its types hold no variables, so the next body can reuse the numbers,
    /// and variables are never hashed.
    pub(super) var_kinds: Vec<TyKind>,
    /// The type of each type written in a file.
    pub written: HashMap<(FileId, TypeId), TyId>,
    /// What each `const` item is.
    pub consts: HashMap<DefId, ConstClass>,
    /// The type each expression of type `type` names, as `u8` or `List(T)`
    /// in a type-building `fn`'s body, for code run while checking (Q44.8).
    pub denoted: HashMap<(FileId, ExprId), TyId>,
    /// Each routine's signature.
    pub routines: HashMap<DefId, RoutineSig>,
    /// For each `impl`, the traits its generic parameters must implement,
    /// as written with their arguments, by parameter index. Markers aren't
    /// here: the checker decides them.
    pub impl_requirements: HashMap<DefId, Box<[(u32, TyId)]>>,
    /// The traits primitives have by built-in rules, with no `impl`.
    pub builtin_impls: HashSet<(DefId, Prim)>,
    /// The traits every ranged integer has by built-in rules (Q61.5).
    pub ranged_impls: HashSet<DefId>,
    /// What each call of a type-building `fn` expands to (stage 2), and the
    /// type each written range is.
    /// Written only through [`TypeTable::record_expansion`], which keeps
    /// `instances` in step.
    pub expansions: HashMap<TyId, Expansion>,
    /// For each type-building `fn`, the calls of it in `expansions`: where
    /// a later stage finds an instance by its arguments.
    pub instances: HashMap<DefId, Vec<TyId>>,
    /// For each type-building `fn` with a body, which of its `const`
    /// parameters the body uses, one bit each: a call is the type its body
    /// makes from those, so two calls that differ only in another argument
    /// are one type, as in Zig ("Type identity", Q46.1).
    pub uses: HashMap<DefId, u64>,
    /// Each value written in a type that computes from parameters of the
    /// routine that holds it, as `N as usize` in `[N as usize]u8`, with
    /// that routine; a parameter alone is not one (Q44.10).
    pub reads_params: HashMap<Written, DefId>,
    /// Each parameter in an `impl`'s brackets that is a value, as `N` in
    /// `[N: usize]`, by the `impl` and its position. A routine's are in
    /// its signature.
    pub impl_values: HashSet<(DefId, u32)>,
    /// Each expression of [`TypeTable::reads_params`] in a type-building
    /// `fn`, with the arguments of a call that expanded it.
    applied: Vec<Applied>,
    applied_ids: HashMap<Applied, AppliedId>,
    /// The type of each expression in a checked body (stage 3): for each
    /// file, by expression index; [`TyId::NONE`] where none was checked.
    expr_types: Vec<Vec<TyId>>,
    /// The type of each binding pattern in a checked body.
    pub local_types: HashMap<(FileId, cyallo_hir::PatId), TyId>,
    /// The type of each `const` that is a value, from its value when no
    /// type is written.
    pub const_types: HashMap<DefId, TyId>,
    /// What each `const` whose value is a computed type evaluated to.
    pub computed: HashMap<DefId, TyId>,
    /// The routine each method call (`x.m()`) and associated path
    /// (`Point::new`) in a checked body resolved to, for MIR.
    pub resolved: HashMap<(FileId, ExprId), Resolved>,
    /// Whether each type in the table is `Copy`, for MIR. While checking,
    /// only the types of the expressions and locals checked so far are
    /// here, all that code run then reads; a type with an inference
    /// variable in it never is.
    pub copy: HashMap<TyId, bool>,
    /// The type of `self` in each method that takes it.
    pub self_types: HashMap<DefId, TyId>,
    /// Whether each type a reference points to is `Sized` (Q41.2), so the
    /// reference is an address alone rather than an address and a length.
    /// The target of every reference type in the table is here.
    pub sized: HashMap<TyId, bool>,
    /// Each array length and value argument written in a type that can be
    /// known while checking and is a number that fits, for the lowering.
    pub counts: HashMap<Written, u64>,
    /// Each array length and value argument written in a type that can be
    /// known while checking, whatever its type, for the lowering.
    pub values: HashMap<Written, ConstValue>,
    /// What each `const` that is a value evaluated to, for the lowering.
    /// One the evaluator can't run yet has no entry.
    pub const_values: HashMap<DefId, Value>,
    /// What each argument of a `const` parameter that isn't a type
    /// evaluated to, by the argument. One that passes the caller's own
    /// `const` parameter on has no entry: each instance has its own.
    pub const_args: HashMap<(FileId, ExprId), Value>,
    /// For each path in a checked body that names a generic routine, the
    /// `impl` that met each bound of its type parameters, where an `impl`
    /// did: the borrow checker proves what its header says there
    /// (`docs/borrow_check.md`, B4.6).
    pub chosen: HashMap<(FileId, ExprId), Vec<Chosen>>,
    /// Each `a[i]` whose element is changed, so that it goes through
    /// `IndexMut`, not `Index` (Q35.9).
    pub index_muts: HashSet<(FileId, ExprId)>,
    /// Each expression whose value is seen as a trait object: a reference
    /// coerced to `&dyn Trait` (`docs/borrow_check.md`, B4.6).
    pub dyn_coercions: HashMap<(FileId, ExprId), DynCoercion>,
    /// Each expression whose value is an anonymous record that becomes a
    /// record type, by the type it becomes: MIR builds that record from
    /// its fields by name, since the two may list them in another order.
    pub record_conversions: HashMap<(FileId, ExprId), TyId>,
    /// Each trait's supertraits, and theirs, by the trait type as a bound
    /// or a `dyn` type names it, its arguments put in.
    pub supertraits: HashMap<TyId, Arc<[TyId]>>,
    /// The associated `const`s each bound fixes, `Item = T`, by the bound
    /// as written: its own and its traits' supertraits'.
    pub constraints: HashMap<TyId, Arc<[Constraint]>>,
    /// What each `Self::Item` or `I::Item` written in a signature means
    /// there, and each path on a type named outright, as `R::Item`.
    pub written_projections: HashMap<TyId, TyId>,
    /// The trait, as a bound names it, that each `T::Item` written means
    /// `Item` through, for lowering to pick the `impl` by.
    pub projection_traits: HashMap<TyId, TyId>,
    /// The types checking gave the generic parameters of the routine a
    /// call runs, by their positions, at the expression that chose it;
    /// [`TyId::NONE`] for a parameter that isn't a type.
    pub generic_args: HashMap<(FileId, ExprId), Arc<[TyId]>>,
    /// The trait each trait member is declared in.
    pub member_traits: HashMap<DefId, DefId>,
    /// The `impl` each member of one is written in.
    pub member_impls: HashMap<DefId, DefId>,
    /// Each use of a trait's member found through a generic parameter's
    /// bound: the parameter, by the item declaring it and its index. The
    /// borrow checker takes the trait's arguments from that bound.
    pub bound_calls: HashMap<(FileId, ExprId), (DefId, u32)>,
    /// What each initializer passes its member, by the initializer:
    /// `[N]Item` for `Path::[..]`, its items' type the `impl`'s `Item`, and
    /// the `impl`'s `Fields` for `Path::{ .. }`.
    pub init_args: HashMap<(FileId, ExprId), TyId>,
}

/// An associated `const` a bound fixes: `Item = T` in `It[Item = T]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Constraint {
    /// The trait, as the bound names it.
    pub trait_ty: TyId,
    /// The `const`.
    pub name: Symbol,
    /// Its value.
    pub ty: TyId,
}

/// A reference coerced to a reference to a trait object, as `&p` given
/// where `&dyn Show` is wanted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DynCoercion {
    /// The type it becomes, `&dyn Show`.
    pub target: TyId,
    /// The type of the value behind the reference, `P`.
    pub source: TyId,
    /// The `impl` chosen for `source`, for each trait of the trait object
    /// and their supertraits, in order: the borrow checker proves each
    /// header against `source`, and lowering builds the vtable from them.
    pub chosen: Vec<Chosen>,
}

/// What an `impl` was chosen for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChosenFor {
    /// A type parameter of the routine or `impl`, by its index among its
    /// generics.
    Param(u32),
    /// The `Self` of a trait's member called here: an operator, a lang
    /// item such as `for`'s `next`, a method found in an `impl`.
    SelfType,
}

/// The `impl` that met a bound of a generic routine's type parameter, or
/// of an `impl`'s, or that a call of a trait's member chose for `Self`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chosen {
    /// What it was chosen for.
    pub of: ChosenFor,
    /// The `impl` item.
    pub impl_def: DefId,
    /// The `impl`s that met the bounds of its own type parameters, where
    /// one did: `impl[T: Flush] Flush for Wrap(T)` is chosen for
    /// `Wrap(Pair('l, 's))` with the `impl` for `Pair('l, 's)`.
    pub nested: Vec<Chosen>,
}

/// What a method call or an associated path resolved to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Resolved {
    /// The routine: a member of an `impl`, or of a trait when the type is
    /// only known through its bounds.
    pub def: DefId,
    /// How many times a method call's receiver was dereferenced to find it.
    pub derefs: u32,
}

impl TypeTable {
    /// The traits a bound asks for: `A + B` asks for both, and
    /// `A[Item = T]` for `A`.
    pub fn bound_traits(&self, bound: TyId, out: &mut impl Extend<TyId>) {
        match self.kind(bound) {
            TyKind::Bounds(list) => {
                for &b in list.iter() {
                    self.bound_traits(b, out);
                }
            }
            TyKind::Constrained { base, .. } => out.extend([*base]),
            // `?Sized` lifts a requirement; it adds none.
            TyKind::Prim(Prim::Type) | TyKind::Maybe(_) => {}
            _ => out.extend([bound]),
        }
    }

    /// Records what the call `ty` expands to, and indexes it under its
    /// `fn` the first time.
    pub(crate) fn record_expansion(&mut self, ty: TyId, expansion: Expansion) {
        if self.expansions.insert(ty, expansion).is_none()
            && let TyKind::Apply { def, .. } = *self.kind(ty)
        {
            self.instances.entry(def).or_default().push(ty);
        }
    }

    /// The id of `kind` if it is in the table, without adding it: for a
    /// later stage, such as MIR, to name a type checking already made.
    pub fn find(&self, kind: &TyKind) -> Option<TyId> {
        self.ids.get(kind).copied()
    }

    /// True if the trait method `member` is in a trait object's vtable:
    /// it takes `&self` or `&mut self`, has no parameters in brackets, and
    /// names `Self` nowhere else, so a call through the object knows the
    /// types of everything it passes. Others can't be called through one.
    pub fn is_dyn_method(&self, member: DefId) -> bool {
        let Some(sig) = self.routines.get(&member) else {
            return false;
        };
        let by_ref = matches!(
            sig.params.first(),
            Some(ParamSig::SelfShort(
                cyallo_hir::hir::SelfMode::Ref | cyallo_hir::hir::SelfMode::RefMut
            ))
        );
        let others = sig.params.iter().skip(1).filter_map(|p| match p {
            ParamSig::Value(t) | ParamSig::SelfTyped(t) => Some(*t),
            _ => None,
        });
        by_ref
            && sig.generics.is_empty()
            && !others.chain([sig.ret]).any(|t| self.mentions_self(t, 0))
    }

    /// True if `ty` has `Self` inside it.
    pub(super) fn mentions_self(&self, ty: TyId, depth: u32) -> bool {
        if depth > MAX_NESTING {
            return false;
        }
        let kind = self.kind(ty);
        matches!(kind, TyKind::SelfTy(_))
            || eval_children(kind).any(|t| self.mentions_self(t, depth + 1))
    }

    /// The id of the built-in type `prim`, if the program has made it.
    pub fn prim_id(&self, prim: Prim) -> Option<TyId> {
        self.ids.get(&TyKind::Prim(prim)).copied()
    }

    /// What `ty` is.
    pub fn kind(&self, ty: TyId) -> &TyKind {
        if ty.0 & VAR_FLAG != 0 {
            return &self.var_kinds[(ty.0 & !VAR_FLAG) as usize];
        }
        &self.kinds[ty.0 as usize]
    }

    /// The type of `expr` in `file`, if a body was checked there.
    pub fn expr_type(&self, file: FileId, expr: ExprId) -> Option<TyId> {
        let ty = *self
            .expr_types
            .get(file.0 as usize)?
            .get(expr.index() as usize)?;
        (ty != TyId::NONE).then_some(ty)
    }

    /// Records the type of `expr` in `file`, which has `exprs` expressions.
    pub(super) fn set_expr_type(&mut self, file: FileId, exprs: usize, expr: ExprId, ty: TyId) {
        let index = file.0 as usize;
        if self.expr_types.len() <= index {
            self.expr_types.resize(index + 1, Vec::new());
        }
        let types = &mut self.expr_types[index];
        if types.len() < exprs {
            types.resize(exprs, TyId::NONE);
        }
        if let Some(slot) = types.get_mut(expr.index() as usize) {
            *slot = ty;
        }
    }

    /// The id of `kind`, added if new.
    pub(super) fn intern(&mut self, kind: TyKind) -> TyId {
        if let TyKind::Var(n) = kind {
            while self.var_kinds.len() <= n as usize {
                let next = to_index(self.var_kinds.len());
                self.var_kinds.push(TyKind::Var(next));
            }
            return TyId(VAR_FLAG | n);
        }
        if let Some(&id) = self.ids.get(&kind) {
            return id;
        }
        let id = TyId(to_index(self.kinds.len()));
        let has_var = match &kind {
            TyKind::Var(_) => true,
            other => eval_children(other).into_iter().any(|t| self.has_var(t)),
        };
        self.has_var.push(has_var);
        self.kinds.push(kind.clone());
        self.ids.insert(kind, id);
        id
    }

    /// Every type in the table, in the order made.
    pub fn ids(&self) -> impl Iterator<Item = TyId> + use<> {
        (0..to_index(self.kinds.len())).map(TyId)
    }

    /// True if an inference variable is inside `ty`.
    pub(crate) fn has_var(&self, ty: TyId) -> bool {
        ty.0 & VAR_FLAG != 0 || self.has_var[ty.0 as usize]
    }

    /// What the call `ty` expands to, if it is a call stage 2 expanded.
    pub fn expansion(&self, ty: TyId) -> Option<&Expansion> {
        self.expansions.get(&ty)
    }

    /// True if the body of the type-building `fn` `def` uses its
    /// `index`-th parameter, so a call's argument there is part of the
    /// type. True where that isn't known: a `#[cyallo::runtime]` type, or
    /// a position past what is tracked.
    pub fn body_uses(&self, def: DefId, index: usize) -> bool {
        match (self.uses.get(&def), u32::try_from(index)) {
            (Some(bits), Ok(i)) if i < u64::BITS => bits & (1 << i) != 0,
            _ => true,
        }
    }

    /// The expression and arguments `id` stands for.
    pub fn applied(&self, id: AppliedId) -> &Applied {
        &self.applied[id.0 as usize]
    }

    /// Every [`Applied`] in the table, with its id.
    pub fn all_applied(&self) -> impl Iterator<Item = (AppliedId, &Applied)> {
        (0u32..).zip(&self.applied).map(|(i, a)| (AppliedId(i), a))
    }

    /// The id of `applied`, added if it is new.
    pub(crate) fn intern_applied(&mut self, applied: Applied) -> AppliedId {
        if let Some(&id) = self.applied_ids.get(&applied) {
            return id;
        }
        let id = AppliedId(to_index(self.applied.len()));
        self.applied.push(applied.clone());
        self.applied_ids.insert(applied, id);
        id
    }

    /// The type the `const` item `def` names: a type of its own for a
    /// record, enum, trait or world it writes, what it is another name for,
    /// or what it computes. `None` if it is a value, or not classified yet.
    ///
    /// The one place that turns a `const` into a type. While checking, ask
    /// `Builder::const_type`, which classifies it first.
    pub fn const_type(&self, def: DefId) -> Option<TyId> {
        match self.consts.get(&def)? {
            ConstClass::Nominal(_) => self.ids.get(&TyKind::Named(def)).copied(),
            ConstClass::Alias(ty) => Some(*ty),
            ConstClass::Computed => self.ids.get(&TyKind::Const(def)).copied(),
            ConstClass::Value => None,
        }
    }

    /// Records what the `const` item `def` is, unless it is known, with the
    /// type [`TypeTable::const_type`] gives for it.
    pub(super) fn classify(&mut self, def: DefId, class: ConstClass) {
        match class {
            ConstClass::Nominal(_) => _ = self.intern(TyKind::Named(def)),
            ConstClass::Computed => _ = self.intern(TyKind::Const(def)),
            ConstClass::Alias(_) | ConstClass::Value => {}
        }
        self.consts.entry(def).or_insert(class);
    }

    /// `ty`, or the type it names if it is a call that makes no new type or
    /// a `const` whose type was computed: `MyVec(10)` is `[10]u8` when
    /// `MyVec`'s body is `{ [N]u8 }`. Only a record or enum a call builds is
    /// a type of its own, so a call is never an alias.
    pub fn named(&self, ty: TyId) -> TyId {
        let mut ty = ty;
        for _ in 0..MAX_NESTING {
            ty = match (self.kind(ty), self.expansions.get(&ty)) {
                (_, Some(&Expansion::Alias(to))) => to,
                (TyKind::Const(def), _) => match self.computed.get(def) {
                    Some(&to) => to,
                    None => return ty,
                },
                _ => return ty,
            };
        }
        ty
    }

    /// The type written at `ty` in `file`, if stage 1 saw it.
    pub fn of(&self, file: FileId, ty: TypeId) -> Option<TyId> {
        self.written.get(&(file, ty)).copied()
    }
}
