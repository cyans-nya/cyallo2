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
use std::sync::Arc;

use super::{Builder, ConstClass, FUEL, GivenUp, ParamSig, Slot, TyArg, TyId, TyKind, Written};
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

/// A value as a type's argument: [`Value`] compared and hashed by its
/// representation, as Zig memoizes `comptime` arguments. Any value known
/// while checking can be one, whatever its type. Floats compare by their
/// bits, so `T(nan)` is itself and `T(0.0)` isn't `T(-0.0)`; an integer
/// by its number alone, since the parameter's type fixes its type.
///
/// Shared, so a type's arguments, keys and substitutions that carry one
/// copy it for a count, however large the value.
#[derive(Clone, Debug)]
pub struct ConstValue(Arc<Value>);

impl PartialEq for ConstValue {
    fn eq(&self, other: &Self) -> bool {
        same_value(&self.0, &other.0)
    }
}

impl Eq for ConstValue {}

impl std::hash::Hash for ConstValue {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        hash_value(&self.0, state);
    }
}

impl ConstValue {
    pub fn new(value: Value) -> Self {
        Self(Arc::new(value))
    }

    pub fn value(&self) -> &Value {
        &self.0
    }

    /// The value as a whole number that fits a `u64`, as an array length
    /// or a `usize` parameter is.
    pub fn number(&self) -> Option<u64> {
        match self.value() {
            Value::Int { value, .. } => u64::try_from(value).ok(),
            _ => None,
        }
    }

    /// Bytes that are the same exactly when two values are, as
    /// [`ConstValue`]'s `Eq` says: what a built type's description keeps
    /// for a value parameter, interned so equal values share an address.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        encode_value(&self.0, &mut out);
        out
    }

    /// The `usize` `n`: an array's length, or a count.
    pub fn usize(n: u64) -> Self {
        Self::new(Value::Int {
            value: n.into(),
            ty: Some(Prim::Usize),
        })
    }
}

/// The first byte of each kind of value in [`ConstValue::encode`].
#[repr(u8)]
enum Tag {
    Unit,
    Bool,
    Int,
    Float,
    Char,
    Type,
    Tuple,
    Array,
    Record,
    Variant,
}

/// Appends `value`'s encoding: a tag, then what [`same_value`] compares.
fn encode_value(value: &Value, out: &mut impl Extend<u8>) {
    match value {
        Value::Unit => out.extend([Tag::Unit as u8]),
        Value::Bool(b) => out.extend([Tag::Bool as u8, u8::from(*b)]),
        Value::Int { value, .. } => {
            out.extend([Tag::Int as u8, u8::from(*value < IBig::ZERO)]);
            match i128::try_from(value) {
                Ok(n) => encode_magnitude(&n.unsigned_abs().to_le_bytes(), out),
                // Past `i128`, and cold: the magnitude needs a copy.
                Err(_) => encode_magnitude(&value.clone().into_parts().1.to_le_bytes(), out),
            }
        }
        Value::Float(f) => {
            out.extend([Tag::Float as u8]);
            out.extend(f.to_bits().to_le_bytes());
        }
        Value::Char(c) => {
            out.extend([Tag::Char as u8]);
            out.extend(u32::from(*c).to_le_bytes());
        }
        Value::Type(t) => {
            out.extend([Tag::Type as u8]);
            out.extend(t.0.to_le_bytes());
        }
        Value::Tuple(items) => encode_items(Tag::Tuple, items, out),
        Value::Array(items) => encode_items(Tag::Array, items, out),
        Value::Record(items) => encode_items(Tag::Record, items, out),
        Value::Variant { index, payload } => {
            out.extend([Tag::Variant as u8]);
            out.extend(index.to_le_bytes());
            encode_value(payload, out);
        }
    }
}

/// A magnitude's little-endian bytes without high zeros, after their count.
fn encode_magnitude(bytes: &[u8], out: &mut impl Extend<u8>) {
    let len = bytes.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
    out.extend((len as u64).to_le_bytes());
    out.extend(bytes[..len].iter().copied());
}

