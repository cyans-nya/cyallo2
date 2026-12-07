//! Prints a tree as an S-expression, for tests and debugging.
//!
//! The format is one line. A node is `(head children..)`, and a leaf is its
//! source text: `(+ 1 (* 2 3))`, `(call f x)`, `(gc (record (a i32)))`.
//! A missing optional part, such as an open range end, prints as `~`.
//!
//! In a block, a statement ending with `;` is `(; e)`, a block-like
//! statement without `;` is bare, and the tail, the block's value, comes
//! last and bare. A `let` statement marks its parts: `(let x : T = 1)`,
//! while the `let` of a condition is `(let x 1)`.
//!
//! Generics (S4): `max::[i32]` is `(::[] max i32)`, `x.[T]` is `(.[] x T)`,
//! a method's `::[..]` is a `(::[] ..)` node after its name, and `[T: Ord]`
//! on a routine or `impl` is `(generics (: T Ord))`. `A + B` is `(+ A B)`.

use cyallo_lexer::{Interner, SourceBuffer, Span, Symbol};

use crate::ast::{
    AllocKind, AssignOp, Ast, BinaryOp, BindingMode, Capture, CaptureMode, CaptureTarget, CastKind,
    Closure, ClosureKind, ConstArg, ExprId, ExprKind, FieldInit, FieldPat, Label, LiteralRest,
    MatchArm, PatId, PatKind, Path, PointerKind, RangeKind, RoutineKind, Safety, SegmentName,
    ShapeKind, StmtId, StmtKind, TypeId, TypeKind, UnaryOp,
};
use crate::ast::{
    Attribute, File, GenericParam, GenericParamKind, ItemId, ItemKind, List, Param, ParamKind,
    SelfMode, UseTree, UseTreeKind, Visibility, WorldEntryKind,
};

/// Prints the expression `id`.
pub fn print_expr(ast: &Ast, id: ExprId, interner: &Interner, source: &SourceBuffer) -> String {
    let mut printer = Printer::new(ast, interner, source);
    printer.expr(id);
    printer.out
}

/// Prints the type `id`.
pub fn print_type(ast: &Ast, id: TypeId, interner: &Interner, source: &SourceBuffer) -> String {
    let mut printer = Printer::new(ast, interner, source);
    printer.ty(id);
    printer.out
}

/// Prints the pattern `id`.
pub fn print_pat(ast: &Ast, id: PatId, interner: &Interner, source: &SourceBuffer) -> String {
    let mut printer = Printer::new(ast, interner, source);
    printer.pat(id);
    printer.out
}

/// Prints the statement `id`.
pub fn print_stmt(ast: &Ast, id: StmtId, interner: &Interner, source: &SourceBuffer) -> String {
    let mut printer = Printer::new(ast, interner, source);
    printer.stmt(id);
    printer.out
}

/// Prints a whole file: `(file item..)`.
pub fn print_file(ast: &Ast, file: File, interner: &Interner, source: &SourceBuffer) -> String {
    let mut printer = Printer::new(ast, interner, source);
    printer.open("file");
    for &attr in ast.list(file.attrs) {
        printer.sep();
        printer.attribute(attr, true);
    }
    for &item in ast.list(file.items) {
        printer.sep();
        printer.item(item);
    }
    printer.close();
    printer.out
}

/// Prints the item `id`.
pub fn print_item(ast: &Ast, id: ItemId, interner: &Interner, source: &SourceBuffer) -> String {
    let mut printer = Printer::new(ast, interner, source);
    printer.item(id);
    printer.out
}

/// Printed for a missing optional part.
const ABSENT: &str = "~";

/// Writes nodes into a string.
struct Printer<'a> {
    ast: &'a Ast,
    interner: &'a Interner,
    source: &'a SourceBuffer,
    out: String,
}

impl<'a> Printer<'a> {
    fn new(ast: &'a Ast, interner: &'a Interner, source: &'a SourceBuffer) -> Self {
        Self {
            ast,
            interner,
            source,
            out: String::new(),
        }
    }

    // ---- Pieces ----

    /// Opens a node: `(head`.
    fn open(&mut self, head: &str) {
        self.out.push('(');
        self.out.push_str(head);
    }

    /// Closes a node.
    fn close(&mut self) {
        self.out.push(')');
    }

    /// A space before the next child.
    fn sep(&mut self) {
        self.out.push(' ');
    }

