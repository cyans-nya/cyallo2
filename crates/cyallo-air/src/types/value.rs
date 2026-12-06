//! The value evaluator: running pure code while checking ("Types built by
//! functions" in the design note, Q17.5).
//!
//! It runs HIR directly, untyped, as Zig runs `comptime` code: an integer
//! is unbounded until something gives it a type (a suffix, a cast, a typed
//! parameter, `let` or `const`), and from then on an operation that leaves
//! the type's range panics. Each call and each loop iteration costs one
//! unit of fuel, and calls nest at most [`MAX_CALL_DEPTH`] deep.
//!
//! What it runs: literals other than strings, tuples, arrays, `let`,
//! blocks, `if` and `if let`, `match`, `loop` with `break` and `continue`
//! (so `while` too), `return`, assignment to locals, casts between numbers,
//! indexing, `const` items, and calls of `fn`s with bodies. A type is a
//! value, so a type-building `fn` may branch on its arguments. Anything
//! else (strings, records, methods, `proc`s, a generic `T` used as a value)
//! stops evaluation without a report: the value is then only known when the
//! program runs, or evaluation can't reach it yet.

use cyallo_hir::hir::{
    BinaryOp, ExprKind, IfArm, ItemKind, List, LitKind, MatchArm, ParamKind, PatKind, StmtKind,
    UnaryOp,
};
use cyallo_hir::{ExprId, PatId, TypeId};
use cyallo_lexer::Span;
use rustc_hash::FxHashMap as HashMap;

use super::check::value_fits;
use super::comptime::Attempt;
use super::eval::{FUEL, Subst};
use super::{Builder, TyArg, TyId, TyKind, Written};
use crate::error::AirError;
use crate::prim::Prim;
use crate::program::FileId;
use crate::res::{DefId, Local, Res};
use dashu_int::IBig;

/// How deeply calls may nest while evaluating.
pub const MAX_CALL_DEPTH: u32 = 256;

/// The most values the arrays and tuples one evaluation builds may hold in
/// all, counting nested ones: its memory limit (Q17.5). A placeholder, as
/// the fuel is, for the host to set.
pub const MAX_VALUES: u64 = 1 << 20;

/// A value computed while checking.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// `()`.
    Unit,
    /// `true` or `false`.
    Bool(bool),
    /// An integer, with its type once something gives it one.
    Int {
        /// The value, of any size (Q44.7).
        value: IBig,
        /// Its integer type, or `None` while it is a literal's.
        ty: Option<Prim>,
    },
    /// A float.
    Float(f64),
    /// A character.
    Char(char),
    /// A type.
    Type(TyId),
    /// A tuple.
    Tuple(Vec<Value>),
    /// An array.
    Array(Vec<Value>),
}

/// Why evaluation stopped before giving a value.
#[derive(Debug)]
pub(super) enum Stop {
    /// Something it can't run: not reported.
    Cannot,
    /// The code panicked.
    Panic {
        file: FileId,
        span: Span,
        message: String,
    },
    /// It ran out of fuel, reported where evaluation started.
    Fuel,
    /// Calls nested too deeply, reported where evaluation started.
    Depth,
    /// It built more values than the memory limit allows, reported where
    /// evaluation started.
    Memory,
    /// `break`, on its way to its loop.
    Break { label: Option<String>, value: Value },
    /// `continue`, on its way to its loop.
    Continue { label: Option<String> },
    /// `return`, on its way to its routine.
    Return(Value),
}

type Eval<T = Value> = Result<T, Stop>;

/// One routine being run.
struct Frame {
    /// The routine, whose `const` parameters `args` gives.
    def: Option<DefId>,
    /// Its arguments, by position.
    args: Vec<Value>,
    /// Its locals, by binding pattern.
    locals: HashMap<(FileId, PatId), Value>,
}

/// One evaluation: a `const`, an array length, or a call.
struct Evaluator<'e, 'b> {
    b: &'e mut Builder<'b>,
    fuel: u32,
    /// The values its arrays and tuples have held, against
    /// [`MAX_VALUES`].
    values: u64,
    frames: Vec<Frame>,
}

