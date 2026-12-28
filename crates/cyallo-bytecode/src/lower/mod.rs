//! Lowering MIR to bytecode (Q39.1), one function per instance that runs
//! (Q39.13).
//!
//! **Instances.** Lowering starts from the routines with no generic
//! parameters in the files asked for, and lowers each routine they call
//! once per set of types it is called with, as Rust monomorphizes: the
//! generic MIR body with its parameters filled in ([`cty::Subst`]). A trait
//! member's call picks the `impl` for the receiver's type, and a call of
//! an operator or comparison trait on a primitive becomes instructions
//! ([`instance`]). Instance names show their types: `max[i64]`,
//! `Range(i64)::next`.
//!
//! **What is lowered so far:** bodies whose values are scalars, tuples,
//! records, enums (a tag and the registers of the largest payload, Q39.7),
//! arrays, references to sized values and to slices, with arithmetic,
//! comparisons, casts, branches, `match`, loops, `?`, `for` over ranges,
//! indexing, calls, trait objects ([`vtable`]), and `core`'s `Vec` and
//! `Box`, whose methods lowering writes per instance ([`owned`]), and
//! routine values, closures and routines named as values ([`closure`]). A body
//! using anything else (text, `gc` values, objects and views, a
//! `const` item, a value with a destructor) is reported as not lowered yet, with what stopped it, and
//! so is a body that calls one.
//!
//! **The frame.** The MIR locals come first, in order, so the results are
//! at register 0 and the parameters right after, as the calling convention
//! needs; one register per scalar. After them comes one region used two
//! ways: as scratch inside a statement, and as the window a call's results
//! and arguments sit in. The callee's frame starts at that window, so its
//! arguments are never copied twice, as LLInt's and Lua's frames slide.
//!
//! **The frame area** (Q39.7). A local whose address is taken, or that has
//! no registers, as an array, lives instead in the frame's area: bytes on
//! a stack of their own, laid out as C lays a struct out, reached through
//! a register holding the area's address. A reference is a host pointer
//! (Q43.14), and loads and stores through one are typed and checked. A
//! result or parameter that has no registers is passed by address: the
//! caller copies an argument into its area's scratch, and passes where its
//! result is to go ([`call`]). An array's element is found by `addr.elem.n`,
//! which checks the index against the length. A reference to a slice is
//! two registers, the address and the length, and a slice's element is
//! found by `addr.elem`, which checks against the length register, and a
//! range of one is cut by `trap.range` and `addr.step`.
//!
//! **Stack maps** (Q43.14). Every reference a frame holds, not only `gc`
//! pointers, is recorded from its locals' types ([`trace`]): in registers
//! below the call window, in the area's locals, and in the arguments each
//! call copies into the area for its callee, so a task's frame block can
//! move when it grows, and what points into it be shifted. Each call and
//! `gc.alloc` lists which of them may be read after it, and only those are
//! traced there: registers by what the finished code reads
//! (`liveness.rs`), locals in the area by MIR's
//! liveness.
//!
//! **Text.** `&utf8` and `&utf16` are laid out as a slice's reference: the
//! address of the first unit, and how many units. A text literal's units
//! go in the module's read-only data, once for each distinct literal, and
//! the literal is their address there, from `addr.data`, and length. `&utf8` is cut by `trap.range`,
//! `trap.char` on each end, so a cut inside a character traps, and
//! `addr.step`.

mod body;
mod call;
mod closure;
mod cty;
mod drop;
mod escape;
mod frame;
mod gate;
mod gc;
mod inline;
mod instance;
mod int;
mod layout;
mod ops;
mod owned;
mod place;
mod shadow;
mod string;
mod stub;
mod tag;
mod trace;
pub mod type_value;
mod unlowered;
mod unused;
mod vref;
mod vtable;

use cyallo_air::types::{TyArg, TyKind};
use cyallo_hir::hir::ItemKind;
use cyallo_mir::MirAlloc;
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
pub use unlowered::{Built, CallKind};

use cyallo_air::program::{FileId, Program};
use cyallo_air::{AnalysisRef, DefId, native};
use cyallo_lexer::Span;
use cyallo_mir::Mir;
use cyallo_mir::mir::BodyOwner;