    /// The source text at `span`.
    fn text(&mut self, span: Span) {
        let bytes = self
            .source
            .bytes()
            .get(span.start as usize..span.end as usize)
            .unwrap_or_default();
        self.out.push_str(&String::from_utf8_lossy(bytes));
    }

    /// The name of `symbol`.
    fn symbol(&mut self, symbol: Symbol) {
        match self.interner.resolve(symbol) {
            Some(name) => self.out.push_str(&name),
            None => self.out.push_str("<unknown>"),
        }
    }

    /// ` 'label`, if there is one.
    fn label(&mut self, label: Option<Label>) {
        if let Some(label) = label {
            self.sep();
            self.text(label.span);
        }
    }

    /// `a::b::c`.
    fn path(&mut self, path: Path) {
        for (i, segment) in self.ast.list(path.segments).iter().enumerate() {
            if i > 0 {
                self.out.push_str("::");
            }
            match segment.name {
                SegmentName::Ident(symbol) => self.symbol(symbol),
                SegmentName::Crate => self.out.push_str("crate"),
                SegmentName::Super => self.out.push_str("super"),
                SegmentName::SelfValue => self.out.push_str("self"),
                SegmentName::SelfType => self.out.push_str("Self"),
            }
        }
    }

    /// ` child`, or ` ~` if absent.
    fn opt_expr(&mut self, id: Option<ExprId>) {
        self.sep();
        match id {
            Some(id) => self.expr(id),
            None => self.out.push_str(ABSENT),
        }
    }

    /// ` a b c`.
    fn exprs(&mut self, ids: &[ExprId]) {
        for &id in ids {
            self.sep();
            self.expr(id);
        }
    }

    // ---- Expressions ----

