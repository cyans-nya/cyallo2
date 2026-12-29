//! Converts the parser's typed AST into a generic tree for the viewer.
//!
//! Each node becomes a type name, a span, scalar properties, and named
//! children, so the page needs no code per node kind. The parser crate is
//! not changed: this walks its public AST, as its S-expression printer does.

use cyallo_lexer::{Interner, Span, Symbol};
use cyallo_parser::ast::{
    Ast, Attribute, BinaryTerm, Capture, CaptureTarget, Closure, ConstArg, ExprId, ExprKind,
    FieldInit, FieldPat, File, GenericParam, GenericParamKind, IfArm, ItemId, ItemKind, Label,
    List, LiteralRest, MatchArm, Param, ParamKind, PatId, PatKind, Path, SegmentName, ShapeField,
    StmtId, StmtKind, TypeId, TypeKind, UseTree, UseTreeKind, Variant, Visibility, WorldEntry,
    WorldEntryKind,
};

use crate::json::Json;

/// A scalar property value.
pub enum Prop {
    Str(String),
    Num(u64),
    Bool(bool),
}

/// One node of the generic tree.
pub struct Node {
    ty: &'static str,
    span: Span,
    props: Vec<(&'static str, Prop)>,
    children: Vec<(String, Node)>,
}

impl Node {
    pub(crate) fn new(ty: &'static str, span: Span) -> Self {
        Self {
            ty,
            span,
            props: Vec::new(),
            children: Vec::new(),
        }
    }

    pub(crate) fn prop(mut self, key: &'static str, value: Prop) -> Self {
        self.props.push((key, value));
        self
    }

    pub(crate) fn str(self, key: &'static str, value: impl Into<String>) -> Self {
        self.prop(key, Prop::Str(value.into()))
    }

    /// A property whose value is a variant name, from its `Debug` output.
    pub(crate) fn debug(self, key: &'static str, value: impl std::fmt::Debug) -> Self {
        self.str(key, format!("{value:?}"))
    }

    pub(crate) fn child(mut self, field: impl Into<String>, node: Node) -> Self {
        self.children.push((field.into(), node));
        self
    }

    pub(crate) fn opt_child(self, field: &str, node: Option<Node>) -> Self {
        match node {
            Some(node) => self.child(field, node),
            None => self,
        }
    }

    /// Adds each node as `field[0]`, `field[1]`, ...
    pub(crate) fn children(mut self, field: &str, nodes: impl IntoIterator<Item = Node>) -> Self {
        for (i, node) in nodes.into_iter().enumerate() {
            self.children.push((format!("{field}[{i}]"), node));
        }
        self
    }

    /// Writes the node as JSON (see `playground/README.md`).
    pub fn write(&self, j: &mut Json) {
        j.begin_object();
        j.field_str("type", self.ty);
        j.field_num("start", u64::from(self.span.start));
        j.field_num("end", u64::from(self.span.end));
        j.key("props");
        j.begin_object();
        for (key, value) in &self.props {
            j.key(key);
            match value {
                Prop::Str(s) => j.string(s),
                Prop::Num(n) => j.number(*n),
                Prop::Bool(b) => j.bool(*b),
            }
        }
        j.end_object();
        j.key("children");
        j.begin_array();
        for (field, node) in &self.children {
            j.begin_object();
            j.field_str("field", field);
            j.key("node");
            node.write(j);
            j.end_object();
        }
        j.end_array();
        j.end_object();
    }
}

/// Walks one [`Ast`].
pub struct Converter<'a> {
    ast: &'a Ast,
    interner: &'a Interner,
    source: &'a [u8],
}

impl<'a> Converter<'a> {
    pub fn new(ast: &'a Ast, interner: &'a Interner, source: &'a [u8]) -> Self {
        Self {
            ast,
            interner,
            source,
        }
    }

    fn name(&self, symbol: Symbol) -> String {
        self.interner
            .resolve(symbol)
            .map_or_else(|| format!("#{}", symbol.0), |s| s.to_string())
    }

