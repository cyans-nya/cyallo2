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
//! indexing, calls, and trait objects ([`vtable`]). A body using
//! anything else (text, `gc` values, objects and views, closures, a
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
//! move when it grows, and what points into it be shifted.
//!
//! **Text.** `&utf8` and `&utf16` are laid out as a slice's reference: the
//! address of the first unit, and how many units. A text literal's units
//! go in the module's read-only data, once for each distinct literal, and
//! the literal is their address there, from `addr.data`, and length. `&utf8` is cut by `trap.range`,
//! `trap.char` on each end, so a cut inside a character traps, and
//! `addr.step`.

mod body;
mod call;
mod cty;
mod frame;
mod gate;
mod instance;
mod layout;
mod ops;
mod place;
mod stub;
mod trace;
mod vtable;

use std::collections::HashMap;
use std::fmt;

use cyallo_air::program::{FileId, Program};
use cyallo_air::{Analysis, DefId, native};
use cyallo_lexer::Span;
use cyallo_mir::Mir;
use cyallo_mir::mir::BodyOwner;

pub use cty::{CArg, CTy, Subst, Types};
pub use gate::{Rejected, gate};
pub use layout::{Scalar, Unlaid};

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
    Rvalue(&'static str),
    /// A kind of call.
    Callee(&'static str),
    /// A call of an instance that isn't lowered.
    Call(String),
    /// A routine with no body here, as a `#[native]` one.
    NoBody(String),
    /// A trait member for a type with no `impl` of it.
    NoImpl { member: String, ty: String },
    /// A `const` item's value.
    Const,
    /// Writing a property of an object or view.
    SetProp,
    /// A cast this type pair has no instruction for.
    Cast,
    /// Laying out the code failed.
    Encode(EncodeError),
    /// Its frame area would be too large to address.
    TooLarge,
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
            Unlowered::SetProp => f.write_str("it writes a property of an object or view"),
            Unlowered::Cast => f.write_str("it casts between types with no instruction for it"),
            Unlowered::Encode(e) => write!(f, "{e}"),
            Unlowered::TooLarge => f.write_str("its frame area would be too large"),
        }
    }
}

/// What tells two instances apart: the routine and what fills its
/// parameters.
type Key = (
    DefId,
    Vec<((DefId, u32), CTy)>,
    Option<CTy>,
    Vec<((DefId, u32), CArg)>,
);

fn key(def: DefId, subst: &Subst) -> Key {
    let order = |&(d, i): &(DefId, u32)| (d.file.0, d.item.index(), i);
    let mut params: Vec<_> = subst.params.iter().map(|(k, v)| (*k, v.clone())).collect();
    params.sort_by_key(|(k, _)| order(k));
    let mut consts: Vec<_> = subst.consts.iter().map(|(k, v)| (*k, v.clone())).collect();
    consts.sort_by_key(|(k, _)| order(k));
    (def, params, subst.self_ty.clone(), consts)
}

/// One instance to lower.
#[derive(Clone, Debug)]
struct Instance {
    def: DefId,
    subst: Subst,
    /// Its MIR body; `None` for a `#[native]` routine's stub.
    body: Option<usize>,
    name: String,
    key: Key,
}

/// The instances found so far, each with its function's index.
struct Driver<'a> {
    types: Types<'a>,
    mir: &'a Mir,
    index: &'a Index,
    keys: HashMap<Key, u32>,
    instances: Vec<Instance>,
    /// Instances that failed in an earlier round, and their names.
    bad: &'a HashMap<Key, LowerError>,
    /// The module's read-only data: text literals' units.
    data: Vec<u8>,
    /// Where each text literal's units are in `data`.
    texts: HashMap<Vec<u8>, u64>,
    /// The intrinsics `br.call.intr` stubs invoke.
    intrinsics: Paths,
    /// The runtime routines `br.call.rt` stubs invoke.
    runtime: Paths,
    /// The vtables built, and each one's index by its concrete type and
    /// trait object.
    vtables: vtable::Vtables,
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

