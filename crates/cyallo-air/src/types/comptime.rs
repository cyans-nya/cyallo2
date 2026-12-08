//! Running code while checking (Q44): `const` values, array lengths and
//! value arguments written as expressions, and type-building `fn`s that
//! compute.
//!
//! Crates go air ← mir ← bytecode ← interp, so AIR can't build MIR or run
//! the interpreter itself. A higher crate implements [`Evaluate`], and
//! checking calls it whenever it needs a value, pausing the body it is
//! checking (Q44.2): it checks what is to run first, and whatever the run
//! needs, other bodies to check and `const`s to evaluate, in turn. An
//! integer literal nothing types runs as `core::Int` (Q44.7). A type is a
//! value too (Q44.4, Q44.8): a type-building `fn` that computes runs as
//! bytecode, and what it gives is read back as a type to intern. Without
//! an evaluator nothing runs, and no value is known.

use cyallo_hir::ExprId;
use cyallo_hir::hir::{ExprKind, ItemKind, LitKind};
use cyallo_lexer::Span;
use dashu_int::IBig;
use rustc_hash::FxHashSet as HashSet;

use super::check::value_fits;
use super::{Builder, ConstClass, FUEL, GivenUp, ParamSig, TyArg, TyId, TyKind, Written};
use crate::AnalysisRef;
use crate::error::AirError;
use crate::prim::Prim;
use crate::program::{FileId, Program};
use crate::res::{DefId, Local, Res};

/// How deeply calls may nest while evaluating.
pub const MAX_CALL_DEPTH: u32 = 256;

/// The most bytes the frame areas of code run while checking may take: its
/// memory limit (Q17.5, Q44.5), a placeholder, as the fuel is, for the
/// host to set.
pub const EVAL_AREA_BYTES: usize = 8 << 20;

/// The most bytes the heap of code run while checking may take, for its
/// `rc` values and big `Int`s (Q44.7): as much as the frame areas.
pub const EVAL_HEAP_BYTES: usize = EVAL_AREA_BYTES;

/// The most registers the stack of code run while checking may hold: a
/// frame of up to this many per call [`MAX_CALL_DEPTH`] deep.
pub const EVAL_REGISTERS: usize = (MAX_CALL_DEPTH as usize) << REGISTERS_PER_CALL_LOG2;

/// Each nested call's share of [`EVAL_REGISTERS`], as a power of two.
const REGISTERS_PER_CALL_LOG2: u32 = 12;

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
    /// A record, its fields in the order its type declares them.
    Record(Vec<Value>),
    /// An enum's variant, by its index in the type's variants, with its
    /// payload, `()` for a variant that has none.
    Variant {
        /// Which variant.
        index: u32,
        /// What it holds.
        payload: Box<Value>,
    },
}

/// What checking asks an [`Evaluate`] to run.
#[derive(Clone, Copy, Debug)]
pub enum Target<'a> {
    /// The `const` item's value.
    Const(DefId),
    /// An expression written in a type, as `N + 1` in `[N + 1]u8` or
    /// `2 + 2` in `Buf(2 + 2)`, run as a `const` of its own would be, as
    /// Rust's anonymous constants are. Its type is the one checking gave
    /// it; `owner` is the item it is written in.
    Expr {
        /// The file it is in.
        file: FileId,
        /// The expression.
        expr: ExprId,
        /// The routine or `const` item it is written in.
        owner: DefId,
    },
    /// A call of the type-building `fn` `def`, with `args` for its
    /// parameters, in order.
    TypeFn {
        /// The `fn`.
        def: DefId,
        /// What fills each of its parameters.
        args: &'a [Arg],
    },
}

/// What fills one parameter of a type-building `fn` run while checking.
#[derive(Clone, Debug, PartialEq)]
pub enum Arg {
    /// A type, for a `const T: type` parameter: possibly with a generic
    /// parameter in it, which the run may not decide anything about.
    Type(TyId),
    /// A value, for a `const N: usize` parameter.
    Value(Value),
    /// A lifetime, which nothing runs on.
    Region,
}