    fn text(&self, span: Span) -> String {
        let (start, end) = (span.start as usize, span.end as usize);
        self.source
            .get(start..end)
            .map(|b| String::from_utf8_lossy(b).into_owned())
            .unwrap_or_default()
    }

    fn path(&self, path: &Path) -> String {
        self.ast
            .list(path.segments)
            .iter()
            .map(|s| match s.name {
                SegmentName::Ident(sym) => self.name(sym),
                SegmentName::Crate => "crate".to_owned(),
                SegmentName::Super => "super".to_owned(),
                SegmentName::SelfValue => "self".to_owned(),
                SegmentName::SelfType => "Self".to_owned(),
            })
            .collect::<Vec<_>>()
            .join("::")
    }

    fn label(&self, node: Node, label: Option<Label>) -> Node {
        match label {
            Some(l) => node.str("label", self.text(l.span)),
            None => node,
        }
    }

    fn exprs(&self, ids: &[ExprId]) -> Vec<Node> {
        ids.iter().map(|&id| self.expr(id)).collect()
    }

    fn field_inits(&self, fields: &[FieldInit]) -> Vec<Node> {
        fields
            .iter()
            .map(|f| {
                Node::new("FieldInit", f.span)
                    .str("name", self.name(f.name.name))
                    .prop("shorthand", Prop::Bool(f.value.is_none()))
                    .opt_child("value", f.value.map(|v| self.expr(v)))
            })
            .collect()
    }

    fn rest(&self, rest: Option<LiteralRest>) -> Option<Node> {
        rest.map(|r| Node::new("Rest", r.span).opt_child("base", r.base.map(|b| self.expr(b))))
    }

