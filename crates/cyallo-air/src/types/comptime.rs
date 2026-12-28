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
use cyallo_hir::hir::ItemKind;
use cyallo_lexer::Span;
use dashu_int::IBig;
use rustc_hash::FxHashSet as HashSet;
use std::sync::Arc;

use super::{Builder, ConstClass, FUEL, GivenUp, ParamSig, TyArg, TyId, TyKind};
use crate::AnalysisRef;
use crate::error::AirError;
use crate::prim::Prim;
use crate::program::{FileId, Program};
use crate::res::DefId;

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
        /// What fills the parameters of `owner` it reads, in order: a
        /// call's arguments, for an expression written in a type-building
        /// `fn`'s body (Q44.10); empty for one that reads none.
        args: &'a [Arg],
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
        // Running takes for granted that a type's parts end.
        if self.infinite {
            return Outcome::None;
        }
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
        let can_run = self.evaluator.is_some()
            && !self.infinite
            && params.as_ref().is_some_and(|p| p.len() == args.len());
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
    pub(in crate::types) fn report_once(&mut self, error: AirError) {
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