pub use cty::{CArg, CTy, Subst, Types};
pub use gate::{Rejected, gate, gate_earlier};
pub use layout::{Layouts, Scalar, Scalars, Unlaid};
pub use owned::{NO_BLOCK, Owned, VEC_WORDS};
pub use tag::Tag;
pub use unused::{Unused, Used};

use crate::encode::EncodeError;
use crate::module::{Function, Module};
use instance::Index;

/// What lowering produced: the functions it could lower, and why each
/// other one wasn't.
#[derive(Debug, Default)]
pub struct Lowered {
    /// The bytecode.
    pub module: Module,
    /// The instances not lowered, and why.
    pub errors: Vec<LowerError>,
    /// The routine each function is an instance of.
    pub routines: Vec<DefId>,
    /// The function each root given to [`lower_roots`] became, if it
    /// lowered.
    pub roots: Vec<Option<u32>>,
}

/// Where code run while checking starts (Q44).
#[derive(Clone, Debug)]
pub enum Root {
    /// A routine with no generic parameters, or a `const` item.
    Item(DefId),
    /// A routine with its parameters filled: a type-building `fn` run on
    /// a call's arguments (Q44.8).
    Instance {
        /// The routine.
        def: DefId,
        /// What fills its parameters.
        subst: Subst,
    },
    /// The MIR body at index `body`, an expression written in a type in
    /// the item `owner` (Q44.8).
    Body {
        /// The item it is written in.
        owner: DefId,
        /// Its index in the MIR.
        body: usize,
        /// What fills the parameters of `owner` it reads: a call's
        /// arguments, for an expression in a type-building `fn`'s body
        /// (Q44.10).
        subst: Subst,
    },
}

/// An instance that wasn't lowered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LowerError {
    /// The file its routine is written in.
    pub file: FileId,
    /// Where the construct that stopped it is.
    pub span: Span,
    /// The instance's name.
    pub routine: String,
    /// What stopped it.
    pub what: Unlowered,
}

/// What isn't lowered to bytecode yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unlowered {
    /// A local, place or operand of a type that doesn't lay out yet.
    Type(Unlaid),
    /// A generic parameter the call's types don't fill.
    Generic,
    /// A place with no memory to address it, or reached through a
    /// pointer or a reference to an unsized value other than a slice.
    Place,
    /// A kind of value MIR builds.
    Rvalue(Built),
    /// A kind of call.
    Callee(CallKind),
    /// A call of an instance that isn't lowered.
    Call(String),
    /// A routine with no body here, as a `#[cyallo::runtime]` one.
    NoBody(String),
    /// A trait member for a type with no `impl` of it.
    NoImpl { member: String, ty: String },
    /// A `const` item's value.
    Const,
    /// A `const` item checking hasn't evaluated yet: lowering on demand
    /// while checking (Q44.2) evaluates it and tries again.
    Unevaluated(DefId),
    /// A routine whose body was written but isn't among the MIR lowered:
    /// lowering on demand while checking builds it and tries again.
    Unbuilt { name: String, def: DefId },
    /// Writing a property of an object or view.
    SetProp,
    /// A cast this type pair has no instruction for.
    Cast,
    /// Laying out the code failed.
    Encode(EncodeError),
    /// Its frame area would be too large to address.
    TooLarge,
    /// A closure would capture a `gc` pointer: its captures, a record of
    /// this type, are where the collector doesn't look (Q60.8).
    GcOutsideGc(String),
}