    /// Converts the expression `id` and everything under it.
    pub fn expr(&self, id: ExprId) -> Node {
        let e = self.ast.expr(id);
        let n = |ty| Node::new(ty, e.span);
        match e.kind {
            ExprKind::Error => n("Error"),
            ExprKind::Lit(kind) => n("Literal")
                .debug("kind", kind)
                .str("value", self.text(e.span)),
            ExprKind::Path(path) => n("Path").str("path", self.path(&path)),
            ExprKind::Underscore => n("Underscore"),
            ExprKind::Paren(inner) => n("Paren").child("inner", self.expr(inner)),
            ExprKind::Tuple(elems) => {
                n("Tuple").children("elems", self.exprs(self.ast.list(elems)))
            }
            ExprKind::Array(elems) => {
                n("Array").children("elems", self.exprs(self.ast.list(elems)))
            }
            ExprKind::Repeat { value, count } => n("Repeat")
                .child("value", self.expr(value))
                .child("count", self.expr(count)),
            ExprKind::AnonLiteral { fields, rest } => n("AnonLiteral")
                .children("fields", self.field_inits(self.ast.list(fields)))
                .opt_child("rest", self.rest(rest)),
            ExprKind::TypedLiteral { path, fields, rest } => n("TypedLiteral")
                .str("path", self.path(&path))
                .children("fields", self.field_inits(self.ast.list(fields)))
                .opt_child("rest", self.rest(rest)),
            ExprKind::Unary { op, operand } => n("Unary")
                .debug("op", op)
                .child("operand", self.expr(operand)),
            ExprKind::Alloc { kind, value } => n("Alloc")
                .debug("kind", kind)
                .child("value", self.expr(value)),
            ExprKind::GcRef { frozen, place } => n("GcRef")
                .debug("frozen", frozen)
                .child("place", self.expr(place)),
            ExprKind::Delete(place) => n("Delete").child("place", self.expr(place)),
            ExprKind::Binary { first, rest } => {
                n("Binary").child("first", self.expr(first)).children(
                    "rest",
                    self.ast.list(rest).iter().map(|t| self.binary_term(t)),
                )
            }
            ExprKind::Assign { op, place, value } => n("Assign")
                .debug("op", op)
                .child("place", self.expr(place))
                .child("value", self.expr(value)),
            ExprKind::Cast { kind, value, ty } => n("Cast")
                .debug("kind", kind)
                .child("value", self.expr(value))
                .child("ty", self.ty(ty)),
            ExprKind::Try(inner) => n("Try").child("inner", self.expr(inner)),
            ExprKind::Pipe { first, stages } => {
                n("Pipe").child("first", self.expr(first)).children(
                    "stages",
                    self.ast.list(stages).iter().map(|s| {
                        Node::new("PipeStage", s.span)
                            .debug("bare", s.bare)
                            .child("rhs", self.expr(s.rhs))
                    }),
                )
            }
            ExprKind::Topic => n("Topic"),
            ExprKind::Call { callee, args } => n("Call")
                .child("callee", self.expr(callee))
                .children("args", self.exprs(self.ast.list(args))),
            ExprKind::MethodCall {
                receiver,
                method,
                generics,
                args,
            } => n("MethodCall")
                .str("method", self.name(method.name))
                .child("receiver", self.expr(receiver))
                .children(
                    "generics",
                    generics.map_or_else(Vec::new, |g| self.const_args(g)),
                )
                .children("args", self.exprs(self.ast.list(args))),
            ExprKind::Instantiate { target, args } => n("Instantiate")
                .child("target", self.expr(target))
                .children("args", self.const_args(args)),
            ExprKind::ListInit {
                target,
                elements,
                count,
            } => n("ListInit")
                .child("target", self.expr(target))
                .children("elements", self.exprs(self.ast.list(elements)))
                .opt_child("count", count.map(|c| self.expr(c))),
            ExprKind::ObjectInit {
                target,
                fields,
                rest,
            } => n("ObjectInit")
                .child("target", self.expr(target))
                .children("fields", self.field_inits(self.ast.list(fields)))
                .opt_child("rest", self.rest(rest)),
            ExprKind::Specialize { base, args } => n("Specialize")
                .child("base", self.expr(base))
                .children("args", self.const_args(args)),
            ExprKind::Field { base, name } => n("Field")
                .str("name", self.name(name.name))
                .child("base", self.expr(base)),
            ExprKind::TupleIndex { base, index, .. } => n("TupleIndex")
                .prop("index", Prop::Num(u64::from(index)))
                .child("base", self.expr(base)),
            ExprKind::Index { base, index } => n("Index")
                .child("base", self.expr(base))
                .child("index", self.expr(index)),
            ExprKind::Range { kind, start, end } => n("Range")
                .debug("kind", kind)
                .opt_child("start", start.map(|s| self.expr(s)))
                .opt_child("end", end.map(|s| self.expr(s))),
            ExprKind::Closure(closure) => self.closure(n("Closure"), &closure),
            ExprKind::If { arms, otherwise } => n("If")
                .children("arms", self.ast.list(arms).iter().map(|a| self.if_arm(a)))
                .opt_child("else", otherwise.map(|o| self.expr(o))),
            ExprKind::Let { pat, scrutinee } => n("Let")
                .child("pat", self.pat(pat))
                .child("scrutinee", self.expr(scrutinee)),
            ExprKind::Match { scrutinee, arms } => n("Match")
                .child("scrutinee", self.expr(scrutinee))
                .children("arms", self.ast.list(arms).iter().map(|a| self.arm(a))),
            ExprKind::Block {
                label,
                safety,
                stmts,
                tail,
            } => self
                .label(n("Block"), label)
                .debug("safety", safety)
                .children("stmts", self.ast.list(stmts).iter().map(|&s| self.stmt(s)))
                .opt_child("tail", tail.map(|t| self.expr(t))),
            ExprKind::Loop { label, body } => {
                self.label(n("Loop"), label).child("body", self.expr(body))
            }
            ExprKind::While { label, cond, body } => self
                .label(n("While"), label)
                .child("cond", self.expr(cond))
                .child("body", self.expr(body)),
            ExprKind::For {
                label,
                pat,
                iter,
                body,
            } => self
                .label(n("For"), label)
                .child("pat", self.pat(pat))
                .child("iter", self.expr(iter))
                .child("body", self.expr(body)),
            ExprKind::Break { label, value } => self
                .label(n("Break"), label)
                .opt_child("value", value.map(|v| self.expr(v))),
            ExprKind::Continue { label } => self.label(n("Continue"), label),
            ExprKind::Return(value) => n("Return").opt_child("value", value.map(|v| self.expr(v))),
            ExprKind::Type(ty) => n("TypeExpr").child("ty", self.ty(ty)),
        }
    }