/// A list of values after its tag and count.
fn encode_items(tag: Tag, items: &[Value], out: &mut impl Extend<u8>) {
    out.extend([tag as u8]);
    out.extend((items.len() as u64).to_le_bytes());
    for item in items {
        encode_value(item, out);
    }
}

impl std::fmt::Display for ConstValue {
    /// The value as source would write it, as in a type's name:
    /// `Handle(i32, .{ true, false })`. A record's fields go in order.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        show_value(&self.0, f)
    }
}

fn show_value(value: &Value, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    let list = |f: &mut std::fmt::Formatter<'_>, open: &str, close: &str, xs: &[Value]| {
        f.write_str(open)?;
        for (i, x) in xs.iter().enumerate() {
            if i > 0 {
                f.write_str(", ")?;
            }
            show_value(x, f)?;
        }
        f.write_str(close)
    };
    match value {
        Value::Unit => f.write_str("()"),
        Value::Bool(b) => write!(f, "{b}"),
        Value::Int { value, .. } => write!(f, "{value}"),
        Value::Float(x) => write!(f, "{x:?}"),
        Value::Char(c) => write!(f, "{c:?}"),
        Value::Type(t) => write!(f, "<type {}>", t.0),
        Value::Tuple(xs) => list(f, "(", ")", xs),
        Value::Array(xs) => list(f, "[", "]", xs),
        Value::Record(xs) if xs.is_empty() => f.write_str(".{}"),
        Value::Record(xs) => list(f, ".{ ", " }", xs),
        Value::Variant { index, payload } => {
            write!(f, "<variant {index}>")?;
            if !matches!(**payload, Value::Unit) {
                f.write_str("(")?;
                show_value(payload, f)?;
                f.write_str(")")?;
            }
            Ok(())
        }
    }
}

/// Whether `a` and `b` have the same representation. Each variant is
/// matched by name, so a new one must say how it compares.
fn same_value(a: &Value, b: &Value) -> bool {
    match a {
        Value::Unit => matches!(b, Value::Unit),
        Value::Bool(x) => matches!(b, Value::Bool(y) if x == y),
        Value::Int { value: x, .. } => matches!(b, Value::Int { value: y, .. } if x == y),
        Value::Float(x) => matches!(b, Value::Float(y) if x.to_bits() == y.to_bits()),
        Value::Char(x) => matches!(b, Value::Char(y) if x == y),
        Value::Type(x) => matches!(b, Value::Type(y) if x == y),
        Value::Tuple(xs) => matches!(b, Value::Tuple(ys) if same_values(xs, ys)),
        Value::Array(xs) => matches!(b, Value::Array(ys) if same_values(xs, ys)),
        Value::Record(xs) => matches!(b, Value::Record(ys) if same_values(xs, ys)),
        Value::Variant { index, payload } => matches!(
            b,
            Value::Variant { index: j, payload: q } if index == j && same_value(payload, q)
        ),
    }
}

fn same_values(xs: &[Value], ys: &[Value]) -> bool {
    xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| same_value(x, y))
}

/// Hashes `value` consistently with [`same_value`].
fn hash_value<H: std::hash::Hasher>(value: &Value, state: &mut H) {
    use std::hash::Hash;
    std::mem::discriminant(value).hash(state);
    match value {
        Value::Unit => {}
        Value::Bool(b) => b.hash(state),
        Value::Int { value, .. } => value.hash(state),
        Value::Float(f) => f.to_bits().hash(state),
        Value::Char(c) => c.hash(state),
        Value::Type(t) => t.hash(state),
        Value::Tuple(items) | Value::Array(items) | Value::Record(items) => {
            items.len().hash(state);
            for item in items {
                hash_value(item, state);
            }
        }
        Value::Variant { index, payload } => {
            index.hash(state);
            hash_value(payload, state);
        }
    }
}

