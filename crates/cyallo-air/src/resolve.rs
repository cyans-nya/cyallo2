//! Resolving the names inside items: locals, parameters and paths in
//! bodies, types and patterns.
//!
//! *Assumed (follows Rust):* a `let` binding is visible after its
//! statement, a match arm's bindings in its guard and body, and an
//! `if let` condition's bindings in the `then` block. A bare name in a
//! pattern that names a `const` item is a path pattern, not a new binding.
//! As in Rust, a block's items and `use`s are visible in the whole block,
//! and in the items nested in it, which don't see its variables.
//!
//! The body of a `proc` closure sees only the variables its capture list
//! names (S15). *Assumed:* items, `const` parameters and generic parameters
//! are fixed before running, so they need no listing.
//!
//! Method names and field names are not resolved: that needs types. Labels
//! are not resolved either.
//!
//! OPEN: worlds. A world's imports name what a host binds, so the inside of
//! `world { .. }` is not resolved yet.

mod exprs;
mod items;
mod patterns;

use hashbrown::{HashMap, HashSet};

use cyallo_hir::hir::{
    BindingMode, BindingName, CaptureTarget, Closure, ConstArg, ExprKind, FieldName, GenericParam,
    GenericParamKind, ItemKind, Lifetime, LiteralRest, ParamKind, PatKind, PathRef, PathSegment,
    Routine, SegmentName, StmtKind, TypeKind,
};
use cyallo_hir::{ExprId, Hir, ItemId, LangItem, PatId, StmtId, TypeId};
use cyallo_lexer::{Span, Symbol};

use crate::error::AirError;
use crate::program::{FileId, ModuleId, Program, to_index};
use crate::res::{DefId, Local, Res};
use crate::scope::{Import, PathError, Scopes, flatten, followed, glob_source, trait_members};

/// Something an item refers to, for reachability.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Reference {
    /// An item.
    Def(DefId),
    /// A lang item, found through the lang-item table.
    Lang(LangItem),
    /// A method or associated item used by name, as `len` in `xs.len()`,
    /// which may be any type's.
    Member(Symbol),
}

/// An `impl` block and the items its header names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImplInfo {
    /// The `impl` item.
    pub def: DefId,
    /// The item its self type names, if any: `List` in `impl List(T)`.
    pub self_def: Option<DefId>,
    /// The trait's item, for `impl Trait for Type`.
    pub trait_def: Option<DefId>,
}

/// Every resolved name of a program.
#[derive(Debug, Default)]
pub struct Resolution {
    /// Path expressions, and the paths of typed literals.
    pub exprs: HashMap<(FileId, ExprId), Res>,
    /// Path types.
    pub types: HashMap<(FileId, TypeId), Res>,
    /// Path patterns, and bare names that name a `const`.
    pub pats: HashMap<(FileId, PatId), Res>,
    /// The other bindings of a name in an or-pattern, each with the one
    /// that stands for them all: both `x` of `(x, 1) | (1, x)` are one
    /// local, named by the first.
    pub alternatives: HashMap<(FileId, PatId), PatId>,
    /// The shorthand field `x` of a literal `.{ x }`: (literal, field
    /// index).
    pub shorthands: HashMap<(FileId, ExprId, u32), Res>,
    /// What each item refers to, in the order first seen. The items of an
    /// `impl` and the members of a trait count as part of it.
    pub references: HashMap<DefId, Vec<Reference>>,
    /// The traits in scope that declare the member a method call or an
    /// associated path names (`m` in `x.m()` or `S::m`), by expression:
    /// only their `impl`s give it there (Q35.5).
    pub member_traits: HashMap<(FileId, ExprId), Vec<DefId>>,
    /// Every `impl` block.
    pub impls: Vec<ImplInfo>,
    /// Every item that can be reached by name or is an `impl`, with the
    /// module it is in.
    pub defs: Vec<(DefId, ModuleId)>,
    /// The module of each item in `defs`.
    modules: HashMap<DefId, ModuleId>,
}