    /// Converts the statement `id` and everything under it.
    pub fn stmt(&self, id: StmtId) -> Node {
        let st = self.ast.stmt(id);
        let n = |ty| Node::new(ty, st.span);
        match st.kind {
            StmtKind::Error => n("Error"),
            StmtKind::Empty => n("EmptyStmt"),
            StmtKind::Let {
                pat,
                ty,
                init,
                otherwise,
            } => n("LetStmt")
                .child("pat", self.pat(pat))
                .opt_child("ty", ty.map(|t| self.ty(t)))
                .opt_child("init", init.map(|e| self.expr(e)))
                .opt_child("else", otherwise.map(|e| self.expr(e))),
            StmtKind::Item(item) => n("ItemStmt").child("item", self.item(item)),
            StmtKind::Expr { expr, semi } => n("ExprStmt")
                .prop("semi", Prop::Bool(semi))
                .child("expr", self.expr(expr)),
        }
    }

    /// Converts a whole file.
    pub fn file(&self, file: &File) -> Node {
        Node::new("File", file.span)
            .children(
                "attrs",
                self.ast.list(file.attrs).iter().map(|a| self.attribute(a)),
            )
            .children("items", self.items(self.ast.list(file.items)))
    }

    fn items(&self, ids: &[ItemId]) -> Vec<Node> {
        ids.iter().map(|&id| self.item(id)).collect()
    }

    fn const_args(&self, list: List<ConstArg>) -> Vec<Node> {
        self.ast
            .list(list)
            .iter()
            .map(|a| match *a {
                ConstArg::Type(ty) => self.ty(ty),
                ConstArg::Expr(e) => self.expr(e),
                ConstArg::Lifetime(l) => {
                    Node::new("Lifetime", l.span).str("name", self.text(l.span))
                }
            })
            .collect()
    }

    fn generics(&self, list: List<GenericParam>) -> Vec<Node> {
        self.ast
            .list(list)
            .iter()
            .map(|g| match g.kind {
                GenericParamKind::Type { name, bound } => Node::new("GenericParam", g.span)
                    .str("name", self.name(name.name))
                    .opt_child("bound", bound.map(|b| self.ty(b))),
                GenericParamKind::Lifetime { lifetime, outlives } => {
                    Node::new("LifetimeParam", g.span)
                        .str("name", self.text(lifetime.span))
                        .str(
                            "outlives",
                            self.ast
                                .list(outlives)
                                .iter()
                                .map(|l| self.text(l.span))
                                .collect::<Vec<_>>()
                                .join(" + "),
                        )
                }
            })
            .collect()
    }

    fn world_entry(&self, e: &WorldEntry) -> Node {
        let n = |ty| Node::new(ty, e.span);
        match e.kind {
            WorldEntryKind::Error => n("Error"),
            WorldEntryKind::Import {
                path,
                alias,
                members,
            } => {
                let node = n("Import").str("path", self.path(&path));
                let node = match alias {
                    Some(a) => node.str("alias", self.name(a.name)),
                    None => node,
                };
                match members {
                    Some(list) => node.children("members", self.items(self.ast.list(list))),
                    None => node,
                }
            }
            WorldEntryKind::Export(item) => n("Export").child("item", self.item(item)),
            WorldEntryKind::Include(path) => n("Include").str("path", self.path(&path)),
        }
    }

    fn variant(&self, v: &Variant) -> Node {
        Node::new("Variant", v.span)
            .str("name", self.name(v.name.name))
            .opt_child("payload", v.payload.map(|t| self.ty(t)))
    }

    fn attribute(&self, a: &Attribute) -> Node {
        let node = Node::new("Attribute", a.span).str("path", self.path(&a.path));
        let node = match a.args {
            Some(span) => node.str("args", self.text(span)),
            None => node,
        };
        match a.value {
            Some(span) => node.str("value", self.text(span)),
            None => node,
        }
    }

