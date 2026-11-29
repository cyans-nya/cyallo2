//! Printing items, types and patterns, in the parser's format.

use super::{Printer, range_head};
use crate::hir::{
    BindingMode, BindingName, ConstArg, FieldPat, ItemId, ItemKind, Param, ParamKind, PatId,
    PatKind, PointerKind, RoutineKind, SelfMode, ShapeKind, TypeId, TypeKind, UseTree, UseTreeKind,
    Visibility,
};
use crate::lang::Desugaring;

impl Printer<'_> {
    // ---- Items ----

    /// `(#[attr] pub head ..)`.
    pub(super) fn item(&mut self, id: ItemId) {
        let hir = self.hir;
        let item = hir.item(id);
        self.out.push('(');
        for attr in hir.list(item.attrs) {
            self.out.push_str("#[");
            self.path(attr.path);
            if let Some(args) = attr.args {
                self.out.push('(');
                self.text(args);
                self.out.push(')');
            }
            self.out.push_str("] ");
        }
        if item.visibility == Visibility::Pub {
            self.out.push_str("pub ");
        }
        match item.kind {
            ItemKind::Error => self.out.push_str("error"),
            ItemKind::Const { name, ty, value } => {
                self.out.push_str("const ");
                self.symbol(name.name);
                if let Some(ty) = ty {
                    self.out.push_str(" : ");
                    self.ty(ty);
                }
                self.exprs(&[value]);
            }
            ItemKind::Routine(routine) => {
                self.out.push_str(routine_word(routine.kind));
                self.sep();
                self.symbol(routine.name.name);
                self.out.push_str(" (params");
                for &param in hir.list(routine.params) {
                    self.sep();
                    self.param(param);
                }
                self.out.push(')');
                if let Some(ret) = routine.ret {
                    self.out.push_str(" -> ");
                    self.ty(ret);
                }
                if let Some(body) = routine.body {
                    self.exprs(&[body]);
                }
            }
            ItemKind::Impl {
                trait_ref,
                self_ty,
                items,
            } => {
                self.out.push_str("impl ");
                if let Some(trait_ref) = trait_ref {
                    self.ty(trait_ref);
                    self.out.push_str(" for ");
                }
                self.ty(self_ty);
                self.items(hir.list(items));
            }
            ItemKind::Mod { name, items } => {
                self.out.push_str("mod ");
                self.symbol(name.name);
                if let Some(items) = items {
                    self.out.push_str(" {}");
                    self.items(hir.list(items));
                }
            }
            ItemKind::Use(tree) => {
                self.out.push_str("use ");
                self.use_tree(tree);
            }
        }
        self.close();
    }

    /// ` item item ..`.
    pub(super) fn items(&mut self, items: &[ItemId]) {
        for &item in items {
            self.sep();
            self.item(item);
        }
    }

    /// `(: pat T)`, `(const N T)`, `self`, `&self`, `&mut self` or
    /// `(self T)`.
    fn param(&mut self, param: Param) {
        match param.kind {
            ParamKind::Value { pat, ty } => {
                self.open(":", None);
                self.sep();
                self.pat(pat);
                self.sep();
                self.ty(ty);
                self.close();
            }
            ParamKind::Const { name, ty } => {
                self.open("const", None);
                self.sep();
                self.symbol(name.name);
                self.sep();
                self.ty(ty);
                self.close();
            }
            ParamKind::SelfShort(mode) => self.out.push_str(match mode {
                SelfMode::Value => "self",
                SelfMode::Ref => "&self",
                SelfMode::RefMut => "&mut self",
            }),
            ParamKind::SelfTyped(ty) => {
                self.open("self", None);
                self.sep();
                self.ty(ty);
                self.close();
            }
        }
    }

    /// `a::b`, `(as a::b c)`, `a::*`, `(a::{} b c)`.
    fn use_tree(&mut self, tree: UseTree) {
        match tree.kind {
            UseTreeKind::Error => self.out.push_str("(error)"),
            UseTreeKind::Simple { path, rename: None } => self.path(path),
            UseTreeKind::Simple {
                path,
                rename: Some(rename),
            } => {
                self.open("as", None);
                self.sep();
                self.path(path);
                self.sep();
                self.symbol(rename.name);
                self.close();
            }
            UseTreeKind::Glob { prefix } => {
                if let Some(prefix) = prefix {
                    self.path(prefix);
                    self.out.push_str("::");
                }
                self.out.push('*');
            }
            UseTreeKind::Group { prefix, trees } => {
                self.out.push('(');
                if let Some(prefix) = prefix {
                    self.path(prefix);
                    self.out.push_str("::");
                }
                self.out.push_str("{}");
                for &tree in self.hir.list(trees) {
                    self.sep();
                    self.use_tree(tree);
                }
                self.close();
            }
        }
    }

    // ---- Types ----

    pub(super) fn ty(&mut self, id: TypeId) {
        let hir = self.hir;
        match hir.ty(id).kind {
            TypeKind::Error => self.out.push_str("(error)"),
            TypeKind::Path { path, args: None } => self.path(path),
            TypeKind::Path {
                path,
                args: Some(args),
            } => {
                self.open("app", None);
                self.sep();
                self.path(path);
                for &arg in hir.list(args) {
                    self.sep();
                    match arg {
                        ConstArg::Type(ty) => self.ty(ty),
                        ConstArg::Expr(expr) => self.expr(expr),
                    }
                }
                self.close();
            }
            TypeKind::Paren(inner) => self.node_type("paren", &[inner]),
            TypeKind::Tuple(elems) => self.node_type("tuple", hir.list(elems)),
            TypeKind::Array { elem, len } => {
                self.node_type_open("array", &[elem]);
                self.exprs(&[len]);
                self.close();
            }
            TypeKind::Slice(elem) => self.node_type("slice", &[elem]),
            TypeKind::Ref { mutable, inner } => {
                self.node_type(if mutable { "&mut" } else { "&" }, &[inner]);
            }
            TypeKind::Pointer { kind, inner } => self.node_type(pointer_head(kind), &[inner]),
            TypeKind::Dyn(inner) => self.node_type("dyn", &[inner]),
            TypeKind::Shape { kind, fields, open } => {
                let head = match kind {
                    ShapeKind::Record => "record",
                    ShapeKind::Object => "object",
                    ShapeKind::Dynamic => "dynamic",
                };
                self.open(head, None);
                for field in hir.list(fields) {
                    self.sep();
                    self.out.push('(');
                    self.symbol(field.name.name);
                    if field.optional {
                        self.out.push('?');
                    }
                    self.sep();
                    self.ty(field.ty);
                    self.close();
                }
                if open {
                    self.out.push_str(" ..");
                }
                self.close();
            }
            TypeKind::Enum(variants) => {
                self.open("enum", None);
                for variant in hir.list(variants) {
                    self.sep();
                    match variant.payload {
                        Some(payload) => {
                            self.out.push('(');
                            self.symbol(variant.name.name);
                            self.sep();
                            self.ty(payload);
                            self.close();
                        }
                        None => self.symbol(variant.name.name),
                    }
                }
                self.close();
            }
            TypeKind::Trait(items) => {
                self.open("trait", None);
                self.items(hir.list(items));
                self.close();
            }
            TypeKind::Routine { kind, params, ret } => {
                self.open(routine_word(kind), None);
                self.sep();
                self.node_type("params", hir.list(params));
                if let Some(ret) = ret {
                    self.out.push_str(" -> ");
                    self.ty(ret);
                }
                self.close();
            }
        }
    }

    /// `(head a b ..)` with type children.
    fn node_type(&mut self, head: &str, children: &[TypeId]) {
        self.node_type_open(head, children);
        self.close();
    }

    /// `(head a b ..`, left open for more children.
    fn node_type_open(&mut self, head: &str, children: &[TypeId]) {
        self.open(head, None);
        for &child in children {
            self.sep();
            self.ty(child);
        }
    }

    // ---- Patterns ----

    pub(super) fn pat(&mut self, id: PatId) {
        let hir = self.hir;
        let pat = hir.pat(id);
        let mark = pat.desugaring;
        match pat.kind {
            PatKind::Error => self.node_pat("error", mark, &[]),
            PatKind::Wild => self.leaf("_", mark),
            PatKind::Rest => self.leaf("..", mark),
            PatKind::Binding { mode, name, sub } => {
                if let Some(sub) = sub {
                    self.open("@", mark);
                    self.sep();
                    self.binding(mode, name, None);
                    self.sep();
                    self.pat(sub);
                    self.close();
                } else {
                    self.binding(mode, name, mark);
                }
            }
            PatKind::Lit { .. } => {
                self.text(pat.span);
                self.mark(mark);
            }
            PatKind::Range { kind, start, end } => {
                self.open(range_head(kind), mark);
                self.opt_pat(start);
                self.opt_pat(end);
                self.close();
            }
            PatKind::Path(path) => {
                self.path_ref(path);
                self.mark(mark);
            }
            PatKind::Tuple(elems) => self.node_pat("tuple", mark, hir.list(elems)),
            PatKind::Paren(inner) => self.node_pat("paren", mark, &[inner]),
            PatKind::TupleStruct { path, elems } => {
                self.open("variant", mark);
                self.sep();
                self.path_ref(path);
                for &elem in hir.list(elems) {
                    self.sep();
                    self.pat(elem);
                }
                self.close();
            }
            PatKind::Struct { path, fields, rest } => {
                self.open("struct", mark);
                self.sep();
                self.path_ref(path);
                self.field_pats(hir.list(fields), rest);
                self.close();
            }
            PatKind::AnonStruct { fields, rest } => {
                self.open(".{}", mark);
                self.field_pats(hir.list(fields), rest);
                self.close();
            }
            PatKind::Or(alts) => self.node_pat("|", mark, hir.list(alts)),
        }
    }

    /// A leaf pattern and its marker.
    fn leaf(&mut self, text: &str, mark: Option<Desugaring>) {
        self.out.push_str(text);
        self.mark(mark);
    }

    /// `x`, `(mut x)`, `(ref x)` or `(ref-mut x)`, with `<_n>` for a
    /// generated binding.
    fn binding(&mut self, mode: BindingMode, name: BindingName, mark: Option<Desugaring>) {
        let head = match mode {
            BindingMode::Value => None,
            BindingMode::ValueMut => Some("mut"),
            BindingMode::Ref => Some("ref"),
            BindingMode::RefMut => Some("ref-mut"),
        };
        if let Some(head) = head {
            self.open(head, mark);
            self.sep();
        }
        match name {
            BindingName::Ident(ident) => self.symbol(ident.name),
            BindingName::Generated(local) => self.local(local),
        }
        match head {
            Some(_) => self.close(),
            None => self.mark(mark),
        }
    }

    /// ` child`, or ` ~` if absent.
    fn opt_pat(&mut self, id: Option<PatId>) {
        self.sep();
        match id {
            Some(id) => self.pat(id),
            None => self.out.push_str(super::ABSENT),
        }
    }

    /// `(head a b ..)` with pattern children.
    fn node_pat(&mut self, head: &str, mark: Option<Desugaring>, children: &[PatId]) {
        self.open(head, mark);
        for &child in children {
            self.sep();
            self.pat(child);
        }
        self.close();
    }

    /// ` f (g p) (ref h) ..`: a shorthand prints as its binding.
    fn field_pats(&mut self, fields: &[FieldPat], rest: bool) {
        for field in fields {
            self.sep();
            if field.shorthand {
                self.pat(field.pat);
            } else {
                self.out.push('(');
                self.symbol(field.name.name);
                self.sep();
                self.pat(field.pat);
                self.close();
            }
        }
        if rest {
            self.out.push_str(" ..");
        }
    }
}

/// `fn` or `proc`.
fn routine_word(kind: RoutineKind) -> &'static str {
    match kind {
        RoutineKind::Fn => "fn",
        RoutineKind::Proc => "proc",
    }
}

fn pointer_head(kind: PointerKind) -> &'static str {
    match kind {
        PointerKind::Gc => "gc",
        PointerKind::Rc => "rc",
        PointerKind::WeakGc => "weak-gc",
        PointerKind::WeakRc => "weak-rc",
        PointerKind::PinnedGc => "pinned-gc",
        PointerKind::IndirectGc => "indirect-gc",
    }
}