impl fmt::Display for LowerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "`{}` isn't lowered to bytecode yet: ", self.routine)?;
        match &self.what {
            Unlowered::Type(t) => write!(f, "it uses {t}"),
            Unlowered::Generic => {
                f.write_str("the types it is called with don't fill its generic parameters")
            }
            Unlowered::Place => f.write_str("it reaches a value it can't address yet"),
            Unlowered::Rvalue(kind) => write!(f, "it builds {kind}"),
            Unlowered::Callee(kind) => write!(f, "it calls {kind}"),
            Unlowered::Call(name) => write!(f, "it calls `{name}`, which isn't"),
            Unlowered::NoBody(name) => write!(f, "it calls `{name}`, which has no body here"),
            Unlowered::NoImpl { member, ty } => {
                write!(
                    f,
                    "it calls `{member}` for `{ty}`, which has no `impl` of it"
                )
            }
            Unlowered::Const => f.write_str("it reads a `const` item"),
            Unlowered::Unevaluated(_) => f.write_str("it reads a `const` not evaluated yet"),
            Unlowered::Unbuilt { name, .. } => {
                write!(f, "it calls `{name}`, whose body isn't built")
            }
            Unlowered::SetProp => f.write_str("it writes a property of an object or view"),
            Unlowered::Cast => f.write_str("it casts between types with no instruction for it"),
            Unlowered::Encode(e) => write!(f, "{e}"),
            Unlowered::TooLarge => f.write_str("its frame area would be too large"),
            Unlowered::GcOutsideGc(ty) => write!(
                f,
                "it puts a `{ty}`, which holds a `gc` pointer, in memory the collector doesn't \
                 trace; use `pinned gc` or `indirect gc` there"
            ),
        }
    }
}

/// What tells two instances apart, in every pass of [`lower_from`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Key {
    Routine(RoutineKey),
    /// A helper that isn't a thunk.
    Helper(Helper),
    /// The thunk of the instance with this key: its callee's index, which
    /// [`Helper::Thunk`] has, is another function's in another pass.
    Thunk(Box<Key>),
}

/// A routine, or a body written in it, and what fills its parameters.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct RoutineKey {
    def: DefId,
    params: Vec<((DefId, u32), CTy)>,
    self_ty: Option<CTy>,
    consts: Vec<((DefId, u32), CArg)>,
    values: Vec<((DefId, u32), u64)>,
    /// The MIR body, if it is not the routine's own.
    body: Option<usize>,
    /// The record of captures of a closure's body.
    closure_env: Option<CTy>,
}

/// The key of `def`'s instance for `subst`, or of the MIR body `body`
/// written in it.
fn key(def: DefId, subst: &Subst, body: Option<usize>) -> Key {
    let order = |&(d, i): &(DefId, u32)| (d.file.0, d.item.index(), i);
    let mut params: Vec<_> = subst.params.iter().map(|(k, v)| (*k, v.clone())).collect();
    params.sort_by_key(|(k, _)| order(k));
    let mut consts: Vec<_> = subst.consts.iter().map(|(k, v)| (*k, v.clone())).collect();
    consts.sort_by_key(|(k, _)| order(k));
    let mut values: Vec<_> = subst.values.iter().map(|(k, v)| (*k, *v)).collect();
    values.sort_by_key(|(k, _)| order(k));
    Key::Routine(RoutineKey {
        def,
        params,
        self_ty: subst.self_ty.clone(),
        consts,
        values,
        body,
        closure_env: subst.closure_env.clone(),
    })
}

/// One instance to lower.
#[derive(Clone, Debug)]
struct Instance {
    def: DefId,
    subst: Subst,
    /// Its MIR body; `None` for a `#[cyallo::runtime]` routine's stub.
    body: Option<usize>,
    /// What lowering makes itself in place of a routine, if it is that.
    helper: Option<Helper>,
    name: String,
    key: Key,
}

/// A function lowering makes itself, with no routine behind it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum Helper {
    /// A stub of an intrinsic no routine declares.
    Intrinsic(IntrinsicStub),
    /// The drop glue of a type (Q44.7).
    Drop(CTy),
    /// What a call through the value of a routine named as one runs: the
    /// function `callee`, without the address of captures a call passes.
    Thunk {
        callee: u32,
        params: Arc<[CTy]>,
        ret: CTy,
    },
    /// What drops a routine value's block: its record of captures, if it
    /// has one, and the block.
    EnvDrop(Option<CTy>),
}

