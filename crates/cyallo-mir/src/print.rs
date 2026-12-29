//! MIR as text, for people to read. The syntax follows rustc's MIR dumps
//! and is not fixed.
//!
//! ```text
//! fn abs(_1: i64) -> i64 {
//!     let _2: bool;
//!
//!     bb0: {
//!         StorageLive(_2);
//!         _2 = copy _1 < 0;
//!         switch copy _2 [0: bb2, otherwise: bb1];
//!     }
//!     ...
//! }
//! ```

use crate::mir::MirAlloc;
use cyallo_hir::LangDecl;
use std::fmt::Write;

use cyallo_air::program::{FileId, Program};
use cyallo_air::resolve::item_name;
use cyallo_air::types::TyId;
use cyallo_air::{AnalysisRef, DefId};
use cyallo_hir::hir::RoutineKind;
use cyallo_hir::hir::{AllocKind, BinaryOp, CaptureMode, CastKind, UnaryOp};

use crate::Mir;
use crate::mir::{
    Aggregate, BodyId, BodyOwner, Callee, Constant, LocalKind, LocalName, Operand, Place,
    Projection, Rvalue, StatementKind, TerminatorKind,
};

/// Every body written in `file`, in order, separated by blank lines.
pub fn file<'a, A: MirAlloc>(
    program: &'a Program,
    analysis: impl Into<AnalysisRef<'a>>,
    mir: &Mir<A>,
    file: FileId,
) -> String {
    let analysis = analysis.into();
    let printer = Printer {
        program,
        analysis,
        mir,
    };
    let mut out = String::new();
    for (id, _) in mir.bodies_in(file) {
        if !out.is_empty() {
            out.push('\n');
        }
        printer.body(&mut out, id);
    }
    out
}

/// One body.
pub fn body<'a, A: MirAlloc>(
    program: &'a Program,
    analysis: impl Into<AnalysisRef<'a>>,
    mir: &Mir<A>,
    id: BodyId,
) -> String {
    let analysis = analysis.into();
    let mut out = String::new();
    Printer {
        program,
        analysis,
        mir,
    }
    .body(&mut out, id);
    out
}

/// The short name of a body, to find it by: its routine's or `const`'s,
/// or `outer::{closure#n}`.
pub fn body_name<A: MirAlloc>(program: &Program, mir: &Mir<A>, id: BodyId) -> String {
    named(mir, id, &|def| def_name(program, def))
}

/// The name tools show for a body: [`body_name`] with the full path.
pub fn body_path<'a, A: MirAlloc>(
    program: &'a Program,
    analysis: impl Into<AnalysisRef<'a>>,
    mir: &Mir<A>,
    id: BodyId,
) -> String {
    let analysis = analysis.into();
    named(mir, id, &|def| analysis.qualified_path(program, def))
}

fn named<A: MirAlloc>(mir: &Mir<A>, id: BodyId, item: &dyn Fn(DefId) -> String) -> String {
    let body = &mir.bodies[id.index()];
    match body.owner {
        BodyOwner::Routine(def) | BodyOwner::Const(def) => item(def),
        BodyOwner::Anon { owner, expr } => {
            format!("{}::{{anon#{}}}", item(owner), expr.index())
        }
        BodyOwner::Closure { parent, .. } => {
            let n = mir.bodies[..id.index()]
                .iter()
                .filter(|b| matches!(b.owner, BodyOwner::Closure { parent: p, .. } if p == parent))
                .count();
            format!("{}::{{closure#{n}}}", named(mir, parent, item))
        }
    }
}

fn def_name(program: &Program, def: DefId) -> String {
    item_name(&program.file(def.file).hir, def.item)
        .map_or_else(|| "{unnamed}".to_owned(), |(sym, _)| program.name(sym))
}

struct Printer<'a, A: MirAlloc> {
    program: &'a Program,
    analysis: AnalysisRef<'a>,
    mir: &'a Mir<A>,
}

