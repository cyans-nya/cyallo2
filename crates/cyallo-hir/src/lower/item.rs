//! Items and the whole file, lowered one to one. Each item is lowered
//! behind a jump barrier, since no `break` leaves an item.

use cyallo_parser::ast::{self, ItemKind as A};

use super::{JumpScope, Lowerer};
use crate::hir::{
    Attribute, File, GenericParam, GenericParamKind, Item, ItemId, ItemKind, List, Param,
    ParamKind, Routine, UseTree, UseTreeKind,
};

impl Lowerer<'_> {
    /// Lowers a whole file.
    pub(crate) fn file(&mut self, file: ast::File) -> File {
        File {
            attrs: self.attributes(file.attrs),
            items: self.items(file.items),
            span: file.span,
        }
    }

    /// Lowers a list of items, in order.
    pub(crate) fn items(&mut self, list: ast::List<ast::ItemId>) -> List<ItemId> {
        self.lower_list(list, |l, id| l.item(id))
    }

    /// Lowers the item `id`.
    pub(crate) fn item(&mut self, id: ast::ItemId) -> ItemId {
        let outer_topics = std::mem::replace(&mut self.outer_topics, self.topics.len());
        let item = self.with_scope(JumpScope::Barrier, |l| l.item_inner(id));
        self.outer_topics = outer_topics;
        item
    }

    /// Lowers the item `id`, inside its barrier.
    fn item_inner(&mut self, id: ast::ItemId) -> ItemId {
        let item = *self.ast.item(id);
        let attrs = self.attributes(item.attrs);
        let kind = match item.kind {
            A::Error => ItemKind::Error,
            A::Const { name, ty, value } => ItemKind::Const {
                name,
                ty: self.opt_ty(ty),
                value: self.opt_expr(value),
            },
            A::Routine(routine) => ItemKind::Routine(self.routine(routine)),
            A::Impl {
                generics,
                trait_ref,
                self_ty,
                items,
            } => ItemKind::Impl {
                generics: self.generics(generics),
                trait_ref: self.opt_ty(trait_ref),
                self_ty: self.ty(self_ty),
                items: self.items(items),
            },
            A::Mod { name, items } => ItemKind::Mod {
                name,
                items: items.map(|items| self.items(items)),
            },
            A::Use(tree) => ItemKind::Use(self.use_tree(tree)),
        };
        self.hir.alloc_item(Item {
            kind,
            attrs,
            visibility: item.visibility,
            span: item.span,
        })
    }

    /// Lowers a routine's signature and body.
    fn routine(&mut self, routine: ast::Routine) -> Routine {
        let params = self.lower_list(routine.params, |l, param| Param {
            kind: match param.kind {
                ast::ParamKind::Value { pat, ty } => ParamKind::Value {
                    pat: l.pat(pat),
                    ty: l.ty(ty),
                },
                ast::ParamKind::Const { name, ty } => ParamKind::Const { name, ty: l.ty(ty) },
                ast::ParamKind::SelfShort(mode) => ParamKind::SelfShort(mode),
                ast::ParamKind::SelfTyped(ty) => ParamKind::SelfTyped(l.ty(ty)),
                ast::ParamKind::Lifetime(lifetime) => ParamKind::Lifetime(lifetime),
            },
            span: param.span,
        });
        Routine {
            kind: routine.kind,
            name: routine.name,
            generics: self.generics(routine.generics),
            params,
            ret: self.opt_ty(routine.ret),
            body: self.opt_expr(routine.body),
        }
    }

    /// Lowers generic parameters, unresolved.
    fn generics(&mut self, list: ast::List<ast::GenericParam>) -> List<GenericParam> {
        let ast = self.ast;

        self.lower_list(list, |l, param| GenericParam {
            kind: match param.kind {
                ast::GenericParamKind::Type { name, bound } => GenericParamKind::Type {
                    name,
                    bound: l.opt_ty(bound),
                },
                ast::GenericParamKind::Lifetime { lifetime, outlives } => {
                    GenericParamKind::Lifetime {
                        lifetime,
                        outlives: l.list(ast.list(outlives).iter().copied()),
                    }
                }
            },
            span: param.span,
        })
    }

    /// Lowers attributes, uninterpreted.
    fn attributes(&mut self, list: ast::List<ast::Attribute>) -> List<Attribute> {
        self.lower_list(list, |l, attr| Attribute {
            path: l.path(attr.path),
            args: attr.args,
            value: attr.value,
            span: attr.span,
        })
    }

    /// Lowers a use tree, unresolved.
    fn use_tree(&mut self, tree: ast::UseTree) -> UseTree {
        let kind = match tree.kind {
            ast::UseTreeKind::Error => UseTreeKind::Error,
            ast::UseTreeKind::Simple { path, rename } => UseTreeKind::Simple {
                path: self.path(path),
                rename,
            },
            ast::UseTreeKind::Glob { prefix } => UseTreeKind::Glob {
                prefix: self.opt_path(prefix),
            },
            ast::UseTreeKind::Group { prefix, trees } => {
                let prefix = self.opt_path(prefix);
                let trees = self.lower_list(trees, |l, tree| l.use_tree(tree));
                UseTreeKind::Group { prefix, trees }
            }
        };
        UseTree {
            kind,
            span: tree.span,
        }
    }
}