    fn expr(&mut self, id: ExprId) {
        let ast = self.ast;
        match ast.expr(id).kind {
            ExprKind::Error => self.out.push_str("(error)"),
            ExprKind::Lit(_) => self.text(ast.expr(id).span),
            ExprKind::Path(path) => self.path(path),
            ExprKind::Underscore => self.out.push('_'),
            ExprKind::Paren(inner) => self.node_expr("paren", &[inner]),
            ExprKind::Tuple(elems) => self.node_expr("tuple", ast.list(elems)),
            ExprKind::Array(elems) => self.node_expr("array", ast.list(elems)),
            ExprKind::Repeat { value, count } => self.node_expr("repeat", &[value, count]),
            ExprKind::AnonLiteral { fields, rest } => {
                self.open(".{}");
                self.field_inits(ast.list(fields), rest);
                self.close();
            }
            ExprKind::TypedLiteral { path, fields, rest } => {
                self.open("lit ");
                self.path(path);
                self.field_inits(ast.list(fields), rest);
                self.close();
            }
            ExprKind::Unary { op, operand } => self.node_expr(unary_head(op), &[operand]),
            ExprKind::Alloc { kind, value } => {
                let head = match kind {
                    AllocKind::Gc => "gc",
                    AllocKind::Rc => "rc",
                    AllocKind::FrozenGc => "frozen-gc",
                };
                self.node_expr(head, &[value]);
            }
            ExprKind::Delete(place) => self.node_expr("delete", &[place]),
            ExprKind::Binary { first, rest } => match ast.list(rest) {
                [term] => self.node_expr(binary_head(term.op), &[first, term.operand]),
                terms => {
                    self.open("chain");
                    self.exprs(&[first]);
                    for term in terms {
                        self.sep();
                        self.node_expr(binary_head(term.op), &[term.operand]);
                    }
                    self.close();
                }
            },
            ExprKind::Assign { op, place, value } => {
                self.node_expr(assign_head(op), &[place, value]);
            }
            ExprKind::Cast { kind, value, ty } => {
                self.open(match kind {
                    CastKind::As => "as",
                    CastKind::Checked => "as?",
                });
                self.exprs(&[value]);
                self.sep();
                self.ty(ty);
                self.close();
            }
            ExprKind::Try(inner) => self.node_expr("?", &[inner]),
            ExprKind::Pipe { first, stages } => {
                self.open("|>");
                self.exprs(&[first]);
                for stage in ast.list(stages) {
                    if stage.bare {
                        self.sep();
                        self.node_expr("bare", &[stage.rhs]);
                    } else {
                        self.exprs(&[stage.rhs]);
                    }
                }
                self.close();
            }
            ExprKind::Topic => self.out.push('$'),
            ExprKind::Call { callee, args } => {
                self.open("call");
                self.exprs(&[callee]);
                self.exprs(ast.list(args));
                self.close();
            }
            ExprKind::MethodCall {
                receiver,
                method,
                generics,
                args,
            } => {
                self.open("method");
                self.exprs(&[receiver]);
                self.sep();
                self.symbol(method.name);
                if let Some(generics) = generics {
                    self.sep();
                    self.open("::[]");
                    self.const_args(generics);
                    self.close();
                }
                self.exprs(ast.list(args));
                self.close();
            }
            ExprKind::Instantiate { target, args } => {
                self.open("::[]");
                self.exprs(&[target]);
                self.const_args(args);
                self.close();
            }
            ExprKind::ListInit {
                target,
                elements,
                count,
            } => {
                self.open("list");
                self.exprs(&[target]);
                self.exprs(ast.list(elements));
                if let Some(count) = count {
                    self.out.push_str(" ;");
                    self.exprs(&[count]);
                }
                self.close();
            }
            ExprKind::ObjectInit {
                target,
                fields,
                rest,
            } => {
                self.open("init");
                self.exprs(&[target]);
                self.field_inits(ast.list(fields), rest);
                self.close();
            }
            ExprKind::Specialize { base, args } => {
                self.open(".[]");
                self.exprs(&[base]);
                self.const_args(args);
                self.close();
            }
            ExprKind::Field { base, name } => {
                self.open(".");
                self.exprs(&[base]);
                self.sep();
                self.symbol(name.name);
                self.close();
            }
            ExprKind::TupleIndex { base, index, .. } => {
                self.open(".");
                self.exprs(&[base]);
                self.sep();
                self.out.push_str(&index.to_string());
                self.close();
            }
            ExprKind::Index { base, index } => self.node_expr("index", &[base, index]),
            ExprKind::Range { kind, start, end } => {
                self.open(range_head(kind));
                self.opt_expr(start);
                self.opt_expr(end);
                self.close();
            }
            ExprKind::Closure(closure) => self.closure(closure),
            ExprKind::If { arms, otherwise } => {
                self.open("if");
                for (index, arm) in ast.list(arms).iter().enumerate() {
                    if index == 0 {
                        self.exprs(&[arm.cond, arm.then]);
                    } else {
                        self.sep();
                        self.node_expr("else-if", &[arm.cond, arm.then]);
                    }
                }
                if let Some(otherwise) = otherwise {
                    self.exprs(&[otherwise]);
                }
                self.close();
            }
            ExprKind::Let { pat, scrutinee } => {
                self.open("let ");
                self.pat(pat);
                self.exprs(&[scrutinee]);
                self.close();
            }
            ExprKind::Match { scrutinee, arms } => {
                self.open("match");
                self.exprs(&[scrutinee]);
                for &arm in ast.list(arms) {
                    self.sep();
                    self.arm(arm);
                }
                self.close();
            }
            ExprKind::Block {
                label,
                safety,
                stmts,
                tail,
            } => {
                self.open("block");
                self.label(label);
                if safety == Safety::Unsafe {
                    self.out.push_str(" unsafe");
                }
                for &stmt in ast.list(stmts) {
                    self.sep();
                    self.stmt(stmt);
                }
                if let Some(tail) = tail {
                    self.exprs(&[tail]);
                }
                self.close();
            }
            ExprKind::Loop { label, body } => {
                self.open("loop");
                self.label(label);
                self.exprs(&[body]);
                self.close();
            }
            ExprKind::While { label, cond, body } => {
                self.open("while");
                self.label(label);
                self.exprs(&[cond, body]);
                self.close();
            }
            ExprKind::For {
                label,
                pat,
                iter,
                body,
            } => {
                self.open("for");
                self.label(label);
                self.sep();
                self.pat(pat);
                self.exprs(&[iter, body]);
                self.close();
            }
            ExprKind::Break { label, value } => {
                self.open("break");
                self.label(label);
                if let Some(value) = value {
                    self.exprs(&[value]);
                }
                self.close();
            }
            ExprKind::Continue { label } => {
                self.open("continue");
                self.label(label);
                self.close();
            }
            ExprKind::Return(value) => {
                self.open("return");
                if let Some(value) = value {
                    self.exprs(&[value]);
                }
                self.close();
            }
            ExprKind::Type(ty) => {
                self.open("type ");
                self.ty(ty);
                self.close();
            }
        }
    }

    /// `(head a b ..)` with expression children.
    fn node_expr(&mut self, head: &str, children: &[ExprId]) {
        self.open(head);
        self.exprs(children);
        self.close();
    }

