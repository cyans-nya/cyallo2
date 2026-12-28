//! Printing types, generics and patterns.

use super::{
    ABSENT, BindingMode, ConstArg, FieldPat, List, PatId, PatKind, Path, Printer, RoutineKind,
    ShapeKind, Symbol, TypeId, TypeKind, Visibility, WorldEntryKind, pointer_head, range_head,
};

impl<'a> Printer<'a> {
    /// `a::B`, or `(app List i32)` for a call of a type-building routine.
    pub(super) fn path_type(&mut self, path: Path, args: Option<List<ConstArg>>) {
        match args {
            None => self.path(path),
            Some(args) => {
                self.open("app ");
                self.path(path);
                self.const_args(args);
                self.close();
            }
        }
    }

    /// The markers a shape or enum gives up, as `(: !Plain !Send)`.
    pub(super) fn gives_up(&mut self, markers: List<TypeId>) {
        if markers.is_empty() {
            return;
        }
        self.sep();
        self.out.push_str("(:");
        for &ty in self.ast.list(markers) {
            self.out.push_str(" !");
            self.ty(ty);
        }
        self.out.push(')');
    }

    pub(super) fn ty(&mut self, id: TypeId) {
        let ast = self.ast;
        match ast.ty(id).kind {
            TypeKind::Error => self.out.push_str("(error)"),
            TypeKind::Path {
                path,
                args,
                constraints,
            } if !constraints.is_empty() => {
                self.out.push_str("(assoc ");
                self.path_type(path, args);
                for c in self.ast.list(constraints) {
                    self.out.push_str(" (= ");
                    self.symbol(c.name.name);
                    self.sep();
                    self.ty(c.ty);
                    self.close();
                }
                self.close();
            }
            TypeKind::Path { path, args, .. } => self.path_type(path, args),
            TypeKind::Paren(inner) => self.node_type("paren", &[inner]),
            TypeKind::Tuple(elems) => self.node_type("tuple", ast.list(elems)),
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
                        self.open(head);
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
                    self.open("dyn");
                    self.sep();
                    self.text(lifetime.span);
                    self.sep();
                    self.ty(traits);
                    self.close();
                }
            },
            TypeKind::Bounds(bounds) => self.node_type("+", ast.list(bounds)),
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
                self.open("world");
                for entry in ast.list(entries) {
                    self.sep();
                    match entry.kind {
                        WorldEntryKind::Error => self.out.push_str("(error)"),
                        WorldEntryKind::Import {
                            path,
                            alias,
                            members,
                        } => {
                            self.open("import ");
                            match alias {
                                Some(alias) => {
                                    self.open("as ");
                                    self.path(path);
                                    self.sep();
                                    self.symbol(alias.name);
                                    self.close();
                                }
                                None => self.path(path),
                            }
                            if let Some(members) = members {
                                self.items(ast.list(members));
                            }
                            self.close();
                        }
                        WorldEntryKind::Export(item) => {
                            self.open("export ");
                            self.item(item);
                            self.close();
                        }
                        WorldEntryKind::Include(path) => {
                            self.open("include ");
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
                self.open(match kind {
                    ShapeKind::Record => "record",
                    ShapeKind::Object => "object",
                    ShapeKind::Dynamic => "dynamic",
                });
                self.gives_up(gives_up);
                for field in ast.list(fields) {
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
                self.open("enum");
                self.gives_up(gives_up);
                for variant in ast.list(variants) {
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
                self.open("trait");
                if !supertraits.is_empty() {
                    self.sep();
                    self.out.push_str("(: ");
                    for (i, &ty) in ast.list(supertraits).iter().enumerate() {
                        if i > 0 {
                            self.sep();
                        }
                        self.ty(ty);
                    }
                    self.out.push(')');
                }
                self.items(ast.list(items));
                self.close();
            }
            TypeKind::Routine { kind, params, ret } => {
                self.open(match kind {
                    RoutineKind::Fn => "fn ",
                    RoutineKind::Proc => "proc ",
                    RoutineKind::UnsafeProc => "unsafe proc ",
                });
                self.node_type("params", ast.list(params));
                if let Some(ret) = ret {
                    self.out.push_str(" -> ");
                    self.ty(ret);
                }
                self.close();
            }
        }
    }

    /// `(head a b ..)` with type children.
    pub(super) fn node_type(&mut self, head: &str, children: &[TypeId]) {
        self.node_type_open(head, children);
        self.close();
    }

    /// `(head a b ..`, left open for more children.
    pub(super) fn node_type_open(&mut self, head: &str, children: &[TypeId]) {
        self.open(head);
        for &child in children {
            self.sep();
            self.ty(child);
        }
    }

    // ---- Patterns ----

    pub(super) fn pat(&mut self, id: PatId) {
        let ast = self.ast;
        let pat = ast.pat(id);
        match pat.kind {
            PatKind::Error => self.out.push_str("(error)"),
            PatKind::Wild => self.out.push('_'),
            PatKind::Rest => self.out.push_str(".."),
            PatKind::Binding { mode, name, sub } => {
                if let Some(sub) = sub {
                    self.open("@ ");
                    self.binding(mode, name.name);
                    self.sep();
                    self.pat(sub);
                    self.close();
                } else {
                    self.binding(mode, name.name);
                }
            }
            PatKind::Lit { .. } => self.text(pat.span),
            PatKind::Range { kind, start, end } => {
                self.open(range_head(kind));
                self.opt_pat(start);
                self.opt_pat(end);
                self.close();
            }
            PatKind::Path(path) => self.path(path),
            PatKind::Tuple(elems) => self.node_pat("tuple", ast.list(elems)),
            PatKind::Paren(inner) => self.node_pat("paren", &[inner]),
            PatKind::TupleStruct { path, elems } => {
                self.open("variant ");
                self.path(path);
                for &elem in ast.list(elems) {
                    self.sep();
                    self.pat(elem);
                }
                self.close();
            }
            PatKind::Struct { path, fields, rest } => {
                self.open("struct ");
                self.path(path);
                self.field_pats(ast.list(fields), rest);
                self.close();
            }
            PatKind::AnonStruct { fields, rest } => {
                self.open(".{}");
                self.field_pats(ast.list(fields), rest);
                self.close();
            }
            PatKind::Or(alts) => self.node_pat("|", ast.list(alts)),
        }
    }

    /// `x`, `(mut x)`, `(ref x)` or `(ref-mut x)`.
    pub(super) fn binding(&mut self, mode: BindingMode, name: Symbol) {
        let head = match mode {
            BindingMode::Value => None,
            BindingMode::ValueMut => Some("mut "),
            BindingMode::Ref => Some("ref "),
            BindingMode::RefMut => Some("ref-mut "),
        };
        if let Some(head) = head {
            self.open(head);
        }
        self.symbol(name);
        if head.is_some() {
            self.close();
        }
    }

    /// ` child`, or ` ~` if absent.
    pub(super) fn opt_pat(&mut self, id: Option<PatId>) {
        self.sep();
        match id {
            Some(id) => self.pat(id),
            None => self.out.push_str(ABSENT),
        }
    }

    /// `(head a b ..)` with pattern children.
    pub(super) fn node_pat(&mut self, head: &str, children: &[PatId]) {
        self.open(head);
        for &child in children {
            self.sep();
            self.pat(child);
        }
        self.close();
    }

    /// ` f (g p) (ref h) ..`: a shorthand prints as its binding.
    pub(super) fn field_pats(&mut self, fields: &[FieldPat], rest: bool) {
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
