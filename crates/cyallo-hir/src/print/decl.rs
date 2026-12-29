//! Printing items, types and patterns, in the parser's format.

use super::{Printer, range_head};
use crate::hir::{
    Attribute, BindingMode, BindingName, ConstArg, FieldPat, GenericParam, GenericParamKind,
    ItemId, ItemKind, List, Param, ParamKind, PatId, PatKind, Path, PointerKind, RoutineKind,
    SelfMode, ShapeKind, TypeId, TypeKind, UseTree, UseTreeKind, Visibility, WorldEntryKind,
};
use crate::lang::Desugaring;

impl Printer<'_> {
    // ---- Items ----

    /// `(#[attr] pub head ..)`.
    pub(super) fn item(&mut self, id: ItemId) {
        let hir = self.hir;
        let item = hir.item(id);
        self.out.push('(');
        for &attr in hir.list(item.attrs) {
            self.attribute(attr, false);
            self.sep();
        }
        match item.visibility {
            Visibility::Pub => self.out.push_str("pub "),
            Visibility::Priv => self.out.push_str("priv "),
            Visibility::Component => {}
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
                if let Some(value) = value {
                    self.exprs(&[value]);
                }
            }
            ItemKind::Routine(routine) => {
                self.out.push_str(routine_word(routine.kind));
                self.sep();
                self.symbol(routine.name.name);
                self.generics(routine.generics);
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
                generics,
                trait_ref,
                self_ty,
                items,
            } => {
                self.out.push_str("impl");
                self.generics(generics);
                self.sep();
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

    /// `#[path(args)]`, or `#![..]` for a file attribute.
    pub(super) fn attribute(&mut self, attr: Attribute, inner: bool) {
        self.out.push_str(if inner { "#![" } else { "#[" });
        self.path(attr.path);
        if let Some(args) = attr.args {
            self.out.push('(');
            self.text(args);
            self.out.push(')');
        }
        if let Some(value) = attr.value {
            self.out.push_str(" = ");
            self.text(value);
        }
        self.out.push(']');
    }

    /// ` (generics T (: U Bound))`, or nothing for an empty list.
    fn generics(&mut self, generics: List<GenericParam>) {
        let hir = self.hir;
        if generics.is_empty() {
            return;
        }
        self.out.push_str(" (generics");
        for param in hir.list(generics) {
            self.sep();
            match param.kind {
                GenericParamKind::Type {
                    name,
                    bound: Some(bound),
                } => {
                    self.out.push_str("(: ");
                    self.symbol(name.name);
                    self.sep();
                    self.ty(bound);
                    self.close();
                }
                GenericParamKind::Type { name, bound: None } => self.symbol(name.name),
                GenericParamKind::Lifetime { lifetime, outlives } => {
                    if outlives.is_empty() {
                        self.text(lifetime.span);
                    } else {
                        self.out.push_str("(: ");
                        self.text(lifetime.span);
                        for other in hir.list(outlives) {
                            self.sep();
                            self.text(other.span);
                        }
                        self.close();
                    }
                }
            }
        }
        self.close();
    }

    /// ` a b ..`: `const` arguments, each a type or a value.
    pub(super) fn const_args(&mut self, args: List<ConstArg>) {
        let hir = self.hir;
        for &arg in hir.list(args) {
            self.sep();
            match arg {
                ConstArg::Type(ty) => self.ty(ty),
                ConstArg::Expr(expr) => self.expr(expr),
                ConstArg::Lifetime(lifetime) => self.text(lifetime.span),
            }
        }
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
            ParamKind::Lifetime(lifetime) => self.text(lifetime.span),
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

    /// `a::B`, or `(app List i32)` for a call of a type-building routine.
    fn path_type(&mut self, path: Path, args: Option<List<ConstArg>>) {
        match args {
            None => self.path(path),
            Some(args) => {
                self.open("app", None);
                self.sep();
                self.path(path);
                self.const_args(args);
                self.close();
            }
        }
    }

    /// The markers a shape or enum gives up, as `(: !Plain !Send)`.
    fn gives_up(&mut self, markers: List<TypeId>) {
        if markers.is_empty() {
            return;
        }
        self.sep();
        self.out.push_str("(:");
        for &ty in self.hir.list(markers) {
            self.out.push_str(" !");
            self.ty(ty);
        }
        self.out.push(')');
    }

    pub(super) fn ty(&mut self, id: TypeId) {
        let hir = self.hir;
        match hir.ty(id).kind {
            TypeKind::Error => self.out.push_str("(error)"),
            TypeKind::Path {
                path,
                args,
                constraints,
            } if !constraints.is_empty() => {
                self.out.push_str("(assoc ");
                self.path_type(path, args);
                for c in self.hir.list(constraints) {
                    self.out.push_str(" (= ");
                    self.symbol(c.name.name);
                    self.sep();
                    self.ty(c.ty);
                    self.close();
                }
                self.close();
            }
            TypeKind::Path { path, args, .. } => self.path_type(path, args),
            TypeKind::Tuple(elems) => self.node_type("tuple", hir.list(elems)),
            TypeKind::Array { elem, len } => {
                self.node_type_open("array", &[elem]);
                self.exprs(&[len]);
                self.close();
            }
            TypeKind::Slice(elem) => self.node_type("slice", &[elem]),
            TypeKind::Ranged { base, start, end } => {
                self.node_type_open("in", &[base]);
                for end in [start, end] {
                    match end {
                        Some(end) => self.exprs(&[end]),
                        None => self.out.push_str(" ~"),
                    }
                }
                self.close();
            }
            TypeKind::Ref {
                lifetime,
                mutable,
                inner,
            } => {
                let head = if mutable { "&mut" } else { "&" };
                match lifetime {
                    None => self.node_type(head, &[inner]),
                    Some(lifetime) => {
                        self.open(head, None);
                        self.sep();
                        self.text(lifetime.span);
                        self.sep();
                        self.ty(inner);
                        self.close();
                    }
                }
            }
            TypeKind::Pointer { kind, inner } => self.node_type(pointer_head(kind), &[inner]),
            TypeKind::Dyn { traits, lifetime } => match lifetime {
                None => self.node_type("dyn", &[traits]),
                Some(lifetime) => {
                    self.open("dyn", None);
                    self.sep();
                    self.text(lifetime.span);
                    self.sep();
                    self.ty(traits);
                    self.close();
                }
            },
            TypeKind::Bounds(bounds) => self.node_type("+", hir.list(bounds)),
            TypeKind::Maybe(inner) => self.node_type("?", &[inner]),
            TypeKind::Qualified {
                self_ty,
                trait_ref,
                name,
            } => {
                self.node_type_open("qualified", &[self_ty, trait_ref]);
                self.sep();
                self.symbol(name.name);
                self.close();
            }
            TypeKind::World(entries) => {
                self.open("world", None);
                for entry in hir.list(entries) {
                    self.sep();
                    match entry.kind {
                        WorldEntryKind::Error => self.out.push_str("(error)"),
                        WorldEntryKind::Import {
                            path,
                            alias,
                            members,
                        } => {
                            self.out.push_str("(import ");
                            match alias {
                                Some(alias) => {
                                    self.out.push_str("(as ");
                                    self.path(path);
                                    self.sep();
                                    self.symbol(alias.name);
                                    self.close();
                                }
                                None => self.path(path),
                            }
                            if let Some(members) = members {
                                self.items(hir.list(members));
                            }
                            self.close();
                        }
                        WorldEntryKind::Export(item) => {
                            self.out.push_str("(export ");
                            self.item(item);
                            self.close();
                        }
                        WorldEntryKind::Include(path) => {
                            self.out.push_str("(include ");
                            self.path(path);
                            self.close();
                        }
                    }
                }
                self.close();
            }
            TypeKind::Shape {
                kind,
                gives_up,
                fields,
                open,
                non_exhaustive,
            } => {
                let head = match kind {
                    ShapeKind::Record => "record",
                    ShapeKind::Object => "object",
                    ShapeKind::Dynamic => "dynamic",
                };
                self.open(head, None);
                self.gives_up(gives_up);
                for field in hir.list(fields) {
                    self.sep();
                    self.out.push('(');
                    if field.visibility == Visibility::Priv {
                        self.out.push_str("priv ");
                    }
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
                if non_exhaustive {
                    self.out.push_str(" _");
                }
                self.close();
            }
            TypeKind::Enum {
                gives_up,
                variants,
                non_exhaustive,
            } => {
                self.open("enum", None);
                self.gives_up(gives_up);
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
                if non_exhaustive {
                    self.out.push_str(" _");
                }
                self.close();
            }
            TypeKind::Trait { supertraits, items } => {
                self.open("trait", None);
                if !supertraits.is_empty() {
                    self.sep();
                    self.out.push_str("(: ");
                    for (i, &ty) in hir.list(supertraits).iter().enumerate() {
                        if i > 0 {
                            self.sep();
                        }
                        self.ty(ty);
                    }
                    self.out.push(')');
                }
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
        RoutineKind::UnsafeProc => "unsafe proc",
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
        PointerKind::FrozenGc => "frozen-gc",
        PointerKind::GcRef => "gc-ref",
        PointerKind::FrozenGcRef => "frozen-gc-ref",
    }
}