/// What a value argument written in a type is, as checking compares two.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ArgValue {
    /// Its value, known while checking.
    Known(ConstValue),
    /// A `const` or generic value parameter of the code it is written in,
    /// as `N` in `Buf(N)`: each instance has its own value.
    Param(DefId, u32),
    /// Not known; reported where it is written.
    Unknown,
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

    /// Records in the table the value each array length and value argument
    /// of its types stands for, so that no later stage evaluates its own;
    /// one that is a parameter of the code it is in has none, since each
    /// instance has its own. Last, every value argument or length not known
    /// with nothing reported why is reported where it is written: none is
    /// left unknown in silence.
    pub(super) fn record_values(&mut self) {
        self.check_all_written();
        let usize_ty = self.table.intern(TyKind::Prim(Prim::Usize));
        let ids: Vec<TyId> = self.table.ids().collect();
        let mut written: Vec<(Written, TyId)> = Vec::new();
        for ty in ids {
            match self.table.kind(ty).clone() {
                TyKind::Array { len, .. } => written.push((len, usize_ty)),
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
        for (w, ty) in written {
            if let ArgValue::Known(value) = self.arg_value(w, ty) {
                if let Value::Int { value: n, .. } = value.value()
                    && let Ok(n) = u64::try_from(n)
                {
                    self.table.counts.insert(w, n);
                }
                self.table.values.insert(w, value);
            }
        }
        let mut unexplained: Vec<Written> = self.unexplained.drain().collect();
        unexplained.sort_by_key(|w| match *w {
            Written::Expr(file, expr) => (file.0, self.hir(file).expr(expr).span.start),
            Written::Path(file, ty) => (file.0, self.hir(file).ty(ty).span.start),
            Written::Count(_) => (u32::MAX, 0),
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
    fn written_value(&mut self, written: Written, expected: TyId) -> Option<Value> {
        if let Some(known) = self.written_values.get(&written) {
            return known.clone();
        }
        if !self.check_written(written) {
            self.written_values.insert(written, None);
            return None;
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
        };
        self.written_values.insert(written, value.clone());
        // Unknown with nothing said why: reported at the end, so no value
        // argument is ever left unknown in silence. Without an evaluator
        // only literals are known, which is no problem to report.
        if can_run && value.is_none() && self.errors.len() == reported {
            self.unexplained.insert(written);
        }
        value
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
        };
        let Some((file, span)) = self.written_at(written) else {
            return true;
        };
        let Some(owner) = self.owner_of(file, span) else {
            return true;
        };
        self.check_anon(written, owner, expected)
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
    fn written_at(&self, written: Written) -> Option<(FileId, Span)> {
        match written {
            Written::Expr(file, expr) => Some((file, self.hir(file).expr(expr).span)),
            Written::Path(file, ty) => Some((file, self.hir(file).ty(ty).span)),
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
            Written::Count(_) => None,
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
    pub(super) fn same_arg(&mut self, a: Written, b: Written, expected: TyId) -> bool {
        if a == b {
            return true;
        }
        match (self.arg_value(a, expected), self.arg_value(b, expected)) {
            (ArgValue::Known(x), ArgValue::Known(y)) => x == y,
            (ArgValue::Param(d, i), ArgValue::Param(e, j)) => (d, i) == (e, j),
            (ArgValue::Unknown, _) | (_, ArgValue::Unknown) => true,
            (ArgValue::Known(_), ArgValue::Param(..))
            | (ArgValue::Param(..), ArgValue::Known(_)) => true,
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
        let reported = self.errors.len();
        // Without an evaluator nothing runs, and that is no problem to
        // report; nor is the run of a body with its parameters as they are,
        // which `expand_all` makes to check it, and which has no arguments.
        let can_run =
            self.evaluator.is_some() && params.as_ref().is_some_and(|p| p.len() == args.len());
        let outcome = self.run(Target::TypeFn { def, args: &values }, at);
        if can_run && matches!(outcome, Outcome::None) && self.errors.len() == reported {
            let (file, span) = at;
            self.report_once(AirError::TypeFnNotRun { file, span });
        }
        outcome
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