impl<A: MirAlloc> Printer<'_, A> {
    fn ty(&self, ty: TyId) -> String {
        if ty == TyId::NONE {
            "?".to_owned()
        } else {
            self.analysis.qualified_type(self.program, ty)
        }
    }

    fn path(&self, def: DefId) -> String {
        self.analysis.qualified_path(self.program, def)
    }

    /// The full path of the lang item `decl`.
    fn lang(&self, decl: LangDecl) -> String {
        self.analysis
            .lang
            .decl(decl)
            .map_or_else(|| decl.to_string(), |def| self.path(def))
    }

    fn body(&self, out: &mut String, id: BodyId) {
        let body = &self.mir.bodies[id.index()];
        let name = body_path(self.program, self.analysis, self.mir, id);
        let args: Vec<String> = (1..=body.arg_count as usize)
            .filter_map(|i| body.locals.get(i))
            .enumerate()
            .map(|(i, l)| format!("_{}: {}", i + 1, self.ty(l.ty)))
            .collect();
        let ret = body.locals.first().map_or(TyId::NONE, |l| l.ty);
        let _ = match body.owner {
            BodyOwner::Routine(def) => {
                let kind = match self.analysis.types.routines.get(&def).map(|s| s.kind) {
                    Some(RoutineKind::Proc) => "proc",
                    Some(RoutineKind::UnsafeProc) => "unsafe proc",
                    _ => "fn",
                };
                writeln!(
                    out,
                    "{kind} {name}({}) -> {} {{",
                    args.join(", "),
                    self.ty(ret)
                )
            }
            BodyOwner::Const(_) | BodyOwner::Anon { .. } => {
                writeln!(out, "const {name}: {} = {{", self.ty(ret))
            }
            BodyOwner::Closure { .. } => {
                writeln!(out, "{name}({}) -> {} {{", args.join(", "), self.ty(ret))
            }
        };
        let mut any = false;
        for (i, local) in body
            .locals
            .iter()
            .enumerate()
            .skip(body.arg_count as usize + 1)
        {
            any = true;
            let m = if local.mutable { "mut " } else { "" };
            let ty = match local.kind {
                LocalKind::DropFlag => "bool".to_owned(),
                _ => match local.borrow {
                    Some(b) => format!(
                        "&{}{}{}",
                        if b.mutable { "mut " } else { "" },
                        if b.slice { "[]" } else { "" },
                        self.ty(local.ty)
                    ),
                    None => self.ty(local.ty),
                },
            };
            let _ = write!(out, "    let {m}_{i}: {ty};");
            match (local.kind, local.name) {
                (_, Some(name)) => {
                    let _ = write!(out, " // {}", self.local_name(name));
                }
                (LocalKind::DropFlag, _) => out.push_str(" // drop flag"),
                _ => {}
            }
            out.push('\n');
        }
        if any {
            out.push('\n');
        }
        for (i, block) in body.blocks.iter().enumerate() {
            if i > 0 {
                out.push('\n');
            }
            let _ = writeln!(out, "    bb{i}: {{");
            for stmt in &block.statements {
                let _ = writeln!(out, "        {};", self.statement(&stmt.kind));
            }
            let _ = writeln!(out, "        {};", self.terminator(&block.terminator.kind));
            out.push_str("    }\n");
        }
        out.push_str("}\n");
    }

    fn local_name(&self, name: LocalName) -> String {
        match name {
            LocalName::Ident(sym) => self.program.name(sym),
            LocalName::Generated(n) => format!("<_{n}>"),
            LocalName::SelfValue => "self".to_owned(),
        }
    }

    fn statement(&self, kind: &StatementKind<A>) -> String {
        match kind {
            StatementKind::Assign(place, value) => {
                format!("{} = {}", self.place(place), self.rvalue(value))
            }
            StatementKind::StorageLive(l) => format!("StorageLive(_{})", l.0),
            StatementKind::StorageDead(l) => format!("StorageDead(_{})", l.0),
            StatementKind::SetProp {
                object,
                name,
                value,
                feedback,
            } => format!(
                "set_prop({}, {:?}, {}, feedback: #{})",
                self.operand(object),
                self.program.name(*name),
                self.operand(value),
                feedback.0
            ),
        }
    }

    fn terminator(&self, kind: &TerminatorKind<A>) -> String {
        match kind {
            TerminatorKind::Goto(t) => format!("goto -> bb{}", t.0),
            TerminatorKind::Switch {
                discr,
                targets,
                otherwise,
            } => {
                let mut arms: Vec<String> = targets
                    .iter()
                    .map(|(v, t)| format!("{v}: bb{}", t.0))
                    .collect();
                arms.push(format!("otherwise: bb{}", otherwise.0));
                format!("switch {} [{}]", self.operand(discr), arms.join(", "))
            }
            TerminatorKind::Call {
                callee,
                args,
                dest,
                target,
                ..
            } => {
                let args: Vec<String> = args.iter().map(|a| self.operand(a)).collect();
                let next = match target {
                    Some(t) => format!("bb{}", t.0),
                    None => "!".to_owned(),
                };
                format!(
                    "{} = {}({}) -> {next}",
                    self.place(dest),
                    self.callee(callee),
                    args.join(", ")
                )
            }
            TerminatorKind::Drop { place, target } => {
                format!("drop({}) -> bb{}", self.place(place), target.0)
            }
            TerminatorKind::Return => "return".to_owned(),
            TerminatorKind::Unreachable => "unreachable".to_owned(),
        }
    }

    fn callee(&self, callee: &Callee<A>) -> String {
        match callee {
            Callee::Routine(def) => self.path(*def),
            Callee::Value(op) => self.operand(op),
            Callee::Operator(op) => {
                format!("{}::{}", self.lang(op.lang_trait()), op.method_name())
            }
            Callee::Prop {
                object,
                name,
                feedback,
            } => format!(
                "call_prop({}, {:?}, feedback: #{})",
                self.operand(object),
                self.program.name(*name),
                feedback.0
            ),
            Callee::Init { list, ty } => {
                let (t, m) = if *list {
                    (LangDecl::FromList, "from_list")
                } else {
                    (LangDecl::FromFields, "from_fields")
                };
                format!("<{} as {}>::{m}", self.ty(*ty), self.lang(t))
            }
            Callee::Path(file, expr) => {
                let span = self.program.file(*file).hir.expr(*expr).span;
                let bytes = self.program.file(*file).source.bytes();
                String::from_utf8_lossy(&bytes[span.start as usize..span.end as usize]).into_owned()
            }
        }
    }

    fn place(&self, place: &Place<A>) -> String {
        let mut s = format!("_{}", place.local.0);
        for step in &place.projection {
            match step {
                Projection::Deref => s.push_str(".*"),
                Projection::Field(name) => {
                    let _ = write!(s, ".{}", self.program.name(*name));
                }
                Projection::TupleField(i) => {
                    let _ = write!(s, ".{i}");
                }
                Projection::Index(l) => {
                    let _ = write!(s, "[_{}]", l.0);
                }
                Projection::Downcast { index, name } => {
                    let name = name.map_or_else(|| format!("#{index}"), |n| self.program.name(n));
                    s = format!("({s} as {name})");
                }
            }
        }
        s
    }

    fn operand(&self, op: &Operand<A>) -> String {
        match op {
            Operand::Copy(p) => format!("copy {}", self.place(p)),
            Operand::Move(p) => format!("move {}", self.place(p)),
            Operand::Constant(c) => self.constant(c),
        }
    }

    fn constant(&self, c: &Constant<A>) -> String {
        match c {
            Constant::Lit { text, .. } => text.to_string(),
            Constant::Unit => "()".to_owned(),
            Constant::Routine(def, _) => self.path(*def),
            Constant::ConstArg(..) => "const argument".to_owned(),
            Constant::Const(def) => format!("const {}", self.path(*def)),
            Constant::Param {
                def,
                index,
                generic,
            } => {
                let hir = &self.program.file(def.file).hir;
                let name = match hir.item(def.item).kind {
                    cyallo_hir::hir::ItemKind::Routine(r) if *generic => hir
                        .list(r.generics)
                        .get(*index as usize)
                        .and_then(|g| match g.kind {
                            cyallo_hir::hir::GenericParamKind::Type { name, .. } => Some(name.name),
                            _ => None,
                        }),
                    cyallo_hir::hir::ItemKind::Routine(r) => hir
                        .list(r.params)
                        .get(*index as usize)
                        .and_then(|p| match p.kind {
                            cyallo_hir::hir::ParamKind::Const { name, .. } => Some(name.name),
                            _ => None,
                        }),
                    _ => None,
                };
                name.map_or_else(|| format!("{{param#{index}}}"), |n| self.program.name(n))
            }
            Constant::Type(ty) => format!("type {}", self.ty(*ty)),
            Constant::Variant { name, index, .. } => {
                name.map_or_else(|| format!("{{variant#{index}}}"), |n| self.program.name(n))
            }
            Constant::Text { value, utf16 } => {
                format!("{}{value:?}", if *utf16 { "utf16 " } else { "" })
            }
            Constant::Error => "{error}".to_owned(),
        }
    }

    fn rvalue(&self, value: &Rvalue<A>) -> String {
        match value {
            Rvalue::Use(op) => self.operand(op),
            Rvalue::Ref { mutable, place, .. } => {
                let m = if *mutable { "mut " } else { "" };
                format!("&{m}{}", self.place(place))
            }
            Rvalue::Binary(op, a, b) => {
                format!("{} {} {}", self.operand(a), binary(*op), self.operand(b))
            }
            Rvalue::Unary(op, a) => {
                let sign = match op {
                    UnaryOp::Neg => "-",
                    _ => "!",
                };
                format!("{sign}{}", self.operand(a))
            }
            Rvalue::Cast { kind, operand, ty } => {
                let k = match kind {
                    CastKind::As => "as",
                    CastKind::Checked => "as?",
                };
                format!("{} {k} {}", self.operand(operand), self.ty(*ty))
            }
            Rvalue::ToDyn { operand, ty, .. } => {
                format!("{} to {}", self.operand(operand), self.ty(*ty))
            }
            Rvalue::Aggregate(kind, ops) => {
                let parts: Vec<String> = ops.iter().map(|o| self.operand(o)).collect();
                match kind {
                    Aggregate::Tuple if parts.len() == 1 => format!("({},)", parts[0]),
                    Aggregate::Tuple => format!("({})", parts.join(", ")),
                    Aggregate::Array => format!("[{}]", parts.join(", ")),
                    Aggregate::Record { ty, fields, rest } => {
                        let mut items: Vec<String> = fields
                            .iter()
                            .zip(&parts)
                            .map(|(f, p)| format!("{}: {p}", self.program.name(*f)))
                            .collect();
                        if *rest {
                            items.push("..".to_owned());
                        }
                        let name = if *ty == TyId::NONE {
                            ".".to_owned()
                        } else {
                            self.ty(*ty)
                        };
                        if items.is_empty() {
                            format!("{name}{{}}")
                        } else {
                            format!("{name}{{ {} }}", items.join(", "))
                        }
                    }
                    Aggregate::Variant { name, index, .. } => {
                        let name =
                            name.map_or_else(|| format!("#{index}"), |n| self.program.name(n));
                        if parts.is_empty() {
                            name
                        } else {
                            format!("{name}({})", parts.join(", "))
                        }
                    }
                }
            }
            Rvalue::Repeat(v, n) => format!("[{}; {}]", self.operand(v), self.operand(n)),
            Rvalue::Discriminant(p) => format!("discriminant({})", self.place(p)),
            Rvalue::Len(p) => format!("len({})", self.place(p)),
            Rvalue::GcRef { frozen, place } => {
                let word = if *frozen { "frozen gc ref" } else { "gc ref" };
                format!("{word} {}", self.place(place))
            }
            Rvalue::Alloc(kind, op) => {
                let k = match kind {
                    AllocKind::Gc => "gc",
                    AllocKind::Rc => "rc",
                    AllocKind::FrozenGc => "frozen gc",
                };
                format!("{k} {}", self.operand(op))
            }
            Rvalue::GetProp {
                object,
                name,
                feedback,
            } => format!(
                "get_prop({}, {:?}, feedback: #{})",
                self.operand(object),
                self.program.name(*name),
                feedback.0
            ),
            Rvalue::DeleteProp {
                object,
                name,
                feedback,
            } => format!(
                "delete_prop({}, {:?}, feedback: #{})",
                self.operand(object),
                self.program.name(*name),
                feedback.0
            ),
            Rvalue::Closure { body, captures } => {
                let parts: Vec<String> = captures
                    .iter()
                    .map(|c| {
                        let mode = match c.mode {
                            CaptureMode::Value => "",
                            CaptureMode::Ref => "&",
                            CaptureMode::RefMut => "&mut ",
                            CaptureMode::Weak => "weak ",
                        };
                        format!(
                            "{mode}{}: {}",
                            self.local_name(c.name),
                            self.operand(&c.operand)
                        )
                    })
                    .collect();
                format!(
                    "{} [{}]",
                    body_path(self.program, self.analysis, self.mir, *body),
                    parts.join(", ")
                )
            }
            Rvalue::Specialize(op) => format!("specialize({})", self.operand(op)),
        }
    }
}

fn binary(op: BinaryOp) -> &'static str {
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