/// A stub of an intrinsic: what [`Helper::Intrinsic`] calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct IntrinsicStub {
    /// The intrinsic it is a stub of.
    pub(super) path: &'static str,
    /// How many registers its parameters take.
    pub(super) params: u32,
    /// How many registers its result takes.
    pub(super) returns: u32,
    /// True if the host provides it, as a runtime routine, rather than
    /// the VM.
    pub(super) host: bool,
}

/// The instances found so far, each with its function's index.
struct Driver<'a, A: MirAlloc> {
    types: Types<'a>,
    mir: &'a Mir<A>,
    index: &'a Index,
    keys: HashMap<Key, u32>,
    instances: Vec<Instance>,
    /// Instances that failed in an earlier round, and their names.
    bad: &'a HashMap<Key, LowerError>,
    /// The module's read-only data: text literals' units.
    data: Vec<u8>,
    /// Where each text literal's units are in `data`.
    texts: HashMap<Vec<u8>, u64>,
    /// A UTF-16 literal's bytes, refilled for each.
    utf16: Vec<u8>,
    /// The intrinsics `br.call.intr` stubs invoke.
    intrinsics: Paths,
    /// The runtime routines `br.call.rt` stubs invoke.
    runtime: Paths,
    /// The vtables built, and each one's index by its concrete type and
    /// trait object.
    vtables: vtable::Vtables,
    /// The `gc` types objects were allocated with.
    gc_types: gc::GcTypes,
    /// The helpers made so far, each with its function's index.
    helpers: HashMap<Helper, u32>,
    /// True when lowering for shadow mode: bodies carry the `shadow.*`
    /// instructions, and nothing is done that would hide a value from
    /// them (inlining, virtual references, the peephole).
    shadow: bool,
}

/// Paths of native routines, by the index a stub names them by.
#[derive(Default)]
struct Paths {
    paths: Vec<Box<str>>,
    index: HashMap<Box<str>, u32>,
}

impl Paths {
    /// The index of `path`, added if it isn't yet.
    fn index(&mut self, path: String) -> u32 {
        let path: Box<str> = path.into();
        if let Some(&k) = self.index.get(&path) {
            return k;
        }
        let k = ops::to_u32(self.paths.len());
        self.paths.push(path.clone());
        self.index.insert(path, k);
        k
    }
}