    /// ` (a 1) (b) (.. base)`.
    fn field_inits(&mut self, fields: &[FieldInit], rest: Option<LiteralRest>) {
        for field in fields {
            self.sep();
            self.out.push('(');
            self.symbol(field.name.name);
            if let Some(value) = field.value {
                self.exprs(&[value]);
            }
            self.close();
        }
        if let Some(rest) = rest {
            self.sep();
            match rest.base {
                Some(base) => self.node_expr("..", &[base]),
                None => self.out.push_str(".."),
            }
        }
    }

    /// `(fn (params ..) body)` or `(proc (captures ..) (params ..) body)`.
    fn closure(&mut self, closure: Closure) {
        let ast = self.ast;
        self.open(match closure.kind {
            ClosureKind::Fn => "fn",
            ClosureKind::Proc => "proc",
            ClosureKind::UnsafeProc => "unsafe proc",
        });
        if let Some(captures) = closure.captures {
            self.sep();
            self.open("captures");
            for &capture in ast.list(captures) {
                self.sep();
                self.capture(capture);
            }
            self.close();
        }
        self.sep();
        self.open("params");
        for param in ast.list(closure.params) {
            self.sep();
            match param.ty {
                Some(ty) => {
                    self.open(": ");
                    self.pat(param.pat);
                    self.sep();
                    self.ty(ty);
                    self.close();
                }
                None => self.pat(param.pat),
            }
        }
        self.close();
        if let Some(ret) = closure.ret {
            self.out.push_str(" -> ");
            self.ty(ret);
        }
        self.exprs(&[closure.body]);
        self.close();
    }

    /// `x`, `(& x)`, `(&mut x)` or `(weak x)`.
    fn capture(&mut self, capture: Capture) {
        let head = match capture.mode {
            CaptureMode::Value => None,
            CaptureMode::Ref => Some("& "),
            CaptureMode::RefMut => Some("&mut "),
            CaptureMode::Weak => Some("weak "),
        };
        if let Some(head) = head {
            self.open(head);
        }
        match capture.target {
            CaptureTarget::Ident(symbol) => self.symbol(symbol),
            CaptureTarget::SelfValue => self.out.push_str("self"),
        }
        if head.is_some() {
            self.close();
        }
    }

    /// `(arm pat (if guard) body)`.
    fn arm(&mut self, arm: MatchArm) {
        self.open("arm ");
        self.pat(arm.pat);
        if let Some(guard) = arm.guard {
            self.sep();
            self.node_expr("if", &[guard]);
        }
        self.exprs(&[arm.body]);
        self.close();
    }

    // ---- Statements ----

    /// `(let p : T = e else b)`, `(; e)`, a bare block-like `e`, or `;`.
    fn stmt(&mut self, id: StmtId) {
        match self.ast.stmt(id).kind {
            StmtKind::Error => self.out.push_str("(error)"),
            StmtKind::Item(item) => self.item(item),
            StmtKind::Empty => self.out.push(';'),
            StmtKind::Let {
                pat,
                ty,
                init,
                otherwise,
            } => {
                self.open("let ");
                self.pat(pat);
                if let Some(ty) = ty {
                    self.out.push_str(" : ");
                    self.ty(ty);
                }
                if let Some(init) = init {
                    self.out.push_str(" =");
                    self.exprs(&[init]);
                }
                if let Some(otherwise) = otherwise {
                    self.out.push_str(" else");
                    self.exprs(&[otherwise]);
                }
                self.close();
            }
            StmtKind::Expr { expr, semi: true } => self.node_expr(";", &[expr]),
            StmtKind::Expr { expr, semi: false } => self.expr(expr),
        }
    }

    // ---- Items ----