impl Resolution {
    /// Adds `def` to `defs` unless it is there already.
    fn add_def(&mut self, def: DefId, module: ModuleId) {
        if let hashbrown::hash_map::Entry::Vacant(entry) = self.modules.entry(def) {
            entry.insert(module);
            self.defs.push((def, module));
        }
    }

    /// The module of `def`, if it is in `defs`.
    pub fn module_of(&self, def: DefId) -> Option<ModuleId> {
        self.modules.get(&def).copied()
    }
}

/// Resolves every item of every module.
pub fn resolve(
    program: &Program,
    scopes: &Scopes,
    errors: &mut impl Extend<AirError>,
) -> Resolution {
    let mut resolution = Resolution::default();
    let traits = traits_by_module(program, scopes);
    for (def, module) in module_items(program) {
        resolve_item(
            program,
            scopes,
            &traits,
            (def, module),
            &mut resolution,
            errors,
        );
    }
    resolution
}

/// Every item written in a module, with the module, in order.
pub(crate) fn module_items(program: &Program) -> Vec<(DefId, ModuleId)> {
    let mut items = Vec::new();
    for (index, module) in program.modules.iter().enumerate() {
        let module_id = ModuleId(to_index(index));
        let hir = &program.file(module.file).hir;
        items.extend(hir.list(module.items).iter().map(|&item| {
            let def = DefId {
                file: module.file,
                item,
            };
            (def, module_id)
        }));
    }
    items
}

/// The traits in scope in each module, by the names of their members.
pub(crate) fn traits_by_module(program: &Program, scopes: &Scopes) -> Vec<TraitsByMember> {
    (0..program.modules.len())
        .map(|index| traits_in_scope(program, scopes, ModuleId(to_index(index))))
        .collect()
}

/// Resolves one item written in a module, with all that is inside it.
pub(crate) fn resolve_item(
    program: &Program,
    scopes: &Scopes,
    traits: &[TraitsByMember],
    (def, module): (DefId, ModuleId),
    out: &mut Resolution,
    errors: &mut impl Extend<AirError>,
) {
    Walker::new(program, scopes, traits, out, errors, def, module).item(def.item);
}

/// The trait and self type of every `impl` written in a module, resolved on
/// their own: what is wrong with them is reported when the `impl` itself is
/// walked. One whose header names nothing, with no item as its self type, is
/// left out: there is nothing a run could reach it through.
pub(crate) fn impl_headers(
    program: &Program,
    scopes: &Scopes,
    traits: &[TraitsByMember],
) -> Vec<ImplInfo> {
    let mut apart = Resolution::default();
    for (def, module) in module_items(program) {
        let ItemKind::Impl {
            generics,
            trait_ref,
            self_ty,
            ..
        } = program.file(def.file).hir.item(def.item).kind
        else {
            continue;
        };
        // Only whether the header names nothing matters here; its errors
        // are reported by the main pass.
        let mut errors = NamesNothing::default();
        let mut walker = Walker::new(
            program,
            scopes,
            traits,
            &mut apart,
            &mut errors,
            def,
            module,
        );
        walker.push();
        walker.impl_header(def.item, generics, trait_ref, self_ty);
        let names_nothing = errors.0;
        if names_nothing && apart.impls.last().is_some_and(|i| i.self_def.is_none()) {
            apart.impls.pop();
        }
    }
    apart.impls
}

/// A sink that keeps no errors, and records only whether one said a name
/// refers to nothing.
#[derive(Default)]
struct NamesNothing(bool);

impl Extend<AirError> for NamesNothing {
    fn extend<I: IntoIterator<Item = AirError>>(&mut self, errors: I) {
        for error in errors {
            self.0 |= matches!(
                error,
                AirError::Unresolved { .. } | AirError::Ambiguous { .. }
            );
        }
    }
}

/// The traits a module's names reach, by the names of their members.
pub(crate) type TraitsByMember = HashMap<Symbol, Vec<DefId>>;