impl Builder<'_> {
    /// The value of the `const` item `def`, evaluated once: as bytecode
    /// once checking bodies has begun and an evaluator is given (Q44),
    /// else, or where bytecode can't run it yet, by the HIR evaluator. A
    /// `const` whose value needs itself is reported.
    pub(super) fn const_value(&mut self, def: DefId) -> Option<Value> {
        if self.evaluating.contains(&def) {
            let span = self.const_span(def);
            self.report_once(AirError::ConstCycle {
                file: def.file,
                span,
            });
            return None;
        }
        if let Some(known) = self.const_values.get(&def) {
            return known.clone();
        }
        self.evaluating.push(def);
        let value = match self.const_by_bytecode(def) {
            Attempt::Ran(value) => value,
            Attempt::Fallback => {
                let mut ev = Evaluator::new(self);
                let found = ev.const_body(def);
                let span = self.const_span(def);
                self.settle(found, def.file, span)
            }
        };
        self.evaluating.pop();
        self.const_values.insert(def, value.clone());
        if let Some(value) = &value
            && !matches!(value, Value::Type(_))
            && self.table.consts.get(&def) == Some(&super::ConstClass::Value)
        {
            self.table.const_values.insert(def, value.clone());
        }
        value
    }

    /// An array length as a number, when it can be known while checking.
    pub(super) fn count(&mut self, len: Written) -> Option<u64> {
        match self.written_value(len)? {
            Value::Int { value, .. } => u64::try_from(&value).ok(),
            _ => None,
        }
    }

    /// Records in the table the number each array length and value argument
    /// of its types stands for, so that no later stage evaluates its own.
    /// One that depends on a generic parameter has no number here.
    pub(super) fn record_counts(&mut self) {
        let written: Vec<Written> = self
            .table
            .ids()
            .flat_map(|ty| match self.table.kind(ty) {
                TyKind::Array { len, .. } => vec![*len],
                TyKind::Apply { args, .. } => args
                    .iter()
                    .filter_map(|arg| match arg {
                        TyArg::Value(w) => Some(*w),
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            })
            .collect();
        for w in written {
            if let Some(n) = self.count(w) {
                self.table.counts.insert(w, n);
            }
        }
    }

    /// Evaluates the arguments of `const` parameters, which must be known
    /// while checking, into the table.
    pub(super) fn record_const_args(&mut self) {
        for (file, expr, caller, param) in std::mem::take(&mut self.const_args) {
            if let Some(&Res::Local(Local::ConstParam { def, .. })) =
                self.resolution.exprs.get(&(file, expr))
                && def == caller
            {
                continue;
            }
            let span = self.hir(file).expr(expr).span;
            let reported = self.errors.len();
            match self.written_value(Written::Expr(file, expr)) {
                Some(Value::Int { value, .. }) => {
                    if let &TyKind::Prim(ty) = self.table.kind(param)
                        && !value_fits(&value, ty)
                    {
                        // A literal alone was reported as one already.
                        if matches!(self.hir(file).expr(expr).kind, ExprKind::Lit(_)) {
                            continue;
                        }
                        self.errors.push(AirError::ConstTooLarge {
                            file,
                            span,
                            value,
                            ty: ty.name().to_owned(),
                        });
                    } else {
                        let ty = None;
                        self.table
                            .const_args
                            .insert((file, expr), Value::Int { value, ty });
                    }
                }
                Some(value) => {
                    self.table.const_args.insert((file, expr), value);
                }
                // A panic or running out of fuel says why itself.
                None if self.errors.len() > reported => {}
                None => self
                    .errors
                    .push(AirError::ConstArgumentUnknown { file, span }),
            }
        }
    }

    /// The value of something written as a type's argument or an array's
    /// length, evaluated once.
    fn written_value(&mut self, written: Written) -> Option<Value> {
        if let Written::Count(n) = written {
            return Some(Value::Int {
                value: IBig::from(n),
                ty: Some(Prim::Usize),
            });
        }
        if let Some(known) = self.written_values.get(&written) {
            return known.clone();
        }
        let mut ev = Evaluator::new(self);
        let (found, file, span) = match written {
            Written::Expr(file, expr) => {
                (ev.expr(file, expr), file, self.hir(file).expr(expr).span)
            }
            Written::Path(file, ty) => (ev.type_path(file, ty), file, self.hir(file).ty(ty).span),
            Written::Count(_) => unreachable!("handled above"),
        };
        let value = self.settle(found, file, span);
        self.written_values.insert(written, value.clone());
        value
    }

    /// Runs the type-building `fn` `def` on `args`: the type its body gives.
    /// `None` if it stops, with a report if it panicked or ran out.
    pub(super) fn run_type_fn(&mut self, def: DefId, args: &[TyArg]) -> Option<Value> {
        let mut values = Vec::with_capacity(args.len());
        for arg in args {
            values.push(match arg {
                TyArg::Ty(t) => Value::Type(*t),
                TyArg::Value(w) => self.written_value(*w)?,
                TyArg::Region(_) => Value::Unit,
            });
        }
        let span = self.routine_name_span(def);
        let mut ev = Evaluator::new(self);
        let found = ev.call_routine(def, values, span);
        self.settle(found, def.file, span)
    }

    /// Every `const` that is a value, evaluated once its body is checked:
    /// those checking didn't need earlier, so a panic or running out is
    /// reported at the `const`.
    pub(super) fn evaluate_values(&mut self) {
        for index in 0..self.program.files.len() {
            let file = FileId(crate::program::to_index(index));
            for item in self.hir(file).item_ids() {
                let def = DefId { file, item };
                if matches!(
                    self.hir(file).item(item).kind,
                    ItemKind::Const { value: Some(_), .. }
                ) && self.table.consts.get(&def) == Some(&super::ConstClass::Value)
                {
                    self.const_value(def);
                }
            }
        }
    }

    /// Every `const` whose value is a computed type, evaluated before
    /// bodies are checked, since their types use it.
    pub(super) fn evaluate_consts(&mut self) {
        for index in 0..self.program.files.len() {
            let file = FileId(crate::program::to_index(index));
            for item in self.hir(file).item_ids() {
                let def = DefId { file, item };
                if matches!(
                    self.hir(file).item(item).kind,
                    ItemKind::Const { value: Some(_), .. }
                ) && self.table.consts.get(&def) == Some(&super::ConstClass::Computed)
                    && let Some(Value::Type(t)) = self.const_value(def)
                {
                    self.table.computed.insert(def, t);
                }
            }
        }
    }

    /// Reports why `found` stopped, if that is worth reporting, and gives
    /// its value.
    fn settle(&mut self, found: Eval, file: FileId, span: Span) -> Option<Value> {
        match found {
            Ok(value) | Err(Stop::Return(value)) => Some(value),
            Err(Stop::Panic {
                file,
                span,
                message,
            }) => {
                self.report_once(AirError::EvalPanic {
                    file,
                    span,
                    message,
                });
                None
            }
            Err(Stop::Fuel) => {
                self.report_once(AirError::EvalFuel { file, span });
                None
            }
            Err(Stop::Depth) => {
                self.report_once(AirError::EvalTooDeep { file, span });
                None
            }
            Err(Stop::Memory) => {
                self.report_once(AirError::EvalMemory { file, span });
                None
            }
            Err(Stop::Cannot | Stop::Break { .. } | Stop::Continue { .. }) => None,
        }
    }

    /// Reports `error` unless the same one was reported already: a `const`
    /// used in many places panics once.
    pub(super) fn report_once(&mut self, error: AirError) {
        let key = error.place().map(|(f, s)| (f, s.start, s.end));
        if let Some(key) = key
            && !self.eval_reported.insert(key)
        {
            return;
        }
        self.errors.push(error);
    }

    pub(super) fn const_span(&self, def: DefId) -> Span {
        match self.hir(def.file).item(def.item).kind {
            ItemKind::Const { name, .. } => name.span,
            _ => Span { start: 0, end: 0 },
        }
    }

    fn routine_name_span(&self, def: DefId) -> Span {
        match self.hir(def.file).item(def.item).kind {
            ItemKind::Routine(r) => r.name.span,
            _ => Span { start: 0, end: 0 },
        }
    }
}

impl<'e, 'b> Evaluator<'e, 'b> {
    fn new(b: &'e mut Builder<'b>) -> Self {
        Self {
            b,
            fuel: FUEL,
            values: 0,
            frames: vec![Frame {
                def: None,
                args: Vec::new(),
                locals: HashMap::default(),
            }],
        }
    }

    fn frame(&mut self) -> &mut Frame {
        self.frames.last_mut().expect("there is always a frame")
    }

    fn charge(&mut self) -> Eval<()> {
        if self.fuel == 0 {
            return Err(Stop::Fuel);
        }
        self.fuel -= 1;
        Ok(())
    }

    // ---- Items ----

    /// The value of a `const` item, kept once found.
    fn const_item(&mut self, def: DefId) -> Eval {
        self.b.const_value(def).ok_or(Stop::Cannot)
    }

    /// Runs the value of the `const` item `def`.
    fn const_body(&mut self, def: DefId) -> Eval {
        let ItemKind::Const { ty, value, .. } = self.b.hir(def.file).item(def.item).kind else {
            return Err(Stop::Cannot);
        };
        let Some(value) = value else {
            return Err(Stop::Cannot);
        };
        let found = self.isolated(def.file, |ev| ev.expr(def.file, value));
        match (found, ty) {
            (Ok(v), Some(ty)) => self.fit_declared(v, def.file, ty, value),
            (other, _) => other,
        }
    }

    /// Runs `f` in a frame of its own, as a `const` is evaluated apart from
    /// whatever uses it.
    fn isolated(&mut self, _file: FileId, f: impl FnOnce(&mut Self) -> Eval) -> Eval {
        self.frames.push(Frame {
            def: None,
            args: Vec::new(),
            locals: HashMap::default(),
        });
        let found = f(self);
        self.frames.pop();
        found
    }

    /// Calls the routine `def` with `args`, at `span`.
    #[inline(never)]
    fn call_routine(&mut self, def: DefId, args: Vec<Value>, span: Span) -> Eval {
        let ItemKind::Routine(routine) = self.b.hir(def.file).item(def.item).kind else {
            return Err(Stop::Cannot);
        };
        // Only a pure routine with a body runs while checking.
        if routine.kind != cyallo_hir::hir::RoutineKind::Fn {
            return Err(Stop::Cannot);
        }
        let Some(body) = routine.body else {
            return Err(Stop::Cannot);
        };
        self.charge()?;
        if self.frames.len() > MAX_CALL_DEPTH as usize {
            return Err(Stop::Depth);
        }
        let params = self.b.hir(def.file).list(routine.params);
        if params.len() != args.len() {
            return Err(Stop::Cannot);
        }
        let mut frame = Frame {
            def: Some(def),
            args: Vec::with_capacity(args.len()),
            locals: HashMap::default(),
        };
        let mut binds = Vec::new();
        for (param, arg) in params.iter().zip(args) {
            let arg = match param.kind {
                ParamKind::Value { pat, ty } => {
                    let arg = self.fit(arg, def.file, ty, param.span)?;
                    binds.push((pat, arg.clone()));
                    arg
                }
                ParamKind::Const { ty, .. } => self.fit(arg, def.file, ty, param.span)?,
                ParamKind::Lifetime(_) => arg,
                // A method's receiver: not run while checking.
                ParamKind::SelfShort(_) | ParamKind::SelfTyped(_) => return Err(Stop::Cannot),
            };
            frame.args.push(arg);
        }
        self.frames.push(frame);
        let mut found = Ok(true);
        for (pat, arg) in binds {
            found = self.bind(def.file, pat, arg);
            if !matches!(found, Ok(true)) {
                break;
            }
        }
        let result = match found {
            Ok(true) => match self.expr(def.file, body) {
                Ok(v) | Err(Stop::Return(v)) => Ok(v),
                Err(other) => Err(other),
            },
            Ok(false) => Err(Stop::Cannot),
            Err(e) => Err(e),
        };
        self.frames.pop();
        let value = result?;
        match routine.ret {
            Some(ret) => self.fit(value, def.file, ret, span),
            None => Ok(value),
        }
    }

    // ---- Expressions ----

    /// The value of `expr`. Each kind is run by a function of its own, so
    /// this frame stays small: calls being evaluated nest through it.
    fn expr(&mut self, file: FileId, expr: ExprId) -> Eval {
        let node = *self.b.hir(file).expr(expr);
        let span = node.span;
        match node.kind {
            ExprKind::Lit(kind) => self.literal(file, span, kind, false),
            ExprKind::Paren(inner) => self.expr(file, inner),
            ExprKind::Path(_) => self.path(file, expr),
            ExprKind::Tuple(items) => self.tuple(file, expr, items),
            ExprKind::Array(items) => self.array(file, items),
            ExprKind::Repeat { value, count } => self.repeat(file, value, count),
            ExprKind::Unary { op, operand } => self.unary_expr(file, span, op, operand),
            ExprKind::Binary { first, rest } => self.binary_expr(file, span, first, rest),
            ExprKind::Assign { op, place, value } => self.assign(file, span, op, place, value),
            ExprKind::Cast { kind, value, ty } => self.cast_expr(file, span, kind, value, ty),
            ExprKind::Call { callee, args } => self.call(file, span, callee, args),
            ExprKind::TupleIndex { base, index, .. } => self.tuple_index(file, base, index),
            ExprKind::Index { base, index } => self.index(file, span, base, index),
            ExprKind::If { arms, otherwise } => self.if_expr(file, arms, otherwise),
            ExprKind::Match { scrutinee, arms } => self.match_expr(file, scrutinee, arms),
            ExprKind::Block {
                label, stmts, tail, ..
            } => self.labeled_block(file, label, stmts, tail),
            ExprKind::Loop { label, body } => self.loop_expr(file, label, body),
            ExprKind::Break { label, value } => self.break_expr(file, label, value),
            ExprKind::Continue { label } => Err(Stop::Continue {
                label: label.map(|l| self.text(file, l.span)),
            }),
            ExprKind::Return(value) => self.return_expr(file, value),
            ExprKind::Type(ty) => self.type_expr(file, ty),
            _ => Err(Stop::Cannot),
        }
    }

    #[inline(never)]
    fn tuple(&mut self, file: FileId, expr: ExprId, items: List<ExprId>) -> Eval {
        let items = self.b.hir(file).list(items);
        if items.is_empty() {
            return Ok(Value::Unit);
        }
        // `(i32, u8)` is a type.
        if let Some(t) = self.b.expr_type(file, expr)
            && self.frame_free()
        {
            return Ok(Value::Type(t));
        }
        self.alloc(items.len() as u64)?;
        Ok(Value::Tuple(self.exprs(file, items)?))
    }

    #[inline(never)]
    fn array(&mut self, file: FileId, items: List<ExprId>) -> Eval {
        let items = self.b.hir(file).list(items);
        self.alloc(items.len() as u64)?;
        Ok(Value::Array(self.exprs(file, items)?))
    }

    #[inline(never)]
    fn repeat(&mut self, file: FileId, value: ExprId, count: ExprId) -> Eval {
        let value = self.expr(file, value)?;
        let n = self.int(file, count)?;
        let Ok(n) = u64::try_from(n) else {
            return Err(Stop::Cannot);
        };
        // Each copy holds as many values as the one repeated.
        self.alloc(n.saturating_mul(value_size(&value)))?;
        Ok(Value::Array(vec![value; n as usize]))
    }

    /// Counts `n` more values against the memory limit.
    fn alloc(&mut self, n: u64) -> Eval<()> {
        self.values = self.values.saturating_add(n);
        if self.values > MAX_VALUES {
            return Err(Stop::Memory);
        }
        Ok(())
    }

    #[inline(never)]
    fn unary_expr(&mut self, file: FileId, span: Span, op: UnaryOp, operand: ExprId) -> Eval {
        let value = self.expr(file, operand)?;
        self.unary(file, span, op, value)
    }

    #[inline(never)]
    fn binary_expr(
        &mut self,
        file: FileId,
        span: Span,
        first: ExprId,
        rest: List<cyallo_hir::hir::BinaryTerm>,
    ) -> Eval {
        let rest = self.b.hir(file).list(rest);
        let mut acc = self.expr(file, first)?;
        for term in rest {
            // `&&` and `||` stop early.
            match (term.op, &acc) {
                (BinaryOp::And, Value::Bool(false)) | (BinaryOp::Or, Value::Bool(true)) => {
                    continue;
                }
                _ => {}
            }
            let right = self.expr(file, term.operand)?;
            acc = self.binary(file, span, term.op, acc, right)?;
        }
        Ok(acc)
    }

    #[inline(never)]
    fn assign(
        &mut self,
        file: FileId,
        span: Span,
        op: cyallo_hir::hir::AssignOp,
        place: ExprId,
        value: ExprId,
    ) -> Eval {
        let key = self.local_place(file, place).ok_or(Stop::Cannot)?;
        let right = self.expr(file, value)?;
        let new = match assign_binary(op) {
            None => right,
            Some(op) => {
                let old = self.frame().locals.get(&key).cloned().ok_or(Stop::Cannot)?;
                self.binary(file, span, op, old, right)?
            }
        };
        self.frame().locals.insert(key, new);
        Ok(Value::Unit)
    }

    #[inline(never)]
    fn cast_expr(
        &mut self,
        file: FileId,
        span: Span,
        kind: cyallo_hir::hir::CastKind,
        value: ExprId,
        ty: TypeId,
    ) -> Eval {
        if kind != cyallo_hir::hir::CastKind::As {
            return Err(Stop::Cannot);
        }
        let value = self.expr(file, value)?;
        self.cast(file, span, value, ty)
    }

    #[inline(never)]
    fn tuple_index(&mut self, file: FileId, base: ExprId, index: u32) -> Eval {
        match self.expr(file, base)? {
            Value::Tuple(items) => items.get(index as usize).cloned().ok_or(Stop::Cannot),
            _ => Err(Stop::Cannot),
        }
    }

    #[inline(never)]
    fn index(&mut self, file: FileId, span: Span, base: ExprId, index: ExprId) -> Eval {
        let base = self.expr(file, base)?;
        let at = self.int(file, index)?;
        let Value::Array(items) = base else {
            return Err(Stop::Cannot);
        };
        match usize::try_from(at).ok().and_then(|i| items.get(i)) {
            Some(v) => Ok(v.clone()),
            None => Err(Stop::Panic {
                file,
                span,
                message: format!(
                    "index out of bounds: the length is {} but the index is {at}",
                    items.len()
                ),
            }),
        }
    }

    #[inline(never)]
    fn labeled_block(
        &mut self,
        file: FileId,
        label: Option<cyallo_hir::hir::Label>,
        stmts: List<cyallo_hir::StmtId>,
        tail: Option<ExprId>,
    ) -> Eval {
        let found = self.block(file, stmts, tail);
        match (found, label) {
            (
                Err(Stop::Break {
                    label: Some(l),
                    value,
                }),
                Some(mine),
            ) if l == self.text(file, mine.span) => Ok(value),
            (other, _) => other,
        }
    }

    #[inline(never)]
    fn loop_expr(
        &mut self,
        file: FileId,
        label: Option<cyallo_hir::hir::Label>,
        body: ExprId,
    ) -> Eval {
        let mine = label.map(|l| self.text(file, l.span));
        loop {
            self.charge()?;
            match self.expr(file, body) {
                Ok(_) => {}
                Err(Stop::Break { label, value }) if label.is_none() || label == mine => {
                    return Ok(value);
                }
                Err(Stop::Continue { label }) if label.is_none() || label == mine => {}
                Err(other) => return Err(other),
            }
        }
    }

    #[inline(never)]
    fn break_expr(
        &mut self,
        file: FileId,
        label: Option<cyallo_hir::hir::Label>,
        value: Option<ExprId>,
    ) -> Eval {
        let value = match value {
            Some(v) => self.expr(file, v)?,
            None => Value::Unit,
        };
        Err(Stop::Break {
            label: label.map(|l| self.text(file, l.span)),
            value,
        })
    }

    #[inline(never)]
    fn return_expr(&mut self, file: FileId, value: Option<ExprId>) -> Eval {
        let value = match value {
            Some(v) => self.expr(file, v)?,
            None => Value::Unit,
        };
        Err(Stop::Return(value))
    }

    #[inline(never)]
    fn type_expr(&mut self, file: FileId, ty: TypeId) -> Eval {
        let t = self.b.ty(file, ty);
        Ok(Value::Type(self.put_args(t)))
    }

    fn exprs(&mut self, file: FileId, items: &[ExprId]) -> Eval<Vec<Value>> {
        items.iter().map(|&e| self.expr(file, e)).collect()
    }

    /// An integer, for an index or a count.
    fn int(&mut self, file: FileId, expr: ExprId) -> Eval<i128> {
        match self.expr(file, expr)? {
            Value::Int { value, .. } => small(&value),
            _ => Err(Stop::Cannot),
        }
    }

    /// True when no routine is running, so a type written here has no
    /// parameter to put in.
    fn frame_free(&self) -> bool {
        self.frames.last().is_some_and(|f| f.def.is_none())
    }

    fn text(&self, file: FileId, span: Span) -> String {
        let bytes = self.b.program.file(file).source.bytes();
        String::from_utf8_lossy(&bytes[span.start as usize..span.end as usize]).into_owned()
    }

    fn literal(&mut self, file: FileId, span: Span, kind: LitKind, negative: bool) -> Eval {
        let text = self.text(file, span).replace('_', "");
        let sign = if negative { -1 } else { 1 };
        match kind {
            LitKind::Bool(b) => Ok(Value::Bool(b)),
            LitKind::Int => {
                let ty = super::check::suffix(&text);
                let mut body = text.as_str();
                if let Some(s) = ty {
                    body = &body[..body.len() - s.name().len()];
                }
                let (radix, digits) = if let Some(d) = body.strip_prefix("0x") {
                    (16, d)
                } else if let Some(d) = body.strip_prefix("0o") {
                    (8, d)
                } else if let Some(d) = body.strip_prefix("0b") {
                    (2, d)
                } else {
                    (10, body)
                };
                let value = IBig::from_str_radix(digits, radix).map_err(|_| Stop::Cannot)?;
                let value = value * IBig::from(sign);
                if let Some(t) = ty
                    && t.is_float()
                {
                    return Ok(Value::Float(value.to_f64().value()));
                }
                Ok(Value::Int { value, ty })
            }
            LitKind::Float => {
                let ty = super::check::suffix(&text);
                let body = match ty {
                    Some(s) => &text[..text.len() - s.name().len()],
                    None => text.as_str(),
                };
                let value: f64 = body.parse().map_err(|_| Stop::Cannot)?;
                Ok(Value::Float(if negative { -value } else { value }))
            }
            LitKind::Char => {
                let inner = text
                    .strip_prefix('\'')
                    .and_then(|t| t.strip_suffix('\''))
                    .ok_or(Stop::Cannot)?;
                let mut chars = inner.chars();
                match (chars.next(), chars.next()) {
                    (Some(c), None) if c != '\\' => Ok(Value::Char(c)),
                    _ => Err(Stop::Cannot),
                }
            }
            _ => Err(Stop::Cannot),
        }
    }

    fn path(&mut self, file: FileId, expr: ExprId) -> Eval {
        let res = self.b.resolution.exprs.get(&(file, expr)).copied();
        match res {
            Some(Res::Local(Local::Binding { file: f, pat })) => {
                let key = (f, self.representative(f, pat));
                self.frame().locals.get(&key).cloned().ok_or(Stop::Cannot)
            }
            Some(Res::Local(Local::ConstParam { def, index })) => {
                let frame = self.frames.last().ok_or(Stop::Cannot)?;
                if frame.def != Some(def) {
                    return Err(Stop::Cannot);
                }
                frame.args.get(index as usize).cloned().ok_or(Stop::Cannot)
            }
            Some(Res::Primitive(_)) => match self.b.expr_type(file, expr) {
                Some(t) => Ok(Value::Type(t)),
                None => Err(Stop::Cannot),
            },
            Some(Res::Def(def)) => match self.b.hir(def.file).item(def.item).kind {
                ItemKind::Const { .. } => match self.b.const_class(def) {
                    super::ConstClass::Value | super::ConstClass::Computed => self.const_item(def),
                    _ => match self.b.expr_type(file, expr) {
                        Some(t) => Ok(Value::Type(t)),
                        None => Err(Stop::Cannot),
                    },
                },
                _ => Err(Stop::Cannot),
            },
            _ => Err(Stop::Cannot),
        }
    }

    /// The value of a path written where a type could be, as `N` in `[N]u8`.
    fn type_path(&mut self, file: FileId, ty: TypeId) -> Eval {
        match self.b.resolution.types.get(&(file, ty)).copied() {
            Some(Res::Def(def)) => self.const_item(def),
            _ => Err(Stop::Cannot),
        }
    }

    /// The binding that stands for `pat` and the others of its or-pattern.
    fn representative(&self, file: FileId, pat: PatId) -> PatId {
        self.b
            .resolution
            .alternatives
            .get(&(file, pat))
            .copied()
            .unwrap_or(pat)
    }

    /// The local an assignment writes to.
    fn local_place(&self, file: FileId, place: ExprId) -> Option<(FileId, PatId)> {
        match self.b.resolution.exprs.get(&(file, place)) {
            Some(&Res::Local(Local::Binding { file: f, pat })) => {
                Some((f, self.representative(f, pat)))
            }
            _ => None,
        }
    }

    #[inline(never)]
    fn call(
        &mut self,
        file: FileId,
        span: Span,
        callee: ExprId,
        args: cyallo_hir::hir::List<ExprId>,
    ) -> Eval {
        let Some(&Res::Def(def)) = self.b.resolution.exprs.get(&(file, callee)) else {
            return Err(Stop::Cannot);
        };
        if !matches!(
            self.b.hir(def.file).item(def.item).kind,
            ItemKind::Routine(_)
        ) {
            return Err(Stop::Cannot);
        }
        let args = self.b.hir(file).list(args);
        let values = self.exprs(file, args)?;
        // A type-building call is a type, which the type table expands.
        if self.b.builds_type(def) {
            let mut ty_args = Vec::with_capacity(values.len());
            for v in values {
                ty_args.push(match v {
                    Value::Type(t) => TyArg::Ty(t),
                    Value::Int { value, .. } => match u32::try_from(&value) {
                        Ok(n) => TyArg::Value(Written::Count(n)),
                        Err(_) => return Err(Stop::Cannot),
                    },
                    _ => return Err(Stop::Cannot),
                });
            }
            let t = self.b.table.intern(TyKind::Apply { def, args: ty_args });
            return Ok(Value::Type(t));
        }
        self.call_routine(def, values, span)
    }

    /// A type written inside a running routine, with its `const`
    /// parameters put in.
    fn put_args(&mut self, ty: TyId) -> TyId {
        let Some(frame) = self.frames.last() else {
            return ty;
        };
        let Some(def) = frame.def else {
            return ty;
        };
        let args: Vec<TyArg> = frame
            .args
            .iter()
            .map(|v| match v {
                Value::Type(t) => TyArg::Ty(*t),
                Value::Int { value, .. } => match u32::try_from(value) {
                    Ok(n) => TyArg::Value(Written::Count(n)),
                    Err(_) => TyArg::Ty(ty),
                },
                _ => TyArg::Ty(ty),
            })
            .collect();
        let subst = Subst::new(self.b, def, &args);
        self.b.subst(&subst, ty)
    }

    // ---- Control ----

    #[inline(never)]
    fn block(
        &mut self,
        file: FileId,
        stmts: cyallo_hir::hir::List<cyallo_hir::StmtId>,
        tail: Option<ExprId>,
    ) -> Eval {
        let stmts = self.b.hir(file).list(stmts);
        for &stmt in stmts {
            match self.b.hir(file).stmt(stmt).kind {
                StmtKind::Empty | StmtKind::Item(_) => {}
                StmtKind::Expr { expr, .. } => {
                    self.expr(file, expr)?;
                }
                StmtKind::Let {
                    pat,
                    ty,
                    init,
                    otherwise,
                } => {
                    let Some(init) = init else {
                        return Err(Stop::Cannot);
                    };
                    let mut value = self.expr(file, init)?;
                    if let Some(ty) = ty {
                        value = self.fit_declared(value, file, ty, init)?;
                    }
                    if !self.bind(file, pat, value)? {
                        return match otherwise {
                            Some(e) => self.expr(file, e),
                            None => Err(Stop::Cannot),
                        };
                    }
                }
                StmtKind::Error => return Err(Stop::Cannot),
            }
        }
        match tail {
            Some(t) => self.expr(file, t),
            None => Ok(Value::Unit),
        }
    }

    #[inline(never)]
    fn if_expr(&mut self, file: FileId, arms: List<IfArm>, otherwise: Option<ExprId>) -> Eval {
        let arms = self.b.hir(file).list(arms);
        for arm in arms {
            if self.cond(file, arm.cond)? {
                return self.expr(file, arm.then);
            }
        }
        match otherwise {
            Some(e) => self.expr(file, e),
            None => Ok(Value::Unit),
        }
    }

    /// A condition: a `bool`, or `let pat = value`.
    fn cond(&mut self, file: FileId, cond: ExprId) -> Eval<bool> {
        if let ExprKind::Let { pat, scrutinee } = self.b.hir(file).expr(cond).kind {
            let value = self.expr(file, scrutinee)?;
            return self.bind(file, pat, value);
        }
        match self.expr(file, cond)? {
            Value::Bool(b) => Ok(b),
            _ => Err(Stop::Cannot),
        }
    }

    #[inline(never)]
    fn match_expr(&mut self, file: FileId, scrutinee: ExprId, arms: List<MatchArm>) -> Eval {
        let value = self.expr(file, scrutinee)?;
        let arms = self.b.hir(file).list(arms);
        for arm in arms {
            if !self.bind(file, arm.pat, value.clone())? {
                continue;
            }
            if let Some(guard) = arm.guard
                && !self.cond(file, guard)?
            {
                continue;
            }
            return self.expr(file, arm.body);
        }
        // Checking makes a `match` exhaustive; a value no arm takes here is
        // one evaluation doesn't understand.
        Err(Stop::Cannot)
    }

    /// Matches `value` against `pat`, binding its names. False if it
    /// doesn't match.
    fn bind(&mut self, file: FileId, pat: PatId, value: Value) -> Eval<bool> {
        let node = *self.b.hir(file).pat(pat);
        match node.kind {
            PatKind::Wild => Ok(true),
            PatKind::Paren(inner) => self.bind(file, inner, value),
            PatKind::Binding { sub, .. } => {
                // A bare name that names a `const` compares with it.
                if let Some(&Res::Def(def)) = self.b.resolution.pats.get(&(file, pat)) {
                    return Ok(self.const_item(def)? == value);
                }
                if let Some(sub) = sub
                    && !self.bind(file, sub, value.clone())?
                {
                    return Ok(false);
                }
                let key = (file, self.representative(file, pat));
                self.frame().locals.insert(key, value);
                Ok(true)
            }
            PatKind::Lit { negative, kind } => {
                let lit = self.literal(file, node.span, kind, negative)?;
                Ok(same(&lit, &value))
            }
            PatKind::Range { kind, start, end } => {
                let start = match start {
                    Some(p) => Some(self.pat_value(file, p)?),
                    None => None,
                };
                let end = match end {
                    Some(p) => Some(self.pat_value(file, p)?),
                    None => None,
                };
                let at = order_key(&value).ok_or(Stop::Cannot)?;
                let above = start.is_none_or(|s| s <= at);
                let below = end.is_none_or(|e| match kind {
                    cyallo_hir::hir::RangeKind::Inclusive => at <= e,
                    cyallo_hir::hir::RangeKind::HalfOpen => at < e,
                });
                Ok(above && below)
            }
            PatKind::Tuple(elems) => {
                let elems = self.b.hir(file).list(elems);
                let Value::Tuple(items) = value else {
                    return Err(Stop::Cannot);
                };
                if elems.len() != items.len()
                    || elems
                        .iter()
                        .any(|&p| matches!(self.b.hir(file).pat(p).kind, PatKind::Rest))
                {
                    return Err(Stop::Cannot);
                }
                for (&p, v) in elems.iter().zip(items) {
                    if !self.bind(file, p, v)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            PatKind::Or(alternatives) => {
                let alternatives = self.b.hir(file).list(alternatives);
                for &p in alternatives {
                    if self.bind(file, p, value.clone())? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            _ => Err(Stop::Cannot),
        }
    }

    /// The number or character a range pattern's end is.
    fn pat_value(&mut self, file: FileId, pat: PatId) -> Eval<i128> {
        let node = *self.b.hir(file).pat(pat);
        let PatKind::Lit { negative, kind } = node.kind else {
            return Err(Stop::Cannot);
        };
        let value = self.literal(file, node.span, kind, negative)?;
        order_key(&value).ok_or(Stop::Cannot)
    }

    // ---- Operators ----

    fn unary(&mut self, file: FileId, span: Span, op: UnaryOp, value: Value) -> Eval {
        match (op, value) {
            (UnaryOp::Neg, Value::Int { value, ty }) => {
                let negated = small(&value)?.checked_neg().ok_or(Stop::Cannot)?;
                self.typed_int(file, span, negated, ty, "negate")
            }
            (UnaryOp::Neg, Value::Float(f)) => Ok(Value::Float(-f)),
            (UnaryOp::Not, Value::Bool(b)) => Ok(Value::Bool(!b)),
            // `&T` of a type is a reference type (S38).
            (op @ (UnaryOp::Ref | UnaryOp::RefMut), Value::Type(t)) => {
                Ok(Value::Type(self.b.table.intern(TyKind::Ref {
                    region: super::Region::Elided,
                    mutable: op == UnaryOp::RefMut,
                    inner: t,
                })))
            }
            (UnaryOp::Not, Value::Int { value, ty: Some(t) }) => {
                let value = small(&value)?;
                let bits = t.bits();
                let flipped = if t.is_signed() {
                    !value
                } else {
                    !value & ((1i128 << bits.min(127)) - 1)
                };
                Ok(Value::Int {
                    value: IBig::from(flipped),
                    ty: Some(t),
                })
            }
            _ => Err(Stop::Cannot),
        }
    }

    fn binary(
        &mut self,
        file: FileId,
        span: Span,
        op: BinaryOp,
        left: Value,
        right: Value,
    ) -> Eval {
        use BinaryOp as B;
        match (left, right) {
            (Value::Int { value: a, ty: ta }, Value::Int { value: b, ty: tb }) => {
                // The HIR evaluator's arithmetic stays within `i128`; an
                // `Int` past it runs as bytecode (Q44.7).
                let (a, b) = (small(&a)?, small(&b)?);
                let ty = ta.or(tb);
                let (found, verb) = match op {
                    B::Add => (a.checked_add(b), "add"),
                    B::Sub => (a.checked_sub(b), "subtract"),
                    B::Mul => (a.checked_mul(b), "multiply"),
                    B::Div | B::Rem if b == 0 => {
                        return Err(Stop::Panic {
                            file,
                            span,
                            message: if op == B::Div {
                                "attempt to divide by zero".to_owned()
                            } else {
                                "attempt to calculate the remainder with a divisor of zero"
                                    .to_owned()
                            },
                        });
                    }
                    B::Div => (a.checked_div(b), "divide"),
                    B::Rem => (a.checked_rem(b), "calculate the remainder"),
                    B::Shl | B::Shr => {
                        let bits = ty.map_or(128, Prim::bits);
                        let Ok(shift) = u32::try_from(b) else {
                            return self.overflow(file, span, "shift");
                        };
                        if shift >= bits {
                            return self.overflow(file, span, "shift");
                        }
                        if op == B::Shl {
                            (a.checked_shl(shift), "shift left")
                        } else {
                            (a.checked_shr(shift), "shift right")
                        }
                    }
                    B::BitAnd => (Some(a & b), "and"),
                    B::BitOr => (Some(a | b), "or"),
                    B::BitXor => (Some(a ^ b), "xor"),
                    B::Eq => return Ok(Value::Bool(a == b)),
                    B::Ne => return Ok(Value::Bool(a != b)),
                    B::Lt => return Ok(Value::Bool(a < b)),
                    B::Le => return Ok(Value::Bool(a <= b)),
                    B::Gt => return Ok(Value::Bool(a > b)),
                    B::Ge => return Ok(Value::Bool(a >= b)),
                    B::And | B::Or => return Err(Stop::Cannot),
                };
                match found {
                    Some(v) => self.typed_int(file, span, v, ty, verb),
                    None => self.overflow(file, span, verb),
                }
            }
            (Value::Float(a), Value::Float(b)) => float_op(op, a, b),
            (Value::Float(a), Value::Int { value, ty: None }) => {
                float_op(op, a, value.to_f64().value())
            }
            (Value::Int { value, ty: None }, Value::Float(b)) => {
                float_op(op, value.to_f64().value(), b)
            }
            (Value::Bool(a), Value::Bool(b)) => Ok(Value::Bool(match op {
                B::Eq => a == b,
                B::Ne => a != b,
                B::And | B::BitAnd => a && b,
                B::Or | B::BitOr => a || b,
                B::BitXor => a ^ b,
                _ => return Err(Stop::Cannot),
            })),
            (Value::Char(a), Value::Char(b)) => compare(op, a.cmp(&b)),
            (Value::Type(a), Value::Type(b)) => {
                let equal = self.same_type(a, b)?;
                match op {
                    B::Eq => Ok(Value::Bool(equal)),
                    B::Ne => Ok(Value::Bool(!equal)),
                    _ => Err(Stop::Cannot),
                }
            }
            (a @ (Value::Tuple(_) | Value::Array(_) | Value::Unit), b) => match op {
                B::Eq => Ok(Value::Bool(a == b)),
                B::Ne => Ok(Value::Bool(a != b)),
                _ => Err(Stop::Cannot),
            },
            _ => Err(Stop::Cannot),
        }
    }

    fn overflow(&self, file: FileId, span: Span, verb: &str) -> Eval {
        Err(Stop::Panic {
            file,
            span,
            message: format!("attempt to {verb} with overflow"),
        })
    }

    /// `value` as an integer of type `ty`, panicking if it doesn't fit.
    fn typed_int(
        &self,
        file: FileId,
        span: Span,
        value: i128,
        ty: Option<Prim>,
        verb: &str,
    ) -> Eval {
        match ty {
            Some(t) if !int_fits(value, t) => self.overflow(file, span, verb),
            _ => Ok(Value::Int {
                value: IBig::from(value),
                ty,
            }),
        }
    }

    /// True if two types are the same; stops when that depends on a
    /// generic parameter.
    fn same_type(&mut self, a: TyId, b: TyId) -> Eval<bool> {
        let a = self.unalias(a);
        let b = self.unalias(b);
        if a == b {
            return Ok(true);
        }
        if self.open(a) || self.open(b) {
            return Err(Stop::Cannot);
        }
        Ok(false)
    }

    /// What an alias call or a computed `const` stands for.
    fn unalias(&self, mut ty: TyId) -> TyId {
        for _ in 0..super::MAX_NESTING {
            match self.b.table.expansions.get(&ty) {
                Some(super::Expansion::Alias(t)) => ty = *t,
                _ => match self.b.table.kind(ty) {
                    TyKind::Const(def) => match self.b.table.computed.get(def) {
                        Some(&t) => ty = t,
                        None => return ty,
                    },
                    _ => return ty,
                },
            }
        }
        ty
    }

    /// True if `ty` holds something only known later: a generic
    /// parameter, a type not evaluated, or a call that stopped.
    fn open(&self, ty: TyId) -> bool {
        let kind = self.b.table.kind(ty);
        match kind {
            TyKind::Param { .. }
            | TyKind::ConstParam { .. }
            | TyKind::SelfTy
            | TyKind::Deferred(..)
            | TyKind::Const(_)
            | TyKind::Var(_)
            | TyKind::Unknown
            | TyKind::Error => true,
            TyKind::Apply { args, .. } => {
                args.iter().any(|a| !matches!(a, TyArg::Ty(_)))
                    || super::eval::children(kind).any(|t| self.open(t))
            }
            other => super::eval::children(other).any(|t| self.open(t)),
        }
    }

    /// `value as T`, between numbers.
    fn cast(&mut self, file: FileId, span: Span, value: Value, ty: TypeId) -> Eval {
        let target = self.b.ty(file, ty);
        let TyKind::Prim(p) = *self.b.table.kind(target) else {
            return Err(Stop::Cannot);
        };
        match value {
            Value::Int { value, .. } if p.is_int() => Ok(Value::Int {
                value: IBig::from(wrap(small(&value)?, p)),
                ty: Some(p),
            }),
            Value::Int { value, .. } if p.is_float() => Ok(Value::Float(value.to_f64().value())),
            // Rust's `as` from a float saturates, and `NaN` gives 0.
            Value::Float(f) if p.is_int() => {
                let (lo, hi) = int_range(p);
                let v = if f.is_nan() {
                    0
                } else {
                    (f as i128).clamp(lo, hi)
                };
                Ok(Value::Int {
                    value: IBig::from(v),
                    ty: Some(p),
                })
            }
            Value::Float(f) if p.is_float() => Ok(Value::Float(if p == Prim::F32 {
                f64::from(f as f32)
            } else {
                f
            })),
            Value::Bool(b) if p.is_int() => Ok(Value::Int {
                value: IBig::from(u8::from(b)),
                ty: Some(p),
            }),
            Value::Char(c) if p.is_int() => Ok(Value::Int {
                value: IBig::from(wrap(i128::from(u32::from(c)), p)),
                ty: Some(p),
            }),
            _ => {
                let _ = span;
                Err(Stop::Cannot)
            }
        }
    }

    /// `value` given the declared type `ty`: an integer takes the type,
    /// and panics if it doesn't fit. A literal that doesn't fit was
    /// reported by checking, so it only stops.
    fn fit_declared(&mut self, value: Value, file: FileId, ty: TypeId, init: ExprId) -> Eval {
        let literal = matches!(self.b.hir(file).expr(init).kind, ExprKind::Lit(_));
        let span = self.b.hir(file).expr(init).span;
        match self.fit(value, file, ty, span) {
            Err(Stop::Panic { .. }) if literal => Err(Stop::Cannot),
            other => other,
        }
    }

    /// `value` given the type `ty`, written in `file`.
    fn fit(&mut self, value: Value, file: FileId, ty: TypeId, span: Span) -> Eval {
        let target = self.b.ty(file, ty);
        let TyKind::Prim(p) = *self.b.table.kind(target) else {
            return Ok(value);
        };
        match value {
            Value::Int { value, .. } if p.is_int() => {
                if value_fits(&value, p) {
                    Ok(Value::Int { value, ty: Some(p) })
                } else {
                    Err(Stop::Panic {
                        file,
                        span,
                        message: format!("{value} doesn't fit in `{p}`"),
                    })
                }
            }
            Value::Int { value, .. } if p.is_float() => Ok(Value::Float(value.to_f64().value())),
            other => Ok(other),
        }
    }
}

/// The operator a compound assignment applies; `None` for `=`.
fn assign_binary(op: cyallo_hir::hir::AssignOp) -> Option<BinaryOp> {
    use cyallo_hir::hir::AssignOp as A;
    Some(match op {
        A::Assign => return None,
        A::Add => BinaryOp::Add,
        A::Sub => BinaryOp::Sub,
        A::Mul => BinaryOp::Mul,
        A::Div => BinaryOp::Div,
        A::Rem => BinaryOp::Rem,
        A::BitAnd => BinaryOp::BitAnd,
        A::BitOr => BinaryOp::BitOr,
        A::BitXor => BinaryOp::BitXor,
        A::Shl => BinaryOp::Shl,
        A::Shr => BinaryOp::Shr,
    })
}

/// How many values `value` holds, itself and every one inside it.
fn value_size(value: &Value) -> u64 {
    match value {
        Value::Tuple(items) | Value::Array(items) => {
            items.iter().map(value_size).fold(1, u64::saturating_add)
        }
        _ => 1,
    }
}

/// A number or character as a key to order range patterns by.
fn order_key(value: &Value) -> Option<i128> {
    match value {
        Value::Int { value, .. } => i128::try_from(value).ok(),
        Value::Char(c) => Some(i128::from(u32::from(*c))),
        _ => None,
    }
}

/// True if a pattern's literal and a value are equal, whatever type the
/// literal had.
fn same(lit: &Value, value: &Value) -> bool {
    match (lit, value) {
        (Value::Int { value: a, .. }, Value::Int { value: b, .. }) => a == b,
        (a, b) => a == b,
    }
}

fn compare(op: BinaryOp, ord: std::cmp::Ordering) -> Eval {
    use std::cmp::Ordering::{Equal, Greater, Less};
    Ok(Value::Bool(match op {
        BinaryOp::Eq => ord == Equal,
        BinaryOp::Ne => ord != Equal,
        BinaryOp::Lt => ord == Less,
        BinaryOp::Le => ord != Greater,
        BinaryOp::Gt => ord == Greater,
        BinaryOp::Ge => ord != Less,
        _ => return Err(Stop::Cannot),
    }))
}

fn float_op(op: BinaryOp, a: f64, b: f64) -> Eval {
    Ok(match op {
        BinaryOp::Add => Value::Float(a + b),
        BinaryOp::Sub => Value::Float(a - b),
        BinaryOp::Mul => Value::Float(a * b),
        BinaryOp::Div => Value::Float(a / b),
        BinaryOp::Rem => Value::Float(a % b),
        BinaryOp::Eq => Value::Bool(a == b),
        BinaryOp::Ne => Value::Bool(a != b),
        BinaryOp::Lt => Value::Bool(a < b),
        BinaryOp::Le => Value::Bool(a <= b),
        BinaryOp::Gt => Value::Bool(a > b),
        BinaryOp::Ge => Value::Bool(a >= b),
        _ => return Err(Stop::Cannot),
    })
}

/// The smallest and largest value of an integer type. `u128`'s top half
/// is beyond `i128`, which holds every value here.
fn int_range(ty: Prim) -> (i128, i128) {
    let bits = ty.bits();
    if ty.is_signed() {
        if bits == 128 {
            (i128::MIN, i128::MAX)
        } else {
            (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1)
        }
    } else if bits == 128 {
        (0, i128::MAX)
    } else {
        (0, (1i128 << bits) - 1)
    }
}

/// `value` as an `i128`, the most the HIR evaluator's arithmetic holds.
fn small(value: &IBig) -> Eval<i128> {
    i128::try_from(value).map_err(|_| Stop::Cannot)
}

fn int_fits(value: i128, ty: Prim) -> bool {
    let (lo, hi) = int_range(ty);
    (lo..=hi).contains(&value)
}

/// `value` cut to `ty`'s width, as `as` does.
fn wrap(value: i128, ty: Prim) -> i128 {
    let bits = ty.bits();
    if bits >= 128 {
        return value;
    }
    let mask = (1i128 << bits) - 1;
    let low = value & mask;
    if ty.is_signed() && low >= 1i128 << (bits - 1) {
        low - (1i128 << bits)
    } else {
        low
    }
}