/// What checking asks an [`Evaluate`] to do.
#[derive(Clone, Copy)]
pub struct Request<'a> {
    /// The program.
    pub program: &'a Program,
    /// The analysis so far: what is to run is checked, and so is every
    /// body in `ready`.
    pub analysis: AnalysisRef<'a>,
    /// What to run.
    pub target: Target<'a>,
    /// The routines and `const`s checked without an error: those whose
    /// MIR may be built. Ask for any other in [`Evaluated::Needs`].
    pub ready: &'a HashSet<DefId>,
    /// Units of fuel: one per call and per loop back edge (Q17.5).
    pub fuel: u64,
    /// How deeply calls may nest.
    pub depth: u32,
    /// How many bytes the frame areas may take.
    pub area: usize,
    /// How many bytes the heap may take.
    pub heap: usize,
    /// How many registers the stack may hold.
    pub registers: usize,
}

/// What running gave.
#[derive(Clone, Debug, PartialEq)]
pub enum Evaluated {
    /// Its value. A type the run didn't build, as `u8` or an argument, is
    /// [`Value::Type`].
    Value(Value),
    /// A type the run built from its parameters (Q44.8): `template`, as
    /// the type-building `fn`'s body writes it, with the arguments it ran
    /// with put in.
    Built {
        /// The type as written, with the `fn`'s parameters in it.
        template: TyId,
        /// The markers a host routine, as `core::marker::without`, gave
        /// up on it while it ran (Q34.4).
        given_up: GivenUp,
    },
    /// The run had to decide something about a type with a generic
    /// parameter in it, as `T == u8` in a generic `fn`, so the call stays
    /// as written (Q26.1).
    Stuck,
    /// What has to happen first: routines whose bodies aren't checked yet,
    /// and `const`s not evaluated yet. Checking does that and asks again.
    Needs {
        /// Routines to check.
        bodies: Vec<DefId>,
        /// `const`s to evaluate.
        consts: Vec<DefId>,
    },
    /// It can't run: what it reads, or what it is, can't be run as
    /// bytecode, as a string. Nothing is reported.
    Cannot,
    /// It panicked, at `span` in `file`, or where it was asked for if
    /// `None`.
    Panic {
        /// Where, when known.
        place: Option<(FileId, Span)>,
        /// Why.
        message: String,
    },
    /// It ran out of fuel.
    Fuel,
    /// Calls nested too deeply.
    TooDeep,
    /// It took more memory than allowed.
    Memory,
}

/// Runs code as bytecode while checking.
pub trait Evaluate {
    /// Runs `request.target`.
    fn run(&mut self, request: Request<'_>) -> Evaluated;
}

/// What running something came to, once what stopped it is reported.
pub(super) enum Outcome {
    /// A value, or a type the run didn't build.
    Value(Value),
    /// A type built from the `fn`'s parameters: the template to put them
    /// in, and the markers given up on it.
    Built(TyId, GivenUp),
    /// It decided something about a generic parameter.
    Stuck,
    /// No value: it can't run, or what stopped it is reported.
    None,
}

impl Builder<'_> {
    /// Runs `target`, with its body checked: whatever the run needs, other
    /// bodies to check and `const`s to evaluate, is done in turn before it
    /// is asked again (Q44.2). What stops it is reported at `at`, unless
    /// the run says where.
    pub(super) fn run(&mut self, target: Target<'_>, at: (FileId, Span)) -> Outcome {
        loop {
            let Some(evaluator) = self.evaluator.take() else {
                return Outcome::None;
            };
            let request = Request {
                program: self.program,
                analysis: AnalysisRef {
                    scopes: self.scopes,
                    resolution: self.resolution,
                    lang: self.lang,
                    jumps: self.jumps,
                    types: &self.table,
                    errors: &[],
                },
                target,
                ready: &self.ready,
                fuel: u64::from(FUEL),
                depth: MAX_CALL_DEPTH,
                area: EVAL_AREA_BYTES,
                heap: EVAL_HEAP_BYTES,
                registers: EVAL_REGISTERS,
            };
            let result = evaluator.run(request);
            self.evaluator = Some(evaluator);
            let (file, span) = at;
            let stop = match result {
                Evaluated::Value(value) => return Outcome::Value(value),
                Evaluated::Built { template, given_up } => {
                    return Outcome::Built(template, given_up);
                }
                Evaluated::Stuck => return Outcome::Stuck,
                Evaluated::Cannot => return Outcome::None,
                Evaluated::Needs { bodies, consts } => {
                    let mut progress = false;
                    for body in bodies {
                        progress |= !self.checked.contains(&body);
                        self.check_item(body);
                        if !self.ready.contains(&body) {
                            return Outcome::None;
                        }
                    }
                    for needed in consts {
                        progress |= !self.const_values.contains_key(&needed);
                        // What stopped it was reported where it happened.
                        if self.const_value(needed).is_none() {
                            return Outcome::None;
                        }
                    }
                    if !progress {
                        return Outcome::None;
                    }
                    continue;
                }
                Evaluated::Panic { place, message } => {
                    let (file, span) = place.unwrap_or((file, span));
                    AirError::EvalPanic {
                        file,
                        span,
                        message,
                    }
                }
                Evaluated::Fuel => AirError::EvalFuel { file, span },
                Evaluated::TooDeep => AirError::EvalTooDeep { file, span },
                Evaluated::Memory => AirError::EvalMemory { file, span },
            };
            self.report_once(stop);
            return Outcome::None;
        }
    }