fn traits_in_scope(program: &Program, scopes: &Scopes, module: ModuleId) -> TraitsByMember {
    let mut names: Vec<(Symbol, Res)> = scopes.module(module).names().collect();
    // So that what is reached is reached in the same order every time.
    names.sort_by_cached_key(|&(name, _)| program.name_str(name));
    let mut traits = TraitsByMember::new();
    for (_, res) in names {
        // A trait's other name brings it into scope too.
        let res = followed(program, res, |file, value| scopes.alias(file, value));
        if let Res::Def(def) = res {
            for member in trait_members(program, def) {
                let named: &mut Vec<DefId> = traits.entry(member).or_default();
                if !named.contains(&def) {
                    named.push(def);
                }
            }
        }
    }
    traits
}

/// One entry of a local scope.
#[derive(Clone, Copy)]
enum Entry {
    Local(Local),
    /// An item declared in a block.
    Def(DefId),
    /// A name a `use` in a block brings in.
    Import(Res),
    /// A name two globs of a block give different meanings.
    Ambiguous,
}

/// A name a pattern binds, before it enters the scope.
struct Bound {
    name: Symbol,
    /// `x`, `mut x`, `ref x` or `ref mut x`.
    mode: BindingMode,
    /// The binding pattern that names the local.
    pat: PatId,
    span: Span,
    /// The bindings of it in later alternatives of an or-pattern.
    others: Vec<PatId>,
}

/// The names of one pattern, in the order written.
#[derive(Default)]
struct Names {
    found: Vec<Bound>,
    /// Where each name is in `found`.
    at: HashMap<Symbol, usize>,
}

impl Names {
    fn get_mut(&mut self, name: Symbol) -> Option<&mut Bound> {
        let index = *self.at.get(&name)?;
        self.found.get_mut(index)
    }

    fn push(&mut self, bound: Bound) {
        self.at.insert(bound.name, self.found.len());
        self.found.push(bound);
    }
}

/// The `proc` closure being walked, whose body sees only what it lists.
#[derive(Clone, Copy)]
struct Barrier {
    /// How many scopes are outside the closure.
    outer: usize,
    /// Whether the list has `self`.
    captures_self: bool,
}

/// What a name is among the local scopes.
enum Lookup {
    /// A visible local.
    Found(Entry),
    /// A variable outside a `proc` closure that does not list it.
    NotCaptured(Entry),
    /// Not a local.
    Missing,
}

/// Walks one item, with a stack of local scopes.
struct Walker<'a, E: Extend<AirError>> {
    program: &'a Program,
    scopes: &'a Scopes,
    /// For each module, the traits in scope there.
    traits: &'a [TraitsByMember],
    out: &'a mut Resolution,
    errors: &'a mut E,
    hir: &'a Hir,
    file: FileId,
    module: ModuleId,
    /// The item whose references are being collected.
    owner: DefId,
    locals: Vec<Vec<(Symbol, Entry)>>,
    /// The lifetimes declared around what is being walked, as written.
    lifetimes: Vec<&'a [u8]>,
    /// For each scope, how many lifetimes were declared outside it.
    lifetime_marks: Vec<usize>,
    /// The innermost `proc` closure around what is being walked.
    barrier: Option<Barrier>,
    /// Whether the routine being walked has a `self` parameter.
    has_self: bool,
    /// Whether `Self` means something here: in an `impl`, a trait or a
    /// `const` that is a constraint.
    has_self_type: bool,
    /// The method call or path being resolved, to record the traits in
    /// scope for its member.
    member_at: Option<ExprId>,
}

impl<'a, E: Extend<AirError>> Walker<'a, E> {
    fn new(
        program: &'a Program,
        scopes: &'a Scopes,
        traits: &'a [TraitsByMember],
        out: &'a mut Resolution,
        errors: &'a mut E,
        owner: DefId,
        module: ModuleId,
    ) -> Self {
        Self {
            program,
            scopes,
            traits,
            out,
            errors,
            hir: &program.file(owner.file).hir,
            file: owner.file,
            module,
            owner,
            locals: Vec::new(),
            lifetimes: Vec::new(),
            lifetime_marks: Vec::new(),
            barrier: None,
            has_self: false,
            has_self_type: false,
            member_at: None,
        }
    }

    // ---- Scopes ----

