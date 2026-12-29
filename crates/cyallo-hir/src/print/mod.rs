//! Prints HIR as an S-expression, for tests, debugging and the playground.
//!
//! The format is the parser's (`cyallo_parser::print`), so a HIR print
//! can be read next to the AST print: one line, a node is
//! `(head children..)`, a leaf is its source text, and a missing optional
//! part prints as `~`. What only HIR has:
//!
//! - a lang item prints as `<lang Range>`;
//! - a generated binding prints as `<_1>`;
//! - a field of a lang item prints by its name, as in `(start a)`.
//!
//! The `_marked` printers also write each generated node's desugaring
//! after its head or leaf: `(loop#for ..)`, `<_1>#for`,
//! `(match#question-mark ..)`.

mod decl;

use cyallo_lexer::{Interner, SourceBuffer, Span, Symbol};

use crate::hir::{
    AllocKind, AssignOp, BinaryOp, Capture, CaptureMode, CaptureTarget, CastKind, Closure,
    ClosureKind, ExprId, ExprKind, FieldInit, FieldName, File, GenLocal, Hir, ItemId, Label,
    LiteralRest, MatchArm, PatId, Path, PathRef, RangeKind, Safety, SegmentName, StmtId, StmtKind,
    TypeId, UnaryOp,
};
use crate::lang::Desugaring;

/// Prints a whole file: `(file item..)`.
pub fn print_file(hir: &Hir, file: File, interner: &Interner, source: &SourceBuffer) -> String {
    Printer::new(hir, interner, source, false).file(file)
}

/// Prints a whole file, with desugaring markers.
pub fn print_file_marked(
    hir: &Hir,
    file: File,
    interner: &Interner,
    source: &SourceBuffer,
) -> String {
    Printer::new(hir, interner, source, true).file(file)
}

/// Prints the expression `id`.
pub fn print_expr(hir: &Hir, id: ExprId, interner: &Interner, source: &SourceBuffer) -> String {
    let mut printer = Printer::new(hir, interner, source, false);
    printer.expr(id);
    printer.out
}

/// Prints the expression `id`, with desugaring markers.
pub fn print_expr_marked(
    hir: &Hir,
    id: ExprId,
    interner: &Interner,
    source: &SourceBuffer,
) -> String {
    let mut printer = Printer::new(hir, interner, source, true);
    printer.expr(id);
    printer.out
}

/// Prints the item `id`.
pub fn print_item(hir: &Hir, id: ItemId, interner: &Interner, source: &SourceBuffer) -> String {
    let mut printer = Printer::new(hir, interner, source, false);
    printer.item(id);
    printer.out
}

/// Prints the type `id`.
pub fn print_type(hir: &Hir, id: TypeId, interner: &Interner, source: &SourceBuffer) -> String {
    let mut printer = Printer::new(hir, interner, source, false);
    printer.ty(id);
    printer.out
}

/// Prints the pattern `id`.
pub fn print_pat(hir: &Hir, id: PatId, interner: &Interner, source: &SourceBuffer) -> String {
    let mut printer = Printer::new(hir, interner, source, false);
    printer.pat(id);
    printer.out
}

/// Printed for a missing optional part.
const ABSENT: &str = "~";

/// Writes nodes into a string.
struct Printer<'a> {
    hir: &'a Hir,
    interner: &'a Interner,
    source: &'a SourceBuffer,
    /// Whether to write desugaring markers.
    marks: bool,
    out: String,
}

impl<'a> Printer<'a> {
    fn new(hir: &'a Hir, interner: &'a Interner, source: &'a SourceBuffer, marks: bool) -> Self {
        Self {
            hir,
            interner,
            source,
            marks,
            out: String::new(),
        }
    }

    /// `(file item..)`.
    fn file(mut self, file: File) -> String {
        self.open("file", None);
        for &attr in self.hir.list(file.attrs) {
            self.sep();
            self.attribute(attr, true);
        }
        self.items(self.hir.list(file.items));
        self.close();
        self.out
    }

    // ---- Pieces ----

    /// Opens a node: `(head`, then its marker.
    fn open(&mut self, head: &str, desugaring: Option<Desugaring>) {
        self.out.push('(');
        self.out.push_str(head);
        self.mark(desugaring);
    }

    /// Closes a node.
    fn close(&mut self) {
        self.out.push(')');
    }

    /// A space before the next child.
    fn sep(&mut self) {
        self.out.push(' ');
    }