    /// The value of the `const` item `def`, evaluated once, with its body
    /// checked first. A `const` whose value needs itself is reported.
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
        self.check_item(def);
        let value = if self.ready.contains(&def) {
            let at = (def.file, self.const_span(def));
            match self.run(Target::Const(def), at) {
                Outcome::Value(value) => Some(value),
                // A `const` has no parameters to put in: only the markers
                // given up.
                Outcome::Built(template, given_up) => self
                    .give_up_reporting(template, given_up, at)
                    .map(Value::Type),
                Outcome::Stuck | Outcome::None => None,
            }
        } else {
            None
        };
        self.evaluating.pop();
        self.const_values.insert(def, value.clone());
        if let Some(value) = &value
            && !matches!(value, Value::Type(_))
            && self.table.consts.get(&def) == Some(&ConstClass::Value)
        {
            self.table.const_values.insert(def, value.clone());
        }
        value
    }

    /// An array length as a number, when it can be known while checking.
    pub(super) fn count(&mut self, len: Written) -> Option<u64> {
        let usize_ty = self.table.intern(TyKind::Prim(Prim::Usize));
        match self.written_value(len, usize_ty)? {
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
            match self.expr_value(file, expr, Some(caller), param) {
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
    /// length, of type `expected`, evaluated once.
    fn written_value(&mut self, written: Written, expected: TyId) -> Option<Value> {
        if let Some(known) = self.written_values.get(&written) {
            return known.clone();
        }
        let value = match written {
            Written::Count(n) => Some(Value::Int {
                value: IBig::from(n),
                ty: Some(Prim::Usize),
            }),
            Written::Expr(file, expr) => self.expr_value(file, expr, None, expected),
            Written::Path(file, ty) => match self.resolution.types.get(&(file, ty)).copied() {
                Some(Res::Def(def)) => self.const_value(def),
                _ => None,
            },
        };
        self.written_values.insert(written, value.clone());
        value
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
            // A `$` is the value piped in.
            ExprKind::Generated(local) => {
                let piped = self.hir(file).piped_value(local)?;
                return self.expr_value(file, piped, owner, expected);
            }
            _ => {}
        }
        let owner = owner.or_else(|| self.owner_of(file, node.span))?;
        if !self.check_anon(file, expr, owner, expected) {
            return None;
        }
        match self.run(Target::Expr { file, expr, owner }, (file, node.span)) {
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
        let text = text.replace('_', "");
        let ty = super::check::suffix(&text);
        let mut body = text.as_str();
        if let Some(s) = ty {
            body = &body[..body.len() - s.name().len()];
        }
        let (radix, digits) = [("0x", 16), ("0o", 8), ("0b", 2)]
            .into_iter()
            .find_map(|(prefix, radix)| body.strip_prefix(prefix).map(|d| (radix, d)))
            .unwrap_or((10, body));
        let value = IBig::from_str_radix(digits, radix).ok()?;
        if ty.is_some_and(Prim::is_float) {
            return None;
        }
        Some(Value::Int { value, ty })
    }

    /// The routine or `const` item that `span` in `file` is written in: the
    /// innermost one holding it.
    fn owner_of(&self, file: FileId, span: Span) -> Option<DefId> {
        let hir = self.hir(file);
        hir.item_ids()
            .filter(|&item| {
                let node = hir.item(item);
                matches!(node.kind, ItemKind::Routine(_) | ItemKind::Const { .. })
                    && node.span.start <= span.start
                    && span.end <= node.span.end
            })
            .min_by_key(|&item| {
                let node = hir.item(item);
                node.span.end - node.span.start
            })
            .map(|item| DefId { file, item })
    }

    /// Runs the type-building `fn` `def` on `args` (Q44.8), with its body
    /// checked first. A value argument nothing knows yet, as a generic
    /// `N`, leaves the call stuck.
    pub(super) fn run_type_fn(&mut self, def: DefId, args: &[TyArg]) -> Outcome {
        let params = self.table.routines.get(&def).map(|sig| sig.params.clone());
        let mut values = Vec::with_capacity(args.len());
        for (i, arg) in args.iter().enumerate() {
            values.push(match arg {
                TyArg::Ty(t) => Arg::Type(*t),
                TyArg::Value(w) => {
                    let expected = match params.as_ref().and_then(|p| p.get(i)) {
                        Some(&ParamSig::Const { ty, .. }) => ty,
                        _ => self.table.intern(TyKind::Unknown),
                    };
                    match self.written_value(*w, expected) {
                        Some(value) => Arg::Value(value),
                        None => return Outcome::Stuck,
                    }
                }
                TyArg::Region(_) => Arg::Region,
            });
        }
        self.check_item(def);
        if !self.ready.contains(&def) {
            return Outcome::None;
        }
        let at = (def.file, self.routine_name_span(def));
        self.run(Target::TypeFn { def, args: &values }, at)
    }

    /// Every `const` that is a value, evaluated once its body is checked:
    /// those checking didn't need earlier, so a panic or running out is
    /// reported at the `const`.
    pub(super) fn evaluate_values(&mut self) {
        self.evaluate_class(ConstClass::Value);
    }

    /// Every `const` whose value is a computed type, evaluated before the
    /// bodies that use it are checked.
    pub(super) fn evaluate_consts(&mut self) {
        self.evaluate_class(ConstClass::Computed);
    }

    /// Every `const` of class `class`, evaluated.
    fn evaluate_class(&mut self, class: ConstClass) {
        for index in 0..self.program.files.len() {
            let file = FileId(crate::program::to_index(index));
            for item in self.hir(file).item_ids() {
                let def = DefId { file, item };
                if matches!(
                    self.hir(file).item(item).kind,
                    ItemKind::Const { value: Some(_), .. }
                ) && self.table.consts.get(&def) == Some(&class)
                {
                    self.computed_or_value(def);
                }
            }
        }
    }

    /// Evaluates the `const` `def`; for a computed type, records the type
    /// it gives.
    pub(super) fn computed_or_value(&mut self, def: DefId) -> Option<Value> {
        let value = self.const_value(def);
        if let Some(Value::Type(t)) = value
            && self.table.consts.get(&def) == Some(&ConstClass::Computed)
        {
            self.table.computed.insert(def, t);
        }
        value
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

    pub(super) fn routine_name_span(&self, def: DefId) -> Span {
        match self.hir(def.file).item(def.item).kind {
            ItemKind::Routine(r) => r.name.span,
            _ => Span { start: 0, end: 0 },
        }
    }
}