    fn push(&mut self) {
        self.locals.push(Vec::new());
        self.lifetime_marks.push(self.lifetimes.len());
    }

    fn pop(&mut self) {
        self.locals.pop();
        if let Some(outside) = self.lifetime_marks.pop() {
            self.lifetimes.truncate(outside);
        }
    }

    fn lifetime_text(&self, lifetime: Lifetime) -> &'a [u8] {
        let span = lifetime.span;
        let bytes = self.program.file(self.file).source.bytes();
        bytes
            .get(span.start as usize..span.end as usize)
            .unwrap_or_default()
    }

    fn declare_lifetime(&mut self, lifetime: Lifetime) {
        let name = self.lifetime_text(lifetime);
        self.lifetimes.push(name);
    }

    /// Reports a lifetime that is used but not declared (Q33): `'_` names
    /// none, and there is no `'static`.
    fn use_lifetime(&mut self, lifetime: Lifetime) {
        let name = self.lifetime_text(lifetime);
        if name != b"'_" && !self.lifetimes.contains(&name) {
            self.errors.extend([AirError::UndeclaredLifetime {
                file: self.file,
                span: lifetime.span,
            }]);
        }
    }

    fn bind(&mut self, name: Symbol, entry: Entry) {
        if self.locals.is_empty() {
            self.push();
        }
        if let Some(scope) = self.locals.last_mut() {
            scope.push((name, entry));
        }
    }

    /// The innermost local named `name`, and whether it can be seen here.
    fn lookup(&self, name: Symbol) -> Lookup {
        let outer = self.barrier.map_or(0, |barrier| barrier.outer);
        for (depth, scope) in self.locals.iter().enumerate().rev() {
            if let Some(&(_, entry)) = scope.iter().rev().find(|(n, _)| *n == name) {
                let variable = matches!(entry, Entry::Local(Local::Binding { .. }));
                return if variable && depth < outer {
                    Lookup::NotCaptured(entry)
                } else {
                    Lookup::Found(entry)
                };
            }
        }
        Lookup::Missing
    }

    /// The innermost visible local named `name`.
    fn local(&self, name: Symbol) -> Option<Res> {
        match self.lookup(name) {
            Lookup::Found(Entry::Local(local)) => Some(Res::Local(local)),
            Lookup::Found(Entry::Def(def)) => Some(Res::Def(def)),
            Lookup::Found(Entry::Import(res)) => Some(res),
            Lookup::Found(Entry::Ambiguous) | Lookup::NotCaptured(_) | Lookup::Missing => None,
        }
    }

    /// True if `name` here is something two globs disagree on.
    fn is_ambiguous(&self, name: Symbol) -> bool {
        match self.lookup(name) {
            Lookup::Found(entry) => matches!(entry, Entry::Ambiguous),
            Lookup::NotCaptured(_) => false,
            Lookup::Missing => self.scopes.module(self.module).is_ambiguous(name),
        }
    }

    /// True if a block's globs make the first name of `path` ambiguous.
    fn starts_ambiguous(&self, path: &[PathSegment]) -> bool {
        matches!(
            path.first().map(|segment| segment.name),
            Some(SegmentName::Ident(name))
                if matches!(self.lookup(name), Lookup::Found(Entry::Ambiguous))
        )
    }

    fn ambiguous(&mut self, span: Span) {
        self.errors.extend([AirError::Ambiguous {
            file: self.file,
            span,
        }]);
    }

    /// A method or associated item named `member` may come from any trait
    /// in scope that declares it, as in Rust. They are recorded as
    /// referred to, so that their `impl`s are reached. A trait that isn't
    /// in scope here is as if it didn't exist. The name is recorded too,
    /// for an `impl` on a built-in type such as `impl[T] []T`.
    fn refer_traits(&mut self, member: Symbol) {
        let used = Reference::Member(member);
        let list = self.out.references.entry(self.owner).or_default();
        if !list.contains(&used) {
            list.push(used);
        }
        let program = self.program;
        let in_blocks: Vec<DefId> = self
            .locals
            .iter()
            .flatten()
            .filter_map(|&(_, entry)| match entry {
                Entry::Def(def) | Entry::Import(Res::Def(def)) => {
                    match self.followed(Res::Def(def)) {
                        Res::Def(def) => Some(def),
                        _ => None,
                    }
                }
                _ => None,
            })
            .filter(|&def| trait_members(program, def).any(|m| m == member))
            .collect();
        let traits = self.traits;
        let in_module = traits
            .get(self.module.0 as usize)
            .and_then(|by_member| by_member.get(&member));
        let mut found = Vec::new();
        for &def in in_module.into_iter().flatten().chain(&in_blocks) {
            self.refer(Res::Def(def));
            if !found.contains(&def) {
                found.push(def);
            }
        }
        if let Some(at) = self.member_at {
            self.out.member_traits.insert((self.file, at), found);
        }
    }

    /// The innermost item or import of a block named `name`: all that a
    /// `use` path can see of the block.
    fn item_named(&self, name: Symbol) -> Option<Res> {
        self.locals.iter().rev().find_map(|scope| {
            scope.iter().rev().find_map(|&(n, entry)| match entry {
                Entry::Def(def) if n == name => Some(Res::Def(def)),
                Entry::Import(res) if n == name => Some(res),
                _ => None,
            })
        })
    }

    /// The scopes as an item in the block sees them: no variables.
    fn item_scopes(&self) -> Vec<Vec<(Symbol, Entry)>> {
        self.locals
            .iter()
            .map(|scope| {
                scope
                    .iter()
                    .filter(|(_, entry)| !matches!(entry, Entry::Local(_)))
                    .copied()
                    .collect()
            })
            .collect()
    }

    /// Records that the block declares `name` as `res`, reporting a second
    /// thing of that name.
    fn declare(&mut self, name: Symbol, span: Span, res: Res, declared: &mut HashMap<Symbol, Res>) {
        if declared.insert(name, res).is_some_and(|old| old != res) {
            self.errors.extend([AirError::DuplicateName {
                file: self.file,
                span,
            }]);
        }
    }

    /// Resolves a block's `use`s into its scope, repeating while any new
    /// one resolves, as for a module's. `declared` has the block's items.
    fn imports(&mut self, imports: Vec<Import>, declared: &mut HashMap<Symbol, Res>) {
        let (program, scopes) = (self.program, self.scopes);
        let mut pending = imports;
        let mut globs = Vec::new();
        // Names that came from a glob, which anything explicit shadows, and
        // what each means: `None` if the globs disagree.
        let mut from_glob: HashMap<Symbol, Option<Res>> = HashMap::new();
        loop {
            let mut progress = false;
            let mut still = Vec::new();
            for import in pending {
                let ambiguous = self.starts_ambiguous(&import.path);
                let local = |name| self.item_named(name);
                let result = scopes.resolve_import(program, import.module, &import.path, &local);
                let (false, Ok(res)) = (ambiguous, result) else {
                    still.push(import);
                    continue;
                };
                progress = true;
                match import.binds {
                    Some((name, span)) => {
                        self.declare(name, span, res, declared);
                        self.bind(name, Entry::Import(res));
                    }
                    None => match (glob_source(program, res), import.path.last()) {
                        (Some(source), _) => globs.push(source),
                        (None, Some(segment)) => self.errors.extend([AirError::Unresolved {
                            file: import.file,
                            span: segment.span,
                        }]),
                        (None, None) => {}
                    },
                }
            }
            for &source in &globs {
                let scope = scopes.module(source);
                let names = scope.names().map(|(name, res)| (name, Some(res)));
                for (name, res) in names.chain(scope.ambiguous().map(|name| (name, None))) {
                    let merged = match from_glob.get(&name) {
                        _ if declared.contains_key(&name) => continue,
                        Some(&old) if old == res || old.is_none() => continue,
                        Some(_) => None,
                        None => res,
                    };
                    from_glob.insert(name, merged);
                    self.bind(name, merged.map_or(Entry::Ambiguous, Entry::Import));
                    progress = true;
                }
            }
            pending = still;
            if !progress || pending.is_empty() {
                break;
            }
        }
        for import in pending {
            let file = import.file;
            if self.starts_ambiguous(&import.path)
                && let Some(first) = import.path.first()
            {
                self.errors.extend([AirError::Ambiguous {
                    file,
                    span: first.span,
                }]);
                continue;
            }
            let local = |name| self.item_named(name);
            let result = scopes.resolve_import(program, import.module, &import.path, &local);
            self.errors.extend([match result {
                Err(PathError::Ambiguous(span)) => AirError::Ambiguous { file, span },
                Err(PathError::NotFound(span) | PathError::SuperAtRoot(span)) => {
                    AirError::Unresolved { file, span }
                }
                Err(PathError::Private(span)) => AirError::Private { file, span },
                Err(PathError::NotExported(span)) => AirError::NotExported { file, span },
                Ok(_) => continue,
            }]);
        }
    }

    /// True if a path starting with `first` names something the `proc`
    /// closure around it would have to list. `alone` is a one-name path.
    fn needs_capture(&self, first: SegmentName, alone: bool) -> bool {
        match first {
            SegmentName::Ident(name) => matches!(self.lookup(name), Lookup::NotCaptured(_)),
            // `self::..` is the module, not the receiver.
            SegmentName::SelfValue => {
                alone && self.barrier.is_some_and(|barrier| !barrier.captures_self)
            }
            _ => false,
        }
    }

    fn no_self(&mut self, span: Span) {
        self.errors.extend([AirError::NoSelf {
            file: self.file,
            span,
        }]);
    }

    fn not_captured(&mut self, span: Span) {
        self.errors.extend([AirError::NotCaptured {
            file: self.file,
            span,
        }]);
    }

    /// Records that the current item refers to `res`.
    fn refer(&mut self, res: Res) {
        let reference = match res {
            Res::Def(def) | Res::Variant { def, .. } | Res::Deferred { base: Some(def) } => {
                Reference::Def(def)
            }
            Res::Lang(item) => Reference::Lang(item),
            _ => return,
        };
        let list = self.out.references.entry(self.owner).or_default();
        if !list.contains(&reference) {
            list.push(reference);
        }
    }

    /// Resolves a written path, reporting it if it names nothing.
    fn path(&mut self, segments: &[PathSegment]) -> Option<Res> {
        // `self` alone is the receiver; `self::..` is the module.
        if let [only] = segments
            && only.name == SegmentName::SelfValue
            && !self.has_self
        {
            self.no_self(only.span);
            return None;
        }
        if let Some(first) = segments.first()
            && first.name == SegmentName::SelfType
            && !self.has_self_type
        {
            self.errors.extend([AirError::NoSelfType {
                file: self.file,
                span: first.span,
            }]);
            return None;
        }
        if self.starts_ambiguous(segments)
            && let Some(first) = segments.first()
        {
            self.ambiguous(first.span);
            return None;
        }
        if let Some(first) = segments.first()
            && self.needs_capture(first.name, segments.len() == 1)
        {
            // Not a fall back to an item of the same name: the variable
            // shadows it.
            self.not_captured(first.span);
            return None;
        }
        let result = {
            let local = |name| self.local(name);
            self.scopes
                .resolve_path(self.program, self.module, segments, &local)
        };
        match result {
            Ok(res) => {
                self.refer(res);
                // `S::new` or `T::Item` may be a trait's.
                if segments.len() > 1
                    && matches!(res, Res::Deferred { .. } | Res::Primitive(_))
                    && let Some(SegmentName::Ident(member)) = segments.last().map(|s| s.name)
                {
                    self.refer_traits(member);
                }
                Some(res)
            }
            Err(PathError::NotFound(span)) => {
                self.errors.extend([AirError::Unresolved {
                    file: self.file,
                    span,
                }]);
                None
            }
            Err(PathError::Ambiguous(span)) => {
                self.ambiguous(span);
                None
            }
            Err(PathError::Private(span)) => {
                self.errors.extend([AirError::Private {
                    file: self.file,
                    span,
                }]);
                None
            }
            Err(PathError::NotExported(span)) => {
                self.errors.extend([AirError::NotExported {
                    file: self.file,
                    span,
                }]);
                None
            }
            Err(PathError::SuperAtRoot(span)) => {
                self.errors.extend([AirError::SuperAtRoot {
                    file: self.file,
                    span,
                }]);
                None
            }
        }
    }

    fn path_ref(&mut self, path: PathRef) -> Option<Res> {
        match path {
            PathRef::Written(path) => {
                let segments = self.hir.list(path.segments);
                self.path(segments)
            }
            PathRef::Lang(item) => {
                let res = Res::Lang(item);
                self.refer(res);
                Some(res)
            }
        }
    }

    // ---- Items ----

    // ---- Expressions ----

    // ---- Patterns ----

    // ---- Types ----

    fn opt_ty(&mut self, ty: Option<TypeId>) {
        if let Some(ty) = ty {
            self.ty(ty);
        }
    }

    fn types(&mut self, list: cyallo_hir::hir::List<TypeId>) {
        for ty in self.hir.list(list).iter().copied() {
            self.ty(ty);
        }
    }

    fn ty(&mut self, id: TypeId) {
        let kind = self.hir.ty(id).kind;
        match kind {
            TypeKind::Error | TypeKind::World(_) => {}
            TypeKind::Path {
                path,
                args,
                constraints,
            } => {
                let segments = self.hir.list(path.segments);
                if let Some(res) = self.path(segments) {
                    self.out.types.insert((self.file, id), res);
                }
                if let Some(args) = args {
                    self.const_args(args);
                }
                // A constraint's name is the trait's associated `const`:
                // finding it needs the trait, which type checking resolves.
                for constraint in self.hir.list(constraints).iter().copied() {
                    self.ty(constraint.ty);
                }
            }
            TypeKind::Ref {
                lifetime, inner, ..
            } => {
                if let Some(lifetime) = lifetime {
                    self.use_lifetime(lifetime);
                }
                self.ty(inner);
            }
            TypeKind::Dyn { traits, lifetime } => {
                if let Some(lifetime) = lifetime {
                    self.use_lifetime(lifetime);
                }
                self.ty(traits);
            }
            TypeKind::Slice(inner) | TypeKind::Maybe(inner) | TypeKind::Pointer { inner, .. } => {
                self.ty(inner)
            }
            TypeKind::Qualified {
                self_ty, trait_ref, ..
            } => {
                self.ty(self_ty);
                self.ty(trait_ref);
            }
            TypeKind::Tuple(list) | TypeKind::Bounds(list) => self.types(list),
            TypeKind::Array { elem, len } => {
                self.ty(elem);
                self.expr(len);
            }
            TypeKind::Ranged { base, start, end } => {
                self.ty(base);
                for end in [start, end].into_iter().flatten() {
                    self.expr(end);
                }
            }
            TypeKind::Shape {
                gives_up, fields, ..
            } => {
                self.types(gives_up);
                for field in self.hir.list(fields).iter().copied() {
                    self.ty(field.ty);
                }
            }
            TypeKind::Enum {
                gives_up, variants, ..
            } => {
                self.types(gives_up);
                for variant in self.hir.list(variants).iter().copied() {
                    self.opt_ty(variant.payload);
                }
            }
            TypeKind::Trait { supertraits, items } => {
                let around = std::mem::replace(&mut self.has_self_type, true);
                self.types(supertraits);
                for member in self.hir.list(items).iter().copied() {
                    self.item(member);
                }
                self.has_self_type = around;
            }
            TypeKind::Routine { params, ret, .. } => {
                self.types(params);
                self.opt_ty(ret);
            }
        }
    }
}

/// The span of an item's name, for messages.
pub fn item_name(hir: &Hir, item: ItemId) -> Option<(Symbol, Span)> {
    match hir.item(item).kind {
        ItemKind::Const { name, .. } => Some((name.name, name.span)),
        ItemKind::Routine(routine) => Some((routine.name.name, routine.name.span)),
        ItemKind::Mod { name, .. } => Some((name.name, name.span)),
        _ => None,
    }
}