    /// `(#[attr] pub head ..)`.
    fn item(&mut self, id: ItemId) {
        let ast = self.ast;
        let item = ast.item(id);
        self.out.push('(');
        for &attr in ast.list(item.attrs) {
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
                self.out.push_str(match routine.kind {
                    RoutineKind::Fn => "fn ",
                    RoutineKind::Proc => "proc ",
                    RoutineKind::UnsafeProc => "unsafe proc ",
                });
                self.symbol(routine.name.name);
                self.generics(routine.generics);
                self.out.push_str(" (params");
                for &param in ast.list(routine.params) {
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
                self.items(ast.list(items));
            }
            ItemKind::Mod { name, items } => {
                self.out.push_str("mod ");
                self.symbol(name.name);
                if let Some(items) = items {
                    self.out.push_str(" {}");
                    self.items(ast.list(items));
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
    fn attribute(&mut self, attr: Attribute, inner: bool) {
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
        let ast = self.ast;
        if generics.is_empty() {
            return;
        }
        self.out.push_str(" (generics");
        for param in ast.list(generics) {
            self.sep();
            match param.kind {
                GenericParamKind::Type {
                    name,
                    bound: Some(bound),
                } => {
                    self.open(": ");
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
                        for other in ast.list(outlives) {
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
    fn const_args(&mut self, args: List<ConstArg>) {
        let ast = self.ast;
        for &arg in ast.list(args) {
            self.sep();
            match arg {
                ConstArg::Type(ty) => self.ty(ty),
                ConstArg::Expr(expr) => self.expr(expr),
                ConstArg::Lifetime(lifetime) => self.text(lifetime.span),
            }
        }
    }

    /// ` item item ..`.
    fn items(&mut self, items: &[ItemId]) {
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
                self.open(": ");
                self.pat(pat);
                self.sep();
                self.ty(ty);
                self.close();
            }
            ParamKind::Const { name, ty } => {
                self.open("const ");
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
                self.open("self ");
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
                self.open("as ");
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
                for &tree in self.ast.list(trees) {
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
                self.open("app ");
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
        for &ty in self.ast.list(markers) {
            self.out.push_str(" !");
            self.ty(ty);
        }
        self.out.push(')');
    }

    fn ty(&mut self, id: TypeId) {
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
            TypeKind::Dyn(inner) => self.node_type("dyn", &[inner]),
            TypeKind::Bounds(bounds) => self.node_type("+", ast.list(bounds)),
            TypeKind::Maybe(inner) => self.node_type("?", &[inner]),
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
    fn node_type(&mut self, head: &str, children: &[TypeId]) {
        self.node_type_open(head, children);
        self.close();
    }

    /// `(head a b ..`, left open for more children.
    fn node_type_open(&mut self, head: &str, children: &[TypeId]) {
        self.open(head);
        for &child in children {
            self.sep();
            self.ty(child);
        }
    }

    // ---- Patterns ----

    fn pat(&mut self, id: PatId) {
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
    fn binding(&mut self, mode: BindingMode, name: Symbol) {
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
    fn opt_pat(&mut self, id: Option<PatId>) {
        self.sep();
        match id {
            Some(id) => self.pat(id),
            None => self.out.push_str(ABSENT),
        }
    }

    /// `(head a b ..)` with pattern children.
    fn node_pat(&mut self, head: &str, children: &[PatId]) {
        self.open(head);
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

fn unary_head(op: UnaryOp) -> &'static str {
    match op {
        UnaryOp::Neg => "neg",
        UnaryOp::Not => "!",
        UnaryOp::Deref => "deref",
        UnaryOp::Ref => "&",
        UnaryOp::RefMut => "&mut",
    }
}

fn binary_head(op: BinaryOp) -> &'static str {
    match op {
        BinaryOp::Mul => "*",
        BinaryOp::Div => "/",
        BinaryOp::Rem => "%",
        BinaryOp::Add => "+",
        BinaryOp::Sub => "-",
        BinaryOp::Shl => "<<",
        BinaryOp::Shr => ">>",
        BinaryOp::BitAnd => "&",
        BinaryOp::BitXor => "^",
        BinaryOp::BitOr => "|",
        BinaryOp::Eq => "==",
        BinaryOp::Ne => "!=",
        BinaryOp::Lt => "<",
        BinaryOp::Le => "<=",
        BinaryOp::Gt => ">",
        BinaryOp::Ge => ">=",
        BinaryOp::And => "&&",
        BinaryOp::Or => "||",
    }
}

fn assign_head(op: AssignOp) -> &'static str {
    match op {
        AssignOp::Assign => "=",
        AssignOp::Add => "+=",
        AssignOp::Sub => "-=",
        AssignOp::Mul => "*=",
        AssignOp::Div => "/=",
        AssignOp::Rem => "%=",
        AssignOp::BitXor => "^=",
        AssignOp::BitAnd => "&=",
        AssignOp::BitOr => "|=",
        AssignOp::Shl => "<<=",
        AssignOp::Shr => ">>=",
    }
}

fn range_head(kind: RangeKind) -> &'static str {
    match kind {
        RangeKind::HalfOpen => "..",
        RangeKind::Inclusive => "..=",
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
    }
}