impl<A: MirAlloc> Driver<'_, A> {
    /// Where `units`, units of `align` bytes, are in the module's data,
    /// added if they aren't yet.
    fn intern(&mut self, units: &[u8], align: usize) -> u64 {
        if let Some(&at) = self.texts.get(units) {
            return at;
        }
        let at = self.data.len().next_multiple_of(align);
        self.data.resize(at, 0);
        self.data.extend_from_slice(units);
        let at = at as u64;
        // Once per distinct text: the key outlives the call.
        self.texts.insert(units.to_vec(), at);
        at
    }

    /// The address and length of a text literal's units: UTF-8 bytes, or
    /// UTF-16 units when `utf16`.
    fn text(&mut self, value: &str, utf16: bool) -> (u64, u64) {
        if utf16 {
            let mut bytes = std::mem::take(&mut self.utf16);
            bytes.clear();
            bytes.extend(value.encode_utf16().flat_map(u16::to_le_bytes));
            let at = self.intern(&bytes, size_of::<u16>());
            let len = (bytes.len() / size_of::<u16>()) as u64;
            self.utf16 = bytes;
            (at, len)
        } else {
            (self.intern(value.as_bytes(), 1), value.len() as u64)
        }
    }

    /// The function of `helper`, found or added. It is counted as one of
    /// `core::Int`'s, whose file its errors name, as no routine is behind
    /// it (Q44.7).
    fn helper(&mut self, helper: Helper) -> Result<u32, Unlowered> {
        if let Some(&index) = self.helpers.get(&helper) {
            return Ok(index);
        }
        let key = match &helper {
            Helper::Thunk { callee, .. } => {
                Key::Thunk(Box::new(self.instances[*callee as usize].key.clone()))
            }
            Helper::Intrinsic(_) | Helper::Drop(_) | Helper::EnvDrop(_) => {
                Key::Helper(helper.clone())
            }
        };
        if let Some(error) = self.bad.get(&key) {
            return Err(Unlowered::Call(error.routine.clone()));
        }
        let def = self
            .types
            .int_def()
            .ok_or(Unlowered::Rvalue(Built::HelperWithoutCore))?;
        let name = match &helper {
            Helper::Intrinsic(stub) => stub.path.to_owned(),
            Helper::Drop(ty) => format!("drop[{}]", self.types.show(ty)),
            Helper::Thunk { callee, .. } => {
                format!("thunk[{}]", self.instances[*callee as usize].name)
            }
            Helper::EnvDrop(env) => match env {
                Some(env) => format!("drop_env[{}]", self.types.show(env)),
                None => "drop_env".to_owned(),
            },
        };
        let index = ops::to_u32(self.instances.len());
        self.helpers.insert(helper.clone(), index);
        self.instances.push(Instance {
            def,
            subst: Subst::default(),
            body: None,
            helper: Some(helper),
            name,
            key,
        });
        Ok(index)
    }

    /// The function of the MIR body `body`, written in `owner`, found or
    /// added.
    fn request_body(&mut self, owner: DefId, body: usize, subst: Subst) -> Option<u32> {
        let key = key(owner, &subst, Some(body));
        if self.bad.contains_key(&key) {
            return None;
        }
        if let Some(&index) = self.keys.get(&key) {
            return Some(index);
        }
        let name = format!("{}::{{anon}}", self.types.name(owner));
        let index = ops::to_u32(self.instances.len());
        self.keys.insert(key.clone(), index);
        self.instances.push(Instance {
            def: owner,
            subst,
            body: Some(body),
            helper: None,
            name,
            key,
        });
        Some(index)
    }

    /// The function of `def`'s instance for `subst`, found or added.
    fn request(&mut self, def: DefId, subst: Subst) -> Result<u32, Unlowered> {
        let key = key(def, &subst, None);
        if let Some(error) = self.bad.get(&key) {
            return Err(Unlowered::Call(error.routine.clone()));
        }
        if let Some(&index) = self.keys.get(&key) {
            return Ok(index);
        }
        let name = self.instance_name(def, &subst, false);
        // A `#[cyallo::runtime]` routine of a built-in component with no generic
        // parameters is a stub of the VM's intrinsic or the host's runtime
        // routine; any other routine needs its body.
        let body = match self.index.body_of.get(&def) {
            Some(&body) => Some(body),
            None if native::is_native(self.types.program, def)
                && native::builtin_module_path(self.types.program, def.file).is_some()
                && (!self.index.is_generic(self.types, def)
                    || owned::is_owned_native(self.types, def, subst.self_ty.as_ref())
                    || owned::is_conversion(self.types, def)) =>
            {
                None
            }
            None if has_body(self.types.program, def) => {
                return Err(Unlowered::Unbuilt { name, def });
            }
            None => return Err(Unlowered::NoBody(name)),
        };
        let index = ops::to_u32(self.instances.len());
        self.keys.insert(key.clone(), index);
        self.instances.push(Instance {
            def,
            subst,
            body,
            helper: None,
            name,
            key,
        });
        Ok(index)
    }

    /// `name`, `Self::name` for a member, and `[T, U]` for its own type
    /// parameters. `qualified` writes full paths, and `<Self as
    /// Trait>::name` for a trait's member.
    fn instance_name(&self, def: DefId, subst: &Subst, qualified: bool) -> String {
        let show = |ty: &CTy| {
            if qualified {
                self.types.show_qualified(ty)
            } else {
                self.types.show(ty)
            }
        };
        let mut name = match (&subst.self_ty, self.index.is_member(def)) {
            (Some(self_ty), true) => {
                let base = self.types.name(def);
                match self.trait_name(def, subst).filter(|_| qualified) {
                    Some(of) => format!("<{} as {of}>::{base}", show(self_ty)),
                    None => format!("{}::{base}", show(self_ty)),
                }
            }
            _ if qualified => self.types.analysis.qualified_path(self.types.program, def),
            _ => self.types.name(def),
        };
        let mut own: Vec<String> = instance::type_generics(self.types, def)
            .into_iter()
            .map(|i| {
                subst
                    .params
                    .get(&(def, i))
                    .map_or_else(|| "_".to_owned(), show)
            })
            .collect();
        own.extend(
            instance::value_generics(self.types, def)
                .into_iter()
                .map(|i| {
                    subst
                        .values
                        .get(&(def, i))
                        .map_or_else(|| "_".to_owned(), u64::to_string)
                }),
        );
        if !own.is_empty() {
            name = format!("{name}[{}]", own.join(", "));
        }
        let values: Vec<String> = instance::const_positions(self.types, def)
            .into_iter()
            .filter_map(|(_, i)| match subst.consts.get(&(def, i)) {
                Some(CArg::Const(v)) => Some(v.to_string()),
                _ => None,
            })
            .collect();
        if !values.is_empty() {
            name = format!("{name}({})", values.join(", "));
        }
        name
    }

    /// The trait the member `def` is of, with its arguments in, if it is a
    /// trait's.
    fn trait_name(&self, def: DefId, subst: &Subst) -> Option<String> {
        if let Some(of) = self.index.trait_of(def) {
            return Some(self.types.path(of));
        }
        let imp = self.index.impl_of(def)?;
        let ItemKind::Impl { trait_ref, .. } =
            self.types.program.file(imp.file).hir.item(imp.item).kind
        else {
            return None;
        };
        let written = self.types.analysis.types.of(imp.file, trait_ref?)?;
        let TyKind::Apply { def, args } = self.types.analysis.types.kind(written) else {
            return Some(
                self.types
                    .analysis
                    .qualified_type(self.types.program, written),
            );
        };
        let args: Vec<String> = args
            .iter()
            .filter_map(|arg| match arg {
                TyArg::Ty(ty) => Some(self.types.show_qualified(&self.types.concrete(*ty, subst))),
                _ => None,
            })
            .collect();
        Some(format!("{}({})", self.types.path(*def), args.join(", ")))
    }

    /// The name `instance`'s function goes by in the module: full paths.
    /// [`Instance::name`] stays short, for messages and for the paths of
    /// native routines.
    fn function_name(&self, instance: &Instance) -> String {
        match (&instance.helper, instance.body) {
            (Some(Helper::Intrinsic(_)), _) => instance.name.clone(),
            (Some(Helper::Drop(ty)), _) => format!("drop[{}]", self.types.show_qualified(ty)),
            // A body of its own, in a routine: see `request_body`.
            _ if matches!(&instance.key, Key::Routine(key) if key.body.is_some()) => {
                format!("{}::{{anon}}", self.types.path(instance.def))
            }
            _ => self.instance_name(instance.def, &instance.subst, true),
        }
    }
}