impl Driver<'_> {
    /// Where `units`, units of `align` bytes, are in the module's data,
    /// added if they aren't yet.
    fn intern(&mut self, units: Vec<u8>, align: usize) -> u64 {
        if let Some(&at) = self.texts.get(&units) {
            return at;
        }
        let at = self.data.len().next_multiple_of(align);
        self.data.resize(at, 0);
        self.data.extend_from_slice(&units);
        let at = at as u64;
        self.texts.insert(units, at);
        at
    }

    /// The address and length of a text literal's units: UTF-8 bytes, or
    /// UTF-16 units when `utf16`.
    fn text(&mut self, value: &str, utf16: bool) -> (u64, u64) {
        if utf16 {
            let units: Vec<u16> = value.encode_utf16().collect();
            let bytes = units.iter().flat_map(|u| u.to_le_bytes()).collect();
            (self.intern(bytes, size_of::<u16>()), units.len() as u64)
        } else {
            let bytes = value.as_bytes().to_vec();
            (self.intern(bytes, 1), value.len() as u64)
        }
    }

    /// The function of `def`'s instance for `subst`, found or added.
    fn request(&mut self, def: DefId, subst: Subst) -> Result<u32, Unlowered> {
        let key = key(def, &subst);
        if let Some(error) = self.bad.get(&key) {
            return Err(Unlowered::Call(error.routine.clone()));
        }
        if let Some(&index) = self.keys.get(&key) {
            return Ok(index);
        }
        let name = self.instance_name(def, &subst);
        // A `#[native]` routine of a built-in component with no generic
        // parameters is a stub of the VM's intrinsic or the host's runtime
        // routine; any other routine needs its body.
        let body = match self.index.body_of.get(&def) {
            Some(&body) => Some(body),
            None if native::is_native(self.types.program, def)
                && native::builtin_module_path(self.types.program, def.file).is_some()
                && !self.index.is_generic(self.types, def) =>
            {
                None
            }
            None => return Err(Unlowered::NoBody(name)),
        };
        let index = ops::to_u32(self.instances.len());
        self.keys.insert(key.clone(), index);
        self.instances.push(Instance {
            def,
            subst,
            body,
            name,
            key,
        });
        Ok(index)
    }

    /// `name`, `Self::name` for a member, and `[T, U]` for its own type
    /// parameters.
    fn instance_name(&self, def: DefId, subst: &Subst) -> String {
        let base = self.types.name(def);
        let mut name = match (&subst.self_ty, self.index.is_member(def)) {
            (Some(self_ty), true) => format!("{}::{base}", self.types.show(self_ty)),
            _ => base,
        };
        let own: Vec<String> = instance::type_generics(self.types, def)
            .into_iter()
            .map(|i| {
                subst
                    .params
                    .get(&(def, i))
                    .map_or_else(|| "_".to_owned(), |t| self.types.show(t))
            })
            .collect();
        if !own.is_empty() {
            name = format!("{name}[{}]", own.join(", "));
        }
        let values: Vec<String> = instance::const_positions(self.types, def)
            .into_iter()
            .filter_map(|(_, i)| match subst.consts.get(&(def, i)) {
                Some(CArg::Value(v)) => Some(v.to_string()),
                _ => None,
            })
            .collect();
        if !values.is_empty() {
            name = format!("{name}({})", values.join(", "));
        }
        name
    }
}

/// Lowers the routines written in `files` (all, if `None`), and every
/// instance they call. `mir` must hold the bodies of every routine called,
/// `core`'s included.
///
/// Fails, lowering nothing, if [`gate`] does.
pub fn lower(
    program: &Program,
    analysis: &Analysis,
    mir: &Mir,
    files: Option<&[FileId]>,
) -> Result<Lowered, Rejected> {
    gate(program, analysis, mir)?;
    let types = Types { program, analysis };
    let index = Index::new(types, mir);
    let roots: Vec<(DefId, Subst)> = mir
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
        .map(|def| (def, root_subst(types, &index, def)))
        .collect();
    let mut bad: HashMap<Key, LowerError> = HashMap::new();
    // Lowering one instance fails if one it calls did; drop what fails
    // until what is left lowers.
    loop {
        let mut driver = Driver {
            types,
            mir,
            index: &index,
            keys: HashMap::new(),
            instances: Vec::new(),
            bad: &bad,
            data: Vec::new(),
            texts: HashMap::new(),
            intrinsics: Paths::default(),
            runtime: Paths::default(),
            vtables: vtable::Vtables::default(),
        };
        for (def, subst) in &roots {
            // A root that failed before is reported already.
            let _ = driver.request(*def, subst.clone());
        }
        let mut functions = Vec::new();
        let mut failed = Vec::new();
        let mut next = 0;
        while next < driver.instances.len() {
            let instance = driver.instances[next].clone();
            let lowered = match instance.body {
                Some(body) => body::lower_instance(&mut driver, &instance, body),
                None => stub::lower_stub(&mut driver, &instance),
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
            let vtables = std::mem::take(&mut driver.vtables).into_module();
            dedup_names(&mut functions);
            let mut errors: Vec<LowerError> = bad.into_values().collect();
            errors.sort_by(|a, b| {
                (a.file, a.span.start, &a.routine).cmp(&(b.file, b.span.start, &b.routine))
            });
            return Ok(Lowered {
                module: Module {
                    functions,
                    data,
                    intrinsics,
                    runtime,
                    vtables,
                },
                errors,
                routines,
            });
        }
        bad.extend(failed);
    }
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