    /// Converts the item `id` and everything under it.
    pub fn item(&self, id: ItemId) -> Node {
        let it = self.ast.item(id);
        let n = |ty| {
            let node = Node::new(ty, it.span);
            let node = match it.visibility {
                Visibility::Pub => node.prop("pub", Prop::Bool(true)),
                Visibility::Priv => node.prop("priv", Prop::Bool(true)),
                Visibility::Component => node,
            };
            node.children(
                "attrs",
                self.ast.list(it.attrs).iter().map(|a| self.attribute(a)),
            )
        };
        match it.kind {
            ItemKind::Error => n("Error"),
            ItemKind::Const { name, ty, value } => n("ConstItem")
                .str("name", self.name(name.name))
                .opt_child("ty", ty.map(|t| self.ty(t)))
                .opt_child("value", value.map(|v| self.expr(v))),
            ItemKind::Routine(r) => n("RoutineItem")
                .debug("kind", r.kind)
                .str("name", self.name(r.name.name))
                .children("generics", self.generics(r.generics))
                .children(
                    "params",
                    self.ast.list(r.params).iter().map(|p| self.param(p)),
                )
                .opt_child("ret", r.ret.map(|t| self.ty(t)))
                .opt_child("body", r.body.map(|b| self.expr(b))),
            ItemKind::Impl {
                generics,
                trait_ref,
                self_ty,
                items,
            } => n("ImplItem")
                .children("generics", self.generics(generics))
                .opt_child("trait", trait_ref.map(|t| self.ty(t)))
                .child("self_ty", self.ty(self_ty))
                .children("items", self.items(self.ast.list(items))),
            ItemKind::Mod { name, items } => {
                let node = n("ModItem").str("name", self.name(name.name));
                match items {
                    Some(list) => node
                        .prop("inline", Prop::Bool(true))
                        .children("items", self.items(self.ast.list(list))),
                    None => node.prop("inline", Prop::Bool(false)),
                }
            }
            ItemKind::Use(tree) => n("UseItem").child("tree", self.use_tree(&tree)),
        }
    }

    fn param(&self, p: &Param) -> Node {
        let n = |ty| Node::new(ty, p.span);
        match p.kind {
            ParamKind::Value { pat, ty } => n("Param")
                .child("pat", self.pat(pat))
                .child("ty", self.ty(ty)),
            ParamKind::Const { name, ty } => n("ConstParam")
                .str("name", self.name(name.name))
                .child("ty", self.ty(ty)),
            ParamKind::SelfShort(mode) => n("SelfParam").debug("mode", mode),
            ParamKind::SelfTyped(ty) => n("SelfParam").child("ty", self.ty(ty)),
            ParamKind::Lifetime(l) => n("LifetimeParam").str("name", self.text(l.span)),
        }
    }

    fn use_tree(&self, t: &UseTree) -> Node {
        let n = |ty| Node::new(ty, t.span);
        match t.kind {
            UseTreeKind::Error => n("Error"),
            UseTreeKind::Simple { path, rename } => {
                let node = n("UsePath").str("path", self.path(&path));
                match rename {
                    Some(r) => node.str("rename", self.name(r.name)),
                    None => node,
                }
            }
            UseTreeKind::Glob { prefix } => match prefix {
                Some(p) => n("UseGlob").str("prefix", self.path(&p)),
                None => n("UseGlob"),
            },
            UseTreeKind::Group { prefix, trees } => {
                let node = match prefix {
                    Some(p) => n("UseGroup").str("prefix", self.path(&p)),
                    None => n("UseGroup"),
                };
                node.children(
                    "trees",
                    self.ast.list(trees).iter().map(|t| self.use_tree(t)),
                )
            }
        }
    }

    fn closure(&self, node: Node, c: &Closure) -> Node {
        let node = node.debug("kind", c.kind);
        let node = match c.captures {
            Some(list) => node.prop("captureList", Prop::Bool(true)).children(
                "captures",
                self.ast.list(list).iter().map(|k| self.capture(k)),
            ),
            None => node,
        };
        node.children(
            "params",
            self.ast.list(c.params).iter().map(|p| {
                Node::new("Param", p.span)
                    .child("pat", self.pat(p.pat))
                    .opt_child("ty", p.ty.map(|t| self.ty(t)))
            }),
        )
        .opt_child("ret", c.ret.map(|t| self.ty(t)))
        .child("body", self.expr(c.body))
    }