/// What [`lower_shadow`] does with the problems MIR found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MirChecks {
    /// Stops at them, as [`lower`] does.
    Enforce,
    /// Lowers the program though MIR's borrow and move checks rejected it,
    /// so that shadow mode can run what the checker should have stopped.
    /// Only for testing the checker: the program may be unsound.
    LetThrough,
}

/// Lowers the routines written in `files` (all, if `None`), and every
/// instance they call. `mir` must hold the bodies of every routine called,
/// `core`'s included.
///
/// Fails, lowering nothing, if [`gate`] does.
pub fn lower<'a, A: MirAlloc>(
    program: &'a Program,
    analysis: impl Into<AnalysisRef<'a>>,
    mir: &Mir<A>,
    files: Option<&[FileId]>,
) -> Result<Lowered, Rejected> {
    lower_with(program, analysis.into(), mir, files, None)
}

/// As [`lower`], for shadow mode: the code carries the `shadow.*`
/// instructions the shadow interpreter checks borrows and moves with, and
/// is lowered without inlining, virtual references or the peephole, which
/// would hide values from them. `checks` says whether MIR's problems stop
/// it; errors before MIR always do.
pub fn lower_shadow<'a, A: MirAlloc>(
    program: &'a Program,
    analysis: impl Into<AnalysisRef<'a>>,
    mir: &Mir<A>,
    files: Option<&[FileId]>,
    checks: MirChecks,
) -> Result<Lowered, Rejected> {
    lower_with(program, analysis.into(), mir, files, Some(checks))
}