    /// `#for` and so on, if markers are on and the node is generated.
    fn mark(&mut self, desugaring: Option<Desugaring>) {
        if let (true, Some(desugaring)) = (self.marks, desugaring) {
            self.out.push('#');
            self.out.push_str(desugaring.name());
        }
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

    /// `<_n>`.
    fn local(&mut self, local: GenLocal) {
        self.out.push_str("<_");
        self.out.push_str(&local.number().to_string());
        self.out.push('>');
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
        for (i, segment) in self.hir.list(path.segments).iter().enumerate() {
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

    /// A written path, or `<lang Item>`.
    fn path_ref(&mut self, path: PathRef) {
        match path {
            PathRef::Written(path) => self.path(path),
            PathRef::Lang(item) => {
                self.out.push_str("<lang ");
                self.out.push_str(item.name());
                self.out.push('>');
            }
        }
    }

    /// ` a b c`.
    fn exprs(&mut self, ids: &[ExprId]) {
        for &id in ids {
            self.sep();
            self.expr(id);
        }
    }

    /// `(head a b ..)` with expression children.
    fn node_expr(&mut self, head: &str, desugaring: Option<Desugaring>, children: &[ExprId]) {
        self.open(head, desugaring);
        self.exprs(children);
        self.close();
    }

    // ---- Expressions ----

    fn expr(&mut self, id: ExprId) {
        let hir = self.hir;
        let expr = hir.expr(id);
        let mark = expr.desugaring;
        match expr.kind {
            ExprKind::Error => self.node_expr("error", mark, &[]),
            ExprKind::Lit(_) => {
                self.text(expr.span);
                self.mark(mark);
            }
            ExprKind::Path(path) => {
                self.path_ref(path);
                self.mark(mark);
            }
            ExprKind::Generated(local) => {
                self.local(local);
                self.mark(mark);
            }
            ExprKind::Underscore => {
                self.out.push('_');
                self.mark(mark);
            }
            ExprKind::Tuple(elems) => self.node_expr("tuple", mark, hir.list(elems)),
            ExprKind::Array(elems) => self.node_expr("array", mark, hir.list(elems)),
            ExprKind::Repeat { value, count } => self.node_expr("repeat", mark, &[value, count]),
            ExprKind::AnonLiteral { fields, rest } => {
                self.open(".{}", mark);
                self.field_inits(hir.list(fields), rest);
                self.close();
            }
            ExprKind::TypedLiteral { path, fields, rest } => {
                self.open("lit", mark);
                self.sep();
                self.path_ref(path);
                self.field_inits(hir.list(fields), rest);
                self.close();
            }
            ExprKind::Unary { op, operand } => self.node_expr(unary_head(op), mark, &[operand]),
            ExprKind::Alloc { kind, value } => {
                let head = match kind {
                    AllocKind::Gc => "gc",
                    AllocKind::Rc => "rc",
                    AllocKind::FrozenGc => "frozen-gc",
                };
                self.node_expr(head, mark, &[value]);
            }
            ExprKind::GcRef { frozen, place } => {
                let head = if frozen { "frozen-gc-ref" } else { "gc-ref" };
                self.node_expr(head, mark, &[place]);
            }
            ExprKind::Delete(place) => self.node_expr("delete", mark, &[place]),
            ExprKind::Binary { first, rest } => match hir.list(rest) {
                [term] => self.node_expr(binary_head(term.op), mark, &[first, term.operand]),
                terms => {
                    self.open("chain", mark);
                    self.exprs(&[first]);
                    for term in terms {
                        self.sep();
                        self.node_expr(binary_head(term.op), None, &[term.operand]);
                    }
                    self.close();
                }
            },
            ExprKind::Assign { op, place, value } => {
                self.node_expr(assign_head(op), mark, &[place, value]);
            }
            ExprKind::Cast { kind, value, ty } => {
                let head = match kind {
                    CastKind::As => "as",
                    CastKind::Checked => "as?",
                };
                self.open(head, mark);
                self.exprs(&[value]);
                self.sep();
                self.ty(ty);
                self.close();
            }
            ExprKind::Call { callee, args } => {
                self.open("call", mark);
                self.exprs(&[callee]);
                self.exprs(hir.list(args));
                self.close();
            }
            ExprKind::MethodCall {
                receiver,
                method,
                generics,
                args,
            } => {
                self.open("method", mark);
                self.exprs(&[receiver]);
                self.sep();
                self.symbol(method.name);
                if let Some(generics) = generics {
                    self.sep();
                    self.open("::[]", None);
                    self.const_args(generics);
                    self.close();
                }
                self.exprs(hir.list(args));
                self.close();
            }
            ExprKind::Instantiate { target, args } => {
                self.open("::[]", mark);
                self.exprs(&[target]);
                self.const_args(args);
                self.close();
            }
            ExprKind::ListInit {
                target,
                elements,
                count,
            } => {
                self.open("list", mark);
                self.exprs(&[target]);
                self.exprs(hir.list(elements));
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
                self.open("init", mark);
                self.exprs(&[target]);
                self.field_inits(hir.list(fields), rest);
                self.close();
            }
            ExprKind::Specialize { base, args } => {
                self.open(".[]", mark);
                self.exprs(&[base]);
                self.const_args(args);
                self.close();
            }
            ExprKind::Field { base, name } => {
                self.open(".", mark);
                self.exprs(&[base]);
                self.sep();
                self.symbol(name.name);
                self.close();
            }
            ExprKind::TupleIndex { base, index, .. } => {
                self.open(".", mark);
                self.exprs(&[base]);
                self.sep();
                self.out.push_str(&index.to_string());
                self.close();
            }
            ExprKind::Index { base, index } => self.node_expr("index", mark, &[base, index]),
            ExprKind::Closure(closure) => self.closure(closure, mark),
            ExprKind::If { arms, otherwise } => {
                self.open("if", mark);
                for (index, arm) in hir.list(arms).iter().enumerate() {
                    if index == 0 {
                        self.exprs(&[arm.cond, arm.then]);
                    } else {
                        self.sep();
                        self.node_expr("else-if", None, &[arm.cond, arm.then]);
                    }
                }
                if let Some(otherwise) = otherwise {
                    self.exprs(&[otherwise]);
                }
                self.close();
            }
            ExprKind::Let { pat, scrutinee } => {
                self.open("let", mark);
                self.sep();
                self.pat(pat);
                self.exprs(&[scrutinee]);
                self.close();
            }
            ExprKind::Match { scrutinee, arms } => {
                self.open("match", mark);
                self.exprs(&[scrutinee]);
                for &arm in hir.list(arms) {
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
                self.open("block", mark);
                self.label(label);
                if safety == Safety::Unsafe {
                    self.out.push_str(" unsafe");
                }
                for &stmt in hir.list(stmts) {
                    self.sep();
                    self.stmt(stmt);
                }
                if let Some(tail) = tail {
                    self.exprs(&[tail]);
                }
                self.close();
            }
            ExprKind::Loop { label, body } => {
                self.open("loop", mark);
                self.label(label);
                self.exprs(&[body]);
                self.close();
            }
            ExprKind::Break { label, value } => {
                self.open("break", mark);
                self.label(label);
                if let Some(value) = value {
                    self.exprs(&[value]);
                }
                self.close();
            }
            ExprKind::Continue { label } => {
                self.open("continue", mark);
                self.label(label);
                self.close();
            }
            ExprKind::Return(value) => {
                self.open("return", mark);
                if let Some(value) = value {
                    self.exprs(&[value]);
                }
                self.close();
            }
            ExprKind::Type(ty) => {
                self.open("type", mark);
                self.sep();
                self.ty(ty);
                self.close();
            }
        }
    }

    /// ` (a 1) (b) (start a) (.. base)`.
    fn field_inits(&mut self, fields: &[FieldInit], rest: Option<LiteralRest>) {
        for field in fields {
            self.sep();
            self.out.push('(');
            match field.name {
                FieldName::Ident(name) => self.symbol(name.name),
                FieldName::Lang(name) => self.out.push_str(name.name()),
            }
            self.mark(field.desugaring);
            if let Some(value) = field.value {
                self.exprs(&[value]);
            }
            self.close();
        }
        if let Some(rest) = rest {
            self.sep();
            match rest.base {
                Some(base) => self.node_expr("..", None, &[base]),
                None => self.out.push_str(".."),
            }
        }
    }

    /// `(fn (params ..) body)` or `(proc (captures ..) (params ..) body)`.
    fn closure(&mut self, closure: Closure, mark: Option<Desugaring>) {
        let hir = self.hir;
        let head = match closure.kind {
            ClosureKind::Fn => "fn",
            ClosureKind::Proc => "proc",
            ClosureKind::UnsafeProc => "unsafe proc",
        };
        self.open(head, mark);
        if let Some(captures) = closure.captures {
            self.sep();
            self.open("captures", None);
            for &capture in hir.list(captures) {
                self.sep();
                self.capture(capture);
            }
            self.close();
        }
        self.sep();
        self.open("params", None);
        for param in hir.list(closure.params) {
            self.sep();
            match param.ty {
                Some(ty) => {
                    self.open(":", None);
                    self.sep();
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
            CaptureMode::Ref => Some("&"),
            CaptureMode::RefMut => Some("&mut"),
            CaptureMode::Weak => Some("weak"),
        };
        if let Some(head) = head {
            self.open(head, None);
            self.sep();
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
        self.open("arm", arm.desugaring);
        self.sep();
        self.pat(arm.pat);
        if let Some(guard) = arm.guard {
            self.sep();
            self.node_expr("if", None, &[guard]);
        }
        self.exprs(&[arm.body]);
        self.close();
    }

    // ---- Statements ----

    /// `(let p : T = e else b)`, `(; e)`, a bare block-like `e`, or `;`.
    fn stmt(&mut self, id: StmtId) {
        let stmt = self.hir.stmt(id);
        let mark = stmt.desugaring;
        match stmt.kind {
            StmtKind::Error => self.node_expr("error", mark, &[]),
            StmtKind::Item(item) => self.item(item),
            StmtKind::Empty => {
                self.out.push(';');
                self.mark(mark);
            }
            StmtKind::Let {
                pat,
                ty,
                init,
                otherwise,
            } => {
                self.open("let", mark);
                self.sep();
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
            StmtKind::Expr { expr, semi: true } => self.node_expr(";", mark, &[expr]),
            StmtKind::Expr { expr, semi: false } => self.expr(expr),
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