    fn capture(&self, c: &Capture) -> Node {
        let target = match c.target {
            CaptureTarget::Ident(sym) => self.name(sym),
            CaptureTarget::SelfValue => "self".to_owned(),
        };
        Node::new("Capture", c.span)
            .debug("mode", c.mode)
            .str("target", target)
    }

    fn binary_term(&self, t: &BinaryTerm) -> Node {
        Node::new("BinaryTerm", t.span)
            .debug("op", t.op)
            .child("operand", self.expr(t.operand))
    }

    fn if_arm(&self, a: &IfArm) -> Node {
        Node::new("IfArm", a.span)
            .child("cond", self.expr(a.cond))
            .child("then", self.expr(a.then))
    }

    fn arm(&self, a: &MatchArm) -> Node {
        Node::new("Arm", a.span)
            .child("pat", self.pat(a.pat))
            .opt_child("guard", a.guard.map(|g| self.expr(g)))
            .child("body", self.expr(a.body))
    }

    fn types(&self, ids: &[TypeId]) -> Vec<Node> {
        ids.iter().map(|&id| self.ty(id)).collect()
    }

    fn shape_field(&self, f: &ShapeField) -> Node {
        Node::new("ShapeField", f.span)
            .str("name", self.name(f.name.name))
            .prop("priv", Prop::Bool(f.visibility == Visibility::Priv))
            .prop("optional", Prop::Bool(f.optional))
            .child("ty", self.ty(f.ty))
    }

    /// Converts the type `id` and everything under it.
    pub fn ty(&self, id: TypeId) -> Node {
        let t = self.ast.ty(id);
        let n = |ty| Node::new(ty, t.span);
        match t.kind {
            TypeKind::Error => n("Error"),
            TypeKind::Path {
                path,
                args,
                constraints,
            } => {
                let node = n("PathType").str("path", self.path(&path));
                let node = match args {
                    Some(list) => node.children("args", self.const_args(list)),
                    None => node,
                };
                node.children(
                    "constraints",
                    self.ast.list(constraints).iter().map(|c| {
                        Node::new("AssocConstraint", c.span)
                            .str("name", self.name(c.name.name))
                            .child("ty", self.ty(c.ty))
                    }),
                )
            }
            TypeKind::Qualified {
                self_ty,
                trait_ref,
                name,
            } => n("QualifiedType")
                .str("name", self.name(name.name))
                .child("self_ty", self.ty(self_ty))
                .child("trait", self.ty(trait_ref)),
            TypeKind::Paren(inner) => n("ParenType").child("inner", self.ty(inner)),
            TypeKind::Tuple(elems) => {
                n("TupleType").children("elems", self.types(self.ast.list(elems)))
            }
            TypeKind::Array { elem, len } => n("ArrayType")
                .child("elem", self.ty(elem))
                .child("len", self.expr(len)),
            TypeKind::Slice(elem) => n("SliceType").child("elem", self.ty(elem)),
            TypeKind::Ranged { base, start, end } => n("RangedType")
                .child("base", self.ty(base))
                .opt_child("start", start.map(|e| self.expr(e)))
                .opt_child("end", end.map(|e| self.expr(e))),
            TypeKind::Ref {
                lifetime,
                mutable,
                inner,
            } => match lifetime {
                Some(l) => n("RefType").str("lifetime", self.text(l.span)),
                None => n("RefType"),
            }
            .prop("mutable", Prop::Bool(mutable))
            .child("inner", self.ty(inner)),
            TypeKind::Pointer { kind, inner } => n("PointerType")
                .debug("kind", kind)
                .child("inner", self.ty(inner)),
            TypeKind::Dyn { traits, lifetime } => match lifetime {
                Some(l) => n("DynType").str("lifetime", self.text(l.span)),
                None => n("DynType"),
            }
            .child("traits", self.ty(traits)),
            TypeKind::Maybe(inner) => n("MaybeBound").child("bound", self.ty(inner)),
            TypeKind::Bounds(bounds) => {
                n("Bounds").children("bounds", self.types(self.ast.list(bounds)))
            }
            TypeKind::World(entries) => n("WorldType").children(
                "entries",
                self.ast.list(entries).iter().map(|e| self.world_entry(e)),
            ),
            TypeKind::Shape {
                kind,
                gives_up,
                fields,
                open,
                non_exhaustive,
            } => n("ShapeType")
                .debug("kind", kind)
                .prop("open", Prop::Bool(open))
                .prop("non_exhaustive", Prop::Bool(non_exhaustive))
                .children("gives_up", self.types(self.ast.list(gives_up)))
                .children(
                    "fields",
                    self.ast.list(fields).iter().map(|f| self.shape_field(f)),
                ),
            TypeKind::Enum {
                gives_up,
                variants,
                non_exhaustive,
            } => n("EnumType")
                .prop("non_exhaustive", Prop::Bool(non_exhaustive))
                .children("gives_up", self.types(self.ast.list(gives_up)))
                .children(
                    "variants",
                    self.ast.list(variants).iter().map(|v| self.variant(v)),
                ),
            TypeKind::Trait { supertraits, items } => n("TraitType")
                .children("supertraits", self.types(self.ast.list(supertraits)))
                .children("items", self.items(self.ast.list(items))),
            TypeKind::Routine { kind, params, ret } => n("RoutineType")
                .debug("kind", kind)
                .children("params", self.types(self.ast.list(params)))
                .opt_child("ret", ret.map(|r| self.ty(r))),
        }
    }