/// [`lower`], or [`lower_shadow`] where `shadow` is given.
fn lower_with<'a, A: MirAlloc>(
    program: &'a Program,
    analysis: AnalysisRef<'a>,
    mir: &Mir<A>,
    files: Option<&[FileId]>,
    shadow: Option<MirChecks>,
) -> Result<Lowered, Rejected> {
    match shadow {
        Some(MirChecks::LetThrough) => gate_earlier(program, analysis)?,
        Some(MirChecks::Enforce) | None => gate(program, analysis, mir)?,
    }
    let layouts = Layouts::default();
    let types = Types {
        program,
        analysis,
        layouts: &layouts,
        checking: false,
    };
    let index = Index::new(types, mir);
    let roots: Vec<Root> = mir
        .bodies
        .iter()
        .filter(|b| files.is_none_or(|fs| fs.contains(&b.file)))
        .filter_map(|b| match b.owner {
            BodyOwner::Routine(def) => Some(def),
            _ => None,
        })
        .filter(|&def| !index.is_generic(types, def))
        .filter(|&def| {
            // A type-building `fn` runs while checking, not here.
            analysis
                .types
                .routines
                .get(&def)
                .is_some_and(|s| !s.builds_type)
        })
        .map(|def| Root::Instance {
            def,
            subst: root_subst(types, &index, def),
        })
        .collect();
    Ok(lower_from(types, mir, &index, &roots, shadow.is_some()))
}

/// Lowers `roots`, routines with no generic parameters or `const` items,
/// and every instance they call, for code run while checking (Q44): no
/// [`gate`] is asked, since checking is still running; the caller lowers
/// only bodies it checked without an error. An instance that needs a
/// `const` not evaluated yet fails with [`Unlowered::Unevaluated`], and one
/// that calls a routine whose MIR `mir` lacks with [`Unlowered::Unbuilt`].
pub fn lower_roots<A: MirAlloc>(
    program: &Program,
    analysis: AnalysisRef<'_>,
    mir: &Mir<A>,
    roots: &[Root],
) -> Lowered {
    let layouts = Layouts::default();
    let types = Types {
        program,
        analysis,
        layouts: &layouts,
        checking: true,
    };
    let index = Index::new(types, mir);
    let roots: Vec<Root> = roots
        .iter()
        .map(|root| match root {
            Root::Item(def) => Root::Instance {
                def: *def,
                subst: root_subst(types, &index, *def),
            },
            other => other.clone(),
        })
        .collect();
    lower_from(types, mir, &index, &roots, false)
}

