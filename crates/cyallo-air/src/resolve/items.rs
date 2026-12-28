//! Items: their headers, generics and routine signatures.

use super::{
    AirError, DefId, Entry, GenericParam, GenericParamKind, HashSet, ImplInfo, ItemId, ItemKind,
    Local, ParamKind, Res, Routine, Symbol, TypeId, Walker, to_index,
};
use crate::prim::Prim;
use crate::scope::{defined_type, followed};

impl<'a, E: Extend<AirError>> Walker<'a, E> {
    pub(super) fn item(&mut self, id: ItemId) {
        let item = *self.hir.item(id);
        match item.kind {
            ItemKind::Const { ty, value, .. } => {
                self.opt_ty(ty);
                if let Some(value) = value {
                    // What `Self` is in a named constraint is still open.
                    let constraint = ty.is_some_and(|ty| self.is_constraint(ty));
                    let around = self.has_self_type;
                    self.has_self_type |= constraint;
                    self.expr(value);
                    self.has_self_type = around;
                }
            }
            ItemKind::Routine(routine) => self.routine(id, routine),
            ItemKind::Impl {
                generics,
                trait_ref,
                self_ty,
                items,
            } => {
                self.push();
                self.impl_header(id, generics, trait_ref, self_ty);
                for &member in self.hir.list(items) {
                    self.item(member);
                }
                self.has_self_type = false;
                self.pop();
            }
            ItemKind::Mod { .. } | ItemKind::Use(_) | ItemKind::Error => {}
        }
        if self.locals.is_empty() {
            let def = DefId {
                file: self.file,
                item: id,
            };
            if def == self.owner {
                self.out.add_def(def, self.module);
            }
        }
    }

    /// True if `ty`, resolved already, is `constraint`.
    fn is_constraint(&self, ty: TypeId) -> bool {
        matches!(
            self.out.types.get(&(self.file, ty)),
            Some(&Res::Primitive(name))
                if self.program.name_str(name).as_deref() == Some(Prim::Constraint.name())
        )
    }

    /// The header of the `impl` item `id`, recorded as an [`ImplInfo`].
    pub(super) fn impl_header(
        &mut self,
        id: ItemId,
        generics: cyallo_hir::hir::List<GenericParam>,
        trait_ref: Option<TypeId>,
        self_ty: TypeId,
    ) {
        self.has_self_type = true;
        self.generics(id, generics, &mut HashSet::new());
        let trait_def = trait_ref.and_then(|t| self.ty_def(t));
        let self_def = self.ty_def(self_ty);
        self.out.impls.push(ImplInfo {
            def: DefId {
                file: self.file,
                item: id,
            },
            self_def,
            trait_def,
        });
    }

    /// Resolves a type and returns the item that declares what it names, if
    /// it is a path to one: `List` in `List(T)`, or `T` for `U` after
    /// `const U = T;`. `None` for a `const` whose type only checking knows,
    /// as `const C = List(i32);`: it may be any type.
    pub(super) fn ty_def(&mut self, ty: TypeId) -> Option<DefId> {
        self.ty(ty);
        match self.out.types.get(&(self.file, ty)) {
            Some(&res @ Res::Def(_)) => match self.followed(res) {
                Res::Def(def) if self.shows_type(def) => Some(def),
                _ => None,
            },
            _ => None,
        }
    }

    /// True if `def` declares a type where it is written, rather than
    /// computing one.
    fn shows_type(&self, def: DefId) -> bool {
        matches!(
            self.program.file(def.file).hir.item(def.item).kind,
            ItemKind::Routine(_)
        ) || defined_type(self.program, def).is_some()
    }

    /// What `res` names, through every `const` that only names it.
    pub(super) fn followed(&self, res: Res) -> Res {
        followed(self.program, res, |file, value| {
            let walked = self.out.exprs.get(&(file, value)).copied();
            walked.or_else(|| self.scopes.alias(file, value))
        })
    }

    pub(super) fn generics(
        &mut self,
        def_item: ItemId,
        generics: cyallo_hir::hir::List<GenericParam>,
        taken: &mut HashSet<Symbol>,
    ) {
        let def = DefId {
            file: self.file,
            item: def_item,
        };
        let params = self.hir.list(generics);
        // Every one first: one may be bounded by a later one.
        for param in params {
            if let GenericParamKind::Lifetime { lifetime, .. } = param.kind {
                self.declare_lifetime(lifetime);
            }
        }
        for (index, param) in params.iter().enumerate() {
            let GenericParamKind::Type { name, .. } = param.kind else {
                continue;
            };
            self.claim(name.name, name.span, taken);
            self.bind(
                name.name,
                Entry::Local(Local::GenericParam {
                    def,
                    index: to_index(index),
                }),
            );
        }
        for param in params {
            match param.kind {
                GenericParamKind::Type { bound, .. } => self.opt_ty(bound),
                GenericParamKind::Lifetime { outlives, .. } => {
                    for &lifetime in self.hir.list(outlives) {
                        self.use_lifetime(lifetime);
                    }
                }
            }
        }
    }

    pub(super) fn routine(&mut self, id: ItemId, routine: Routine) {
        let def = DefId {
            file: self.file,
            item: id,
        };
        self.push();
        // The names of all the parameters, which may not repeat.
        let mut taken = HashSet::new();
        let params = self.hir.list(routine.params);
        // A type-building `fn` declares these in its parentheses.
        for param in params {
            if let ParamKind::Lifetime(lifetime) = param.kind {
                self.declare_lifetime(lifetime);
            }
        }
        self.generics(id, routine.generics, &mut taken);
        let around = self.has_self;
        self.has_self = params
            .iter()
            .any(|p| matches!(p.kind, ParamKind::SelfShort(_) | ParamKind::SelfTyped(_)));
        for (index, param) in params.iter().enumerate() {
            match param.kind {
                ParamKind::Value { pat, ty } => {
                    self.ty(ty);
                    self.bind_param(pat, &mut taken);
                }
                ParamKind::Const { name, ty } => {
                    self.ty(ty);
                    self.claim(name.name, name.span, &mut taken);
                    self.bind(
                        name.name,
                        Entry::Local(Local::ConstParam {
                            def,
                            index: to_index(index),
                        }),
                    );
                }
                ParamKind::SelfShort(_) | ParamKind::Lifetime(_) => {}
                ParamKind::SelfTyped(ty) => self.ty(ty),
            }
        }
        self.opt_ty(routine.ret);
        if let Some(body) = routine.body {
            self.expr(body);
        }
        self.pop();
        self.has_self = around;
    }
}