    fn pats(&self, ids: &[PatId]) -> Vec<Node> {
        ids.iter().map(|&id| self.pat(id)).collect()
    }

    fn field_pats(&self, fields: &[FieldPat]) -> Vec<Node> {
        fields
            .iter()
            .map(|f| {
                Node::new("FieldPat", f.span)
                    .str("name", self.name(f.name.name))
                    .prop("shorthand", Prop::Bool(f.shorthand))
                    .child("pat", self.pat(f.pat))
            })
            .collect()
    }

    /// Converts the pattern `id` and everything under it.
    pub fn pat(&self, id: PatId) -> Node {
        let p = self.ast.pat(id);
        let n = |ty| Node::new(ty, p.span);
        match p.kind {
            PatKind::Error => n("Error"),
            PatKind::Wild => n("WildPat"),
            PatKind::Rest => n("RestPat"),
            PatKind::Binding { mode, name, sub } => n("BindingPat")
                .debug("mode", mode)
                .str("name", self.name(name.name))
                .opt_child("sub", sub.map(|s| self.pat(s))),
            PatKind::Lit {
                negative,
                kind,
                lit: _,
            } => n("LiteralPat")
                .debug("kind", kind)
                .prop("negative", Prop::Bool(negative))
                .str("value", self.text(p.span)),
            PatKind::Range { kind, start, end } => n("RangePat")
                .debug("kind", kind)
                .opt_child("start", start.map(|s| self.pat(s)))
                .opt_child("end", end.map(|s| self.pat(s))),
            PatKind::Path(path) => n("PathPat").str("path", self.path(&path)),
            PatKind::Tuple(elems) => {
                n("TuplePat").children("elems", self.pats(self.ast.list(elems)))
            }
            PatKind::Paren(inner) => n("ParenPat").child("inner", self.pat(inner)),
            PatKind::TupleStruct { path, elems } => n("TupleStructPat")
                .str("path", self.path(&path))
                .children("elems", self.pats(self.ast.list(elems))),
            PatKind::Struct { path, fields, rest } => n("StructPat")
                .str("path", self.path(&path))
                .prop("rest", Prop::Bool(rest))
                .children("fields", self.field_pats(self.ast.list(fields))),
            PatKind::AnonStruct { fields, rest } => n("AnonStructPat")
                .prop("rest", Prop::Bool(rest))
                .children("fields", self.field_pats(self.ast.list(fields))),
            PatKind::Or(alts) => n("OrPat").children("alts", self.pats(self.ast.list(alts))),
        }
    }
}