/// Lowers `roots` and every instance they call, dropping what fails until
/// what is left lowers.
fn lower_from<A: MirAlloc>(
    types: Types<'_>,
    mir: &Mir<A>,
    index: &Index,
    roots: &[Root],
    shadow: bool,
) -> Lowered {
    let mut bad: HashMap<Key, LowerError> = HashMap::new();
    // Lowering one instance fails if one it calls did; drop what fails
    // until what is left lowers.
    loop {
        let mut driver = Driver {
            types,
            mir,
            index,
            keys: HashMap::new(),
            instances: Vec::new(),
            bad: &bad,
            data: Vec::new(),
            texts: HashMap::new(),
            utf16: Vec::new(),
            intrinsics: Paths::default(),
            runtime: Paths::default(),
            vtables: vtable::Vtables::default(),
            gc_types: gc::GcTypes::default(),
            helpers: HashMap::new(),
            shadow,
        };
        // A root that failed before is reported already.
        let root_functions: Vec<Option<u32>> = roots
            .iter()
            .map(|root| match root {
                Root::Item(def) => driver.request(*def, Subst::default()).ok(),
                Root::Instance { def, subst } => driver.request(*def, subst.clone()).ok(),
                Root::Body { owner, body, subst } => {
                    driver.request_body(*owner, *body, subst.clone())
                }
            })
            .collect();
        let mut functions = Vec::new();
        let mut failed = Vec::new();
        let mut next = 0;
        while next < driver.instances.len() {
            let instance = driver.instances[next].clone();
            let lowered = match (&instance.helper, instance.body) {
                (Some(Helper::Intrinsic(stub)), _) => {
                    stub::lower_helper(&mut driver, &instance, *stub)
                }
                (Some(Helper::Drop(ty)), _) => drop::lower_glue(&mut driver, &instance, ty),
                (
                    Some(Helper::Thunk {
                        callee,
                        params,
                        ret,
                    }),
                    _,
                ) => closure::lower_thunk(&mut driver, &instance, (*callee, params, ret)),
                (Some(Helper::EnvDrop(env)), _) => {
                    closure::lower_env_drop(&mut driver, &instance, env.as_ref())
                }
                (None, Some(body)) => body::lower_instance(&mut driver, &instance, body),
                (None, None)
                    if owned::is_owned_native(
                        driver.types,
                        instance.def,
                        instance.subst.self_ty.as_ref(),
                    ) =>
                {
                    owned::lower_native(&mut driver, &instance)
                }
                (None, None) if owned::is_conversion(driver.types, instance.def) => {
                    owned::lower_conversion(&mut driver, &instance)
                }
                (None, None) => stub::lower_stub(&mut driver, &instance),
            };
            let file = instance
                .body
                .map_or(instance.def.file, |body| mir.bodies[body].file);
            match lowered {
                Ok(function) => functions.push(function),
                Err((span, what)) => failed.push((
                    instance.key.clone(),
                    LowerError {
                        file,
                        span,
                        routine: instance.name.clone(),
                        what,
                    },
                )),
            }
            next += 1;
        }
        if failed.is_empty() {
            let routines = driver.instances.iter().map(|i| i.def).collect();
            let data = std::mem::take(&mut driver.data).into_boxed_slice();
            let intrinsics = std::mem::take(&mut driver.intrinsics.paths).into_boxed_slice();
            let runtime = std::mem::take(&mut driver.runtime.paths).into_boxed_slice();
            let (vtables, captures) = std::mem::take(&mut driver.vtables).into_module();
            let (gc_types, owned) = std::mem::take(&mut driver.gc_types).into_module();
            for (function, instance) in functions.iter_mut().zip(&driver.instances) {
                function.name = driver.function_name(instance);
            }
            dedup_names(&mut functions);
            let mut errors: Vec<LowerError> = bad.into_values().collect();
            errors.sort_by(|a, b| {
                (a.file, a.span.start, &a.routine).cmp(&(b.file, b.span.start, &b.routine))
            });
            return Lowered {
                module: Module {
                    functions,
                    data,
                    intrinsics,
                    runtime,
                    vtables,
                    gc_types,
                    owned,
                    captures,
                },
                errors,
                routines,
                roots: root_functions,
            };
        }
        bad.extend(failed);
    }
}

/// True if `def` is a routine written with a body.
fn has_body(program: &Program, def: DefId) -> bool {
    matches!(
        program.file(def.file).hir.item(def.item).kind,
        cyallo_hir::hir::ItemKind::Routine(r) if r.body.is_some()
    )
}

/// What fills a root's parameters: `Self` for a member of a non-generic
/// `impl`.
fn root_subst(types: Types<'_>, index: &Index, def: DefId) -> Subst {
    let mut subst = Subst::default();
    if let Some(imp) = index.impl_of(def) {
        let hir = &types.program.file(imp.file).hir;
        if let cyallo_hir::hir::ItemKind::Impl { self_ty, .. } = hir.item(imp.item).kind
            && let Some(ty) = types.analysis.types.of(imp.file, self_ty)
        {
            subst.self_ty = Some(types.concrete(ty, &Subst::default()));
            subst.impl_def = Some(imp);
        }
    }
    subst
}

/// Makes every function's name unique by numbering repeats, so a test or
/// a host can call one by name.
fn dedup_names(functions: &mut [Function]) {
    let mut seen: HashMap<String, u32> = HashMap::new();
    for f in functions.iter_mut() {
        let n = seen.entry(f.name.clone()).or_default();
        if *n > 0 {
            f.name = format!("{}#{n}", f.name);
        }
        *n += 1;
    }
}
