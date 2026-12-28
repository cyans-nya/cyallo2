//! The values written in types, array lengths and value arguments: each
//! checked as an expression of the type its place gives before anything
//! reads it, then evaluated, and recorded for later stages (Q44.8,
//! Q44.10). One a type-building `fn` computes from its parameters is
//! evaluated for each call's arguments.

use cyallo_hir::ExprId;
use cyallo_hir::hir::{ExprKind, ItemKind, LitKind, UnaryOp};
use cyallo_lexer::Span;
use cyallo_lexer::number::IntLiteral;
use dashu_int::IBig;

use super::comptime::{Arg, ArgValue, ConstValue, Outcome, Target, Value};
use super::{AppliedId, Builder, ParamSig, Slot, TyArg, TyId, TyKind, Written};
use crate::error::AirError;
use crate::literal;
use crate::prim::Prim;
use crate::program::FileId;
use crate::res::{DefId, Local, Res};

impl Builder<'_> {
    /// Records in the table the value each array length and value argument
    /// of its types stands for, so that no later stage evaluates its own;
    /// one that is a parameter of the code it is in has none, since each
    /// instance has its own. Last, every value argument or length not known
    /// with nothing reported why is reported where it is written: none is
    /// left unknown in silence.
    pub(super) fn record_values(&mut self) {
        self.check_all_written();
        let usize_ty = self.table.intern(TyKind::Prim(Prim::Usize));
        // Once per program: the loop below interns types, which the table
        // can't do while it is iterated.
        let ids: Vec<TyId> = self.table.ids().collect();
        let mut written: Vec<(Written, TyId)> = Vec::new();
        for ty in ids {
            match self.table.kind(ty).clone() {
                TyKind::Array { len, .. } => written.push((len, usize_ty)),
                TyKind::InRange { base, start, end } => {
                    written.extend([start, end].into_iter().flatten().map(|end| (end, base)));
                }
                TyKind::Apply { def, args } => {
                    for (i, arg) in args.iter().enumerate() {
                        if let TyArg::Value(w) = arg {
                            written.push((*w, self.arg_ty(def, i)));
                        }
                    }
                }
                _ => {}
            }
        }
        // Each expression an expansion evaluated for its call, wherever
        // it ended up.
        let unknown = self.table.intern(TyKind::Unknown);
        written.extend(
            self.table
                .all_applied()
                .map(|(id, _)| (Written::Applied(id), unknown)),
        );
        for (w, ty) in written {
            if let ArgValue::Known(value) = self.arg_value(w, ty) {
                self.record_value(w, value);
            }
        }
        let mut unexplained: Vec<Written> = self.unexplained.drain().collect();
        unexplained.sort_by_key(|&w| {
            self.written_at(w)
                .map_or((u32::MAX, 0), |(file, span)| (file.0, span.start))
        });
        for w in unexplained {
            let Some((file, span)) = self.written_at(w) else {
                continue;
            };
            self.report_once(AirError::ConstArgumentUnknown { file, span });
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
            // Checking the call checked the argument against the parameter,
            // a value that doesn't fit included.
            match self.expr_value(file, expr, Some(caller), param) {
                Some(Value::Int { value, .. }) => {
                    let ty = None;
                    self.table
                        .const_args
                        .insert((file, expr), Value::Int { value, ty });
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
    /// length, of type `expected`, evaluated once, after it checks as one.
    pub(super) fn written_value(&mut self, written: Written, expected: TyId) -> Option<Value> {
        if let Some(known) = self.written_values.get(&written) {
            return known.clone();
        }
        if !self.check_written(written) {
            self.written_values.insert(written, None);
            return None;
        }
        // Computed from a routine's parameters: known only for a call's
        // arguments, as an expansion's `Applied` is.
        if let Some(&def) = self.table.reads_params.get(&written) {
            self.param_dependent(written, def);
            self.written_values.insert(written, None);
            return None;
        }
        if let Written::Applied(id) = written {
            let value = self.applied_value(id);
            self.remember(written, value.as_ref());
            return value;
        }
        let reported = self.errors.len();
        let can_run = self.evaluator.is_some();
        let value = match written {
            Written::Count(n) => Some(Value::Int {
                value: IBig::from(n),
                ty: Some(Prim::Usize),
            }),
            Written::Expr(file, expr) => self.expr_value(file, expr, None, expected),
            Written::Path(file, ty) => match self.resolution.types.get(&(file, ty)).copied() {
                Some(Res::Def(def)) => self.const_value(def),
                // A variant named alone holds nothing.
                Some(Res::Variant { index, .. }) => Some(Value::Variant {
                    index,
                    payload: Box::new(Value::Unit),
                }),
                _ => None,
            },
            Written::Applied(_) => None,
        };
        self.remember(written, value.as_ref());
        // Unknown with nothing said why: reported at the end, so no value
        // argument is ever left unknown in silence. Without an evaluator
        // only literals are known, which is no problem to report.
        if can_run && value.is_none() && self.errors.len() == reported {
            self.unexplained.insert(written);
        }
        value
    }

    /// `written`, a value that depends on a parameter of the routine `def`,
    /// has none of its own: a type-building `fn`'s has one for each call,
    /// which expanding the call evaluates, and any other routine's is
    /// known only when it is called, so a type can't need it (Q44.10).
    fn param_dependent(&mut self, written: Written, def: DefId) {
        if let Some(at) = self.written_at(written) {
            self.param_dependent_at(at, def);
        }
    }

    /// The value of the expression `id` stands for, evaluated with its
    /// call's arguments in the parameters it reads (Q44.10). None while
    /// an argument depends on another type-building `fn`'s parameters, as
    /// in that `fn`'s body expanded with its parameters as they are; one
    /// that depends on any other routine's parameters is reported.
    fn applied_value(&mut self, id: AppliedId) -> Option<Value> {
        let applied = self.table.applied(id).clone();
        let at = (applied.file, self.hir(applied.file).expr(applied.expr).span);
        if !self.check_written(Written::Expr(applied.file, applied.expr)) {
            return None;
        }
        if !self.table.routines.contains_key(&applied.def) {
            return None;
        }
        // Once for each call of a type-building `fn` that is expanded, and
        // each then runs the interpreter, so this list is not what costs.
        let mut args = Vec::with_capacity(applied.args.len());
        for (i, arg) in applied.args.iter().enumerate() {
            args.push(match arg {
                TyArg::Ty(t) => {
                    if let Some(def) = self.param_in(*t) {
                        self.param_dependent_at(at, def);
                        return None;
                    }
                    Arg::Type(*t)
                }
                TyArg::Value(w) => {
                    let expected = self.arg_ty(applied.def, i);
                    match self.arg_value(*w, expected) {
                        ArgValue::Known(value) => Arg::Value(value.value().clone()),
                        ArgValue::Param(def, _) => {
                            self.param_dependent(*w, def);
                            return None;
                        }
                        // Why is reported where the argument is written.
                        ArgValue::Unknown => return None,
                    }
                }
                TyArg::Region(_) => Arg::Region,
            });
        }
        let reported = self.errors.len();
        let target = Target::Expr {
            file: applied.file,
            expr: applied.expr,
            owner: applied.def,
            args: &args,
        };
        let value = match self.run(target, at) {
            Outcome::Value(value) => Some(value),
            Outcome::Built(template, given_up) => {
                let subst = super::eval::Subst::new(self, applied.def, &applied.args);
                let ty = self.subst(&subst, template);
                self.give_up_reporting(ty, given_up, at).map(Value::Type)
            }
            Outcome::Stuck | Outcome::None => None,
        };
        // Every argument is known, so nothing but the run can be why.
        if value.is_none() && self.errors.len() == reported && self.evaluator.is_some() {
            let (file, span) = at;
            self.report_once(AirError::ConstArgumentUnknown { file, span });
        }
        value
    }

    /// As [`Builder::param_dependent`], for a value at `at`.
    pub(super) fn param_dependent_at(&mut self, (file, span): (FileId, Span), def: DefId) {
        if self.builds_type(def) {
            return;
        }
        self.report_once(AirError::ParamInType {
            file,
            span,
            routine: def,
        });
    }

    /// The routine one of whose parameters is in the type `ty`, if one is.
    fn param_in(&self, ty: TyId) -> Option<DefId> {
        match *self.table.kind(ty) {
            TyKind::Param { def, .. } | TyKind::ConstParam { def, .. } => Some(def),
            ref kind => super::eval::children(kind).find_map(|t| self.param_in(t)),
        }
    }

    /// Checks the value `written`, written in a type, as a value of the type
    /// what it fills gives it, once: an array's length as a `usize`, a
    /// value argument as its parameter's type (Q44.8). Every value written
    /// in a type is checked so, a literal, a `const` or a parameter as much
    /// as any other expression, before anything reads it. True if it
    /// checked without an error. One a body made, as `n` in `[x; n]`, is
    /// checked with that body.
    pub(super) fn check_written(&mut self, written: Written) -> bool {
        let Some(&slot) = self.slots.get(&written) else {
            return true;
        };
        if let Some(&ok) = self.anon_checked.get(&written) {
            return ok;
        }
        let expected = match slot {
            Slot::Length => self.table.intern(TyKind::Prim(Prim::Usize)),
            Slot::Arg(def, index) => self.arg_ty(def, index as usize),
            Slot::RangeEnd(base) => self.end_ty(base),
        };
        let Some((file, span)) = self.written_at(written) else {
            return true;
        };
        let Some(owner) = self.owner_of(file, span) else {
            return true;
        };
        self.check_anon(written, owner, expected)
    }

    /// Keeps what `written` evaluated to, and records a value in the table
    /// now, so a type a message shows while checking goes on shows it.
    fn remember(&mut self, written: Written, value: Option<&Value>) {
        self.written_values.insert(written, value.cloned());
        if let Some(value) = value {
            self.record_value(written, ConstValue::new(value.clone()));
        }
    }

    /// Records in the table that `written` is `value`, for later stages.
    fn record_value(&mut self, written: Written, value: ConstValue) {
        if let Value::Int { value: n, .. } = value.value()
            && let Ok(n) = u64::try_from(n)
        {
            self.table.counts.insert(written, n);
        }
        self.table.values.insert(written, value);
    }

    /// Checks every value written in a type, whether or not anything read
    /// it: one in a type nothing builds is checked as much as any other.
    pub(super) fn check_all_written(&mut self) {
        let mut written: Vec<Written> = self.slots.keys().copied().collect();
        written.sort_by_key(|&w| self.written_at(w).map(|(f, s)| (f.0, s.start)));
        for w in written {
            self.check_written(w);
        }
    }

    /// Where `written` is written; nowhere for a count a desugaring made.
    pub(super) fn written_at(&self, written: Written) -> Option<(FileId, Span)> {
        match written {
            Written::Expr(file, expr) => Some((file, self.hir(file).expr(expr).span)),
            Written::Path(file, ty) => Some((file, self.hir(file).ty(ty).span)),
            Written::Applied(id) => {
                let applied = self.table.applied(id);
                let span = self.hir(applied.file).expr(applied.expr).span;
                Some((applied.file, span))
            }
            Written::Count(_) => None,
        }
    }

    /// What the value argument or array length `written` is, as a value of
    /// type `expected`: its value, or a parameter of the code it is in.
    pub(super) fn arg_value(&mut self, written: Written, expected: TyId) -> ArgValue {
        // A parameter is checked as any other value: `[N]u8` needs `N` to
        // be a `usize`.
        if !self.check_written(written) {
            return ArgValue::Unknown;
        }
        if let Some((def, index)) = self.written_param(written) {
            return ArgValue::Param(def, index);
        }
        match self.written_value(written, expected) {
            Some(value) => ArgValue::Known(ConstValue::new(value)),
            None => ArgValue::Unknown,
        }
    }

    /// The `const` or generic value parameter `written` names, if it is
    /// one alone.
    fn written_param(&self, written: Written) -> Option<(DefId, u32)> {
        let res = match written {
            Written::Expr(file, expr) => match self.hir(file).expr(expr).kind {
                ExprKind::Path(_) => self.resolution.exprs.get(&(file, expr)),
                _ => None,
            },
            Written::Path(file, ty) => self.resolution.types.get(&(file, ty)),
            Written::Count(_) | Written::Applied(_) => None,
        };
        match res.copied()? {
            Res::Local(Local::ConstParam { def, index } | Local::GenericParam { def, index }) => {
                Some((def, index))
            }
            _ => None,
        }
    }

    /// Whether two value arguments of type `expected` are the same, as
    /// two types built from them are: by value, or the same parameter.
    /// One not known is reported where it is written, so it counts as the
    /// same rather than adding a second error. OPEN: a value against a
    /// parameter counts as the same until generic value parameters are
    /// inferred, as array lengths do.
    ///
    /// `renamed` reads one item's generic parameters as another's, at the
    /// same positions: a trait member's as its `impl`'s member's, which
    /// then stand for themselves, no value.
    pub(super) fn same_arg(
        &mut self,
        a: Written,
        b: Written,
        expected: TyId,
        renamed: Option<(DefId, DefId)>,
    ) -> bool {
        if a == b {
            return true;
        }
        let rename = |value| match (value, renamed) {
            (ArgValue::Param(d, i), Some((from, to))) if d == from => ArgValue::Param(to, i),
            (value, _) => value,
        };
        let a = rename(self.arg_value(a, expected));
        let b = rename(self.arg_value(b, expected));
        match (a, b) {
            (ArgValue::Known(x), ArgValue::Known(y)) => x == y,
            (ArgValue::Param(d, i), ArgValue::Param(e, j)) => (d, i) == (e, j),
            (ArgValue::Unknown, _) | (_, ArgValue::Unknown) => true,
            (ArgValue::Known(_), ArgValue::Param(d, _))
            | (ArgValue::Param(d, _), ArgValue::Known(_)) => {
                renamed.is_none_or(|(_, own)| d != own)
            }
        }
    }

    /// The type the `index`-th argument of the type-building `fn` `def`
    /// is a value of; unknown if it takes a type there, or isn't known.
    pub(super) fn arg_ty(&mut self, def: DefId, index: usize) -> TyId {
        match self
            .table
            .routines
            .get(&def)
            .and_then(|sig| sig.params.get(index))
        {
            Some(&ParamSig::Const { ty, .. }) => ty,
            _ => self.table.intern(TyKind::Unknown),
        }
    }

    /// The value of the expression `expr`, written in a type in `owner`
    /// (or in whatever item holds it, if `None`), of type `expected`. A
    /// literal is read and a `const` named is evaluated; anything else
    /// is checked and run as an anonymous `const` (Q44.8).
    fn expr_value(
        &mut self,
        file: FileId,
        expr: ExprId,
        owner: Option<DefId>,
        expected: TyId,
    ) -> Option<Value> {
        let node = *self.hir(file).expr(expr);
        match node.kind {
            ExprKind::Lit(LitKind::Int) => return self.int_literal(file, node.span),
            ExprKind::Path(_) => match self.resolution.exprs.get(&(file, expr)).copied() {
                Some(Res::Def(def))
                    if matches!(
                        self.hir(def.file).item(def.item).kind,
                        ItemKind::Const { .. }
                    ) =>
                {
                    return self.const_value(def);
                }
                // A parameter's value is known only per instance, and a
                // path naming anything else has no value.
                _ => return None,
            },
            // `-10` is one literal, known without running anything.
            ExprKind::Unary {
                op: UnaryOp::Neg,
                operand,
            } if matches!(
                self.hir(file).expr(operand).kind,
                ExprKind::Lit(LitKind::Int)
            ) =>
            {
                let span = self.hir(file).expr(operand).span;
                return match self.int_literal(file, span)? {
                    Value::Int { value, ty } => Some(Value::Int { value: -value, ty }),
                    _ => None,
                };
            }
            // A `$` is the value piped in.
            ExprKind::Generated(local) => {
                let piped = self.hir(file).piped_value(local)?;
                return self.expr_value(file, piped, owner, expected);
            }
            _ => {}
        }
        let owner = owner.or_else(|| self.owner_of(file, node.span))?;
        if !self.check_anon(Written::Expr(file, expr), owner, expected) {
            return None;
        }
        let target = Target::Expr {
            file,
            expr,
            owner,
            args: &[],
        };
        match self.run(target, (file, node.span)) {
            Outcome::Value(value) => Some(value),
            Outcome::Built(template, given_up) => self
                .give_up_reporting(template, given_up, (file, node.span))
                .map(Value::Type),
            Outcome::Stuck | Outcome::None => None,
        }
    }

    /// An integer literal's value, as written, with the type its suffix
    /// names.
    fn int_literal(&self, file: FileId, span: Span) -> Option<Value> {
        let bytes = self.program.file(file).source.bytes();
        let text = std::str::from_utf8(bytes.get(span.start as usize..span.end as usize)?).ok()?;
        let literal = IntLiteral::new(text);
        let ty = literal::number_type(literal.suffix);
        if ty.is_some_and(Prim::is_float) {
            return None;
        }
        Some(Value::Int {
            value: literal::int_value(&literal)?,
            ty,
        })
    }

    /// The item that `span` in `file` is written in: the innermost one
    /// holding it, as a routine inside an `impl`.
    fn owner_of(&self, file: FileId, span: Span) -> Option<DefId> {
        let hir = self.hir(file);
        hir.item_ids()
            .filter(|&item| {
                let node = hir.item(item);
                node.span.start <= span.start && span.end <= node.span.end
            })
            .min_by_key(|&item| {
                let node = hir.item(item);
                node.span.end - node.span.start
            })
            .map(|item| DefId { file, item })
    }
}
