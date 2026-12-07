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

use std::collections::{HashMap, HashSet};

use cyallo_hir::hir::{
    BindingMode, BindingName, CaptureTarget, Closure, ConstArg, ExprKind, FieldName, GenericParam,
    GenericParamKind, ItemKind, LiteralRest, ParamKind, PatKind, PathRef, PathSegment, Routine,
    SegmentName, StmtKind, TypeKind,
};
use cyallo_hir::{ExprId, Hir, ItemId, LangItem, PatId, StmtId, TypeId};
use cyallo_lexer::{Span, Symbol};

use crate::error::AirError;
use crate::program::{FileId, ModuleId, Program, to_index};
use crate::res::{DefId, Local, Res};
use crate::scope::{Import, PathError, Scopes, flatten, glob_source, trait_members};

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
        if let std::collections::hash_map::Entry::Vacant(entry) = self.modules.entry(def) {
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
        if let Res::Def(def) = res {
            for member in trait_members(program, def) {
                traits.entry(member).or_default().push(def);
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
    /// The innermost `proc` closure around what is being walked.
    barrier: Option<Barrier>,
    /// Whether the routine being walked has a `self` parameter.
    has_self: bool,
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
            barrier: None,
            has_self: false,
            member_at: None,
        }
    }

    // ---- Scopes ----

    fn push(&mut self) {
        self.locals.push(Vec::new());
    }

    fn pop(&mut self) {
        self.locals.pop();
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
                Entry::Def(def) | Entry::Import(Res::Def(def)) => Some(def),
                _ => None,
            })
            .filter(|&def| trait_members(program, def).contains(&member))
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

    fn item(&mut self, id: ItemId) {
        let item = *self.hir.item(id);
        match item.kind {
            ItemKind::Const { ty, value, .. } => {
                self.opt_ty(ty);
                if let Some(value) = value {
                    self.expr(value);
                }
            }
            ItemKind::Routine(routine) => self.routine(id, routine),
            ItemKind::Impl {
                generics,
                trait_ref,
                self_ty,
                items,
            } => {
                self.push();
                self.impl_header(id, generics, trait_ref, self_ty);
                for &member in self.hir.list(items) {
                    self.item(member);
                }
                self.pop();
            }
            ItemKind::Mod { .. } | ItemKind::Use(_) | ItemKind::Error => {}
        }
        if self.locals.is_empty() {
            let def = DefId {
                file: self.file,
                item: id,
            };
            if def == self.owner {
                self.out.add_def(def, self.module);
            }
        }
    }

    /// The header of the `impl` item `id`, recorded as an [`ImplInfo`].
    fn impl_header(
        &mut self,
        id: ItemId,
        generics: cyallo_hir::hir::List<GenericParam>,
        trait_ref: Option<TypeId>,
        self_ty: TypeId,
    ) {
        self.generics(id, generics, &mut HashSet::new());
        let trait_def = trait_ref.and_then(|t| self.ty_def(t));
        let self_def = self.ty_def(self_ty);
        self.out.impls.push(ImplInfo {
            def: DefId {
                file: self.file,
                item: id,
            },
            self_def,
            trait_def,
        });
    }

    /// Resolves a type and returns the item it names, if it is a path to
    /// one: `List` in `List(T)`.
    fn ty_def(&mut self, ty: TypeId) -> Option<DefId> {
        self.ty(ty);
        match self.out.types.get(&(self.file, ty)) {
            Some(Res::Def(def)) => Some(*def),
            _ => None,
        }
    }

    fn generics(
        &mut self,
        def_item: ItemId,
        generics: cyallo_hir::hir::List<GenericParam>,
        taken: &mut HashSet<Symbol>,
    ) {
        let def = DefId {
            file: self.file,
            item: def_item,
        };
        let params = self.hir.list(generics);
        // Lifetimes are checked with the borrow rules (Q32), not here.
        for (index, param) in params.iter().enumerate() {
            let GenericParamKind::Type { name, .. } = param.kind else {
                continue;
            };
            self.claim(name.name, name.span, taken);
            self.bind(
                name.name,
                Entry::Local(Local::GenericParam {
                    def,
                    index: to_index(index),
                }),
            );
        }
        for param in params {
            if let GenericParamKind::Type { bound, .. } = param.kind {
                self.opt_ty(bound);
            }
        }
    }

    fn routine(&mut self, id: ItemId, routine: Routine) {
        let def = DefId {
            file: self.file,
            item: id,
        };
        self.push();
        // The names of all the parameters, which may not repeat.
        let mut taken = HashSet::new();
        self.generics(id, routine.generics, &mut taken);
        let params = self.hir.list(routine.params);
        let around = self.has_self;
        self.has_self = params
            .iter()
            .any(|p| matches!(p.kind, ParamKind::SelfShort(_) | ParamKind::SelfTyped(_)));
        for (index, param) in params.iter().enumerate() {
            match param.kind {
                ParamKind::Value { pat, ty } => {
                    self.ty(ty);
                    self.bind_param(pat, &mut taken);
                }
                ParamKind::Const { name, ty } => {
                    self.ty(ty);
                    self.claim(name.name, name.span, &mut taken);
                    self.bind(
                        name.name,
                        Entry::Local(Local::ConstParam {
                            def,
                            index: to_index(index),
                        }),
                    );
                }
                // Lifetimes are checked with the borrow rules (Q32).
                ParamKind::SelfShort(_) | ParamKind::Lifetime(_) => {}
                ParamKind::SelfTyped(ty) => self.ty(ty),
            }
        }
        self.opt_ty(routine.ret);
        if let Some(body) = routine.body {
            self.expr(body);
        }
        self.pop();
        self.has_self = around;
    }

    // ---- Expressions ----

    fn exprs(&mut self, list: cyallo_hir::hir::List<ExprId>) {
        for &expr in self.hir.list(list).iter() {
            self.expr(expr);
        }
    }

    fn expr(&mut self, id: ExprId) {
        let kind = self.hir.expr(id).kind;
        match kind {
            ExprKind::Error
            | ExprKind::Lit(_)
            | ExprKind::Generated(_)
            | ExprKind::Underscore
            | ExprKind::Continue { .. } => {}
            ExprKind::Path(path) => {
                self.member_at = Some(id);
                let res = self.path_ref(path);
                self.member_at = None;
                if let Some(res) = res {
                    self.out.exprs.insert((self.file, id), res);
                }
            }
            ExprKind::Paren(inner) | ExprKind::Delete(inner) => self.expr(inner),
            ExprKind::Unary { operand, .. } => self.expr(operand),
            ExprKind::Alloc { value, .. } => self.expr(value),
            ExprKind::Tuple(list) | ExprKind::Array(list) => self.exprs(list),
            ExprKind::Repeat { value, count } => {
                self.expr(value);
                self.expr(count);
            }
            ExprKind::AnonLiteral { fields, rest } => self.literal(id, fields, rest),
            ExprKind::TypedLiteral { path, fields, rest } => {
                if let Some(res) = self.path_ref(path) {
                    self.out.exprs.insert((self.file, id), res);
                }
                self.literal(id, fields, rest);
            }
            ExprKind::Binary { first, rest } => {
                self.expr(first);
                for term in self.hir.list(rest).iter().copied() {
                    self.expr(term.operand);
                }
            }
            ExprKind::Assign { place, value, .. } => {
                self.expr(place);
                self.expr(value);
            }
            ExprKind::Cast { value, ty, .. } => {
                self.expr(value);
                self.ty(ty);
            }
            ExprKind::Call { callee, args } => {
                self.expr(callee);
                self.exprs(args);
            }
            ExprKind::MethodCall {
                receiver,
                method,
                generics,
                args,
            } => {
                self.member_at = Some(id);
                self.refer_traits(method.name);
                self.member_at = None;
                self.expr(receiver);
                if let Some(generics) = generics {
                    self.const_args(generics);
                }
                self.exprs(args);
            }
            ExprKind::Instantiate { target, args } => {
                self.expr(target);
                self.const_args(args);
            }
            ExprKind::ListInit {
                target,
                elements,
                count,
            } => {
                self.expr(target);
                self.exprs(elements);
                if let Some(count) = count {
                    self.expr(count);
                }
            }
            ExprKind::ObjectInit {
                target,
                fields,
                rest,
            } => {
                self.expr(target);
                self.literal(id, fields, rest);
            }
            ExprKind::Specialize { base, args } => {
                self.expr(base);
                self.const_args(args);
            }
            ExprKind::Field { base, .. } | ExprKind::TupleIndex { base, .. } => self.expr(base),
            ExprKind::Index { base, index } => {
                self.expr(base);
                self.expr(index);
            }
            ExprKind::Closure(closure) => self.closure(closure),
            ExprKind::If { arms, otherwise } => {
                // A condition's `let` bindings are seen by its own block only.
                for arm in self.hir.list(arms).iter().copied() {
                    self.push();
                    self.expr(arm.cond);
                    self.expr(arm.then);
                    self.pop();
                }
                if let Some(otherwise) = otherwise {
                    self.expr(otherwise);
                }
            }
            ExprKind::Let { pat, scrutinee } => {
                self.expr(scrutinee);
                self.bind_pat(pat);
            }
            ExprKind::Match { scrutinee, arms } => {
                self.expr(scrutinee);
                for arm in self.hir.list(arms).iter().copied() {
                    self.push();
                    self.bind_pat(arm.pat);
                    if let Some(guard) = arm.guard {
                        self.expr(guard);
                    }
                    self.expr(arm.body);
                    self.pop();
                }
            }
            ExprKind::Block { stmts, tail, .. } => self.block(stmts, tail),
            ExprKind::Loop { body, .. } => self.expr(body),
            ExprKind::Break { value, .. } | ExprKind::Return(value) => {
                if let Some(value) = value {
                    self.expr(value);
                }
            }
            ExprKind::Type(ty) => self.ty(ty),
        }
    }

    fn literal(
        &mut self,
        literal: ExprId,
        fields: cyallo_hir::hir::List<cyallo_hir::hir::FieldInit>,
        rest: Option<LiteralRest>,
    ) {
        for (index, field) in self.hir.list(fields).iter().enumerate() {
            match (field.value, field.name) {
                (Some(value), _) => self.expr(value),
                (None, FieldName::Ident(name)) => {
                    let segment = PathSegment {
                        name: SegmentName::Ident(name.name),
                        span: name.span,
                    };
                    if let Some(res) = self.path(&[segment]) {
                        self.out
                            .shorthands
                            .insert((self.file, literal, to_index(index)), res);
                    }
                }
                (None, FieldName::Lang(_)) => {}
            }
        }
        if let Some(base) = rest.and_then(|r| r.base) {
            self.expr(base);
        }
    }

    fn const_args(&mut self, args: cyallo_hir::hir::List<ConstArg>) {
        for arg in self.hir.list(args).iter().copied() {
            match arg {
                ConstArg::Type(ty) => self.ty(ty),
                ConstArg::Expr(expr) => self.expr(expr),
                ConstArg::Lifetime(_) => {}
            }
        }
    }

    fn closure(&mut self, closure: Closure) {
        // What the list brings into the body. Only a `proc` closure has one.
        let mut listed = Vec::new();
        let mut captures_self = false;
        if let Some(captures) = closure.captures {
            // One entry per variable, whatever its mode; `None` is `self`.
            let mut captured = HashSet::new();
            for capture in self.hir.list(captures).iter().copied() {
                let name = match capture.target {
                    CaptureTarget::Ident(name) => Some(name),
                    CaptureTarget::SelfValue => None,
                };
                if !captured.insert(name) {
                    self.errors.extend([AirError::DuplicateCapture {
                        file: self.file,
                        span: capture.span,
                    }]);
                    continue;
                }
                let Some(name) = name else {
                    if !self.has_self {
                        self.no_self(capture.span);
                    } else if self.needs_capture(SegmentName::SelfValue, true) {
                        self.not_captured(capture.span);
                    }
                    captures_self = true;
                    continue;
                };
                match self.lookup(name) {
                    Lookup::Found(entry) => listed.push((name, entry)),
                    Lookup::NotCaptured(entry) => {
                        self.not_captured(capture.span);
                        // Listed all the same, to report it only once.
                        listed.push((name, entry));
                    }
                    Lookup::Missing => self.errors.extend([AirError::Unresolved {
                        file: self.file,
                        span: capture.span,
                    }]),
                }
            }
        }
        let around = self.barrier;
        if closure.captures.is_some() {
            self.barrier = Some(Barrier {
                outer: self.locals.len(),
                captures_self,
            });
        }
        self.push();
        for (name, entry) in listed {
            self.bind(name, entry);
        }
        let mut taken = HashSet::new();
        for param in self.hir.list(closure.params).iter().copied() {
            if let Some(ty) = param.ty {
                self.ty(ty);
            }
            self.bind_param(param.pat, &mut taken);
        }
        self.opt_ty(closure.ret);
        self.expr(closure.body);
        self.pop();
        self.barrier = around;
    }

    /// A block: its items and `use`s first, visible in the whole block,
    /// then its statements in order.
    fn block(&mut self, stmts: cyallo_hir::hir::List<StmtId>, tail: Option<ExprId>) {
        self.push();
        let stmts = self.hir.list(stmts);
        let mut items = Vec::new();
        let mut declared = HashMap::new();
        let mut imports = Vec::new();
        for &stmt in stmts {
            if let StmtKind::Item(item) = self.hir.stmt(stmt).kind {
                let def = DefId {
                    file: self.file,
                    item,
                };
                let named = match self.hir.item(item).kind {
                    ItemKind::Const { name, .. } => Some(name),
                    ItemKind::Routine(r) => Some(r.name),
                    ItemKind::Use(tree) => {
                        flatten(self.hir, self.module, self.file, tree, &[], &mut imports);
                        None
                    }
                    ItemKind::Mod { name, .. } => {
                        self.errors.extend([AirError::ModuleInBlock {
                            file: self.file,
                            span: name.span,
                        }]);
                        None
                    }
                    ItemKind::Impl { .. } | ItemKind::Error => None,
                };
                if let Some(name) = named {
                    self.declare(name.name, name.span, Res::Def(def), &mut declared);
                    self.bind(name.name, Entry::Def(def));
                }
                items.push(def);
            }
        }
        self.imports(imports, &mut declared);
        // An item in the block sees the same, but none of the variables.
        let item_scopes = self.item_scopes();
        for def in items {
            let mut walker = Walker::new(
                self.program,
                self.scopes,
                self.traits,
                self.out,
                self.errors,
                def,
                self.module,
            );
            walker.locals.clone_from(&item_scopes);
            walker.item(def.item);
            self.out.add_def(def, self.module);
        }
        for &stmt in stmts {
            match self.hir.stmt(stmt).kind {
                StmtKind::Let {
                    pat,
                    ty,
                    init,
                    otherwise,
                } => {
                    if let Some(init) = init {
                        self.expr(init);
                    }
                    if let Some(otherwise) = otherwise {
                        self.expr(otherwise);
                    }
                    self.opt_ty(ty);
                    self.bind_pat(pat);
                }
                StmtKind::Expr { expr, .. } => self.expr(expr),
                StmtKind::Item(_) | StmtKind::Empty | StmtKind::Error => {}
            }
        }
        if let Some(tail) = tail {
            self.expr(tail);
        }
        self.pop();
    }

    // ---- Patterns ----

    /// Resolves the paths in a pattern and binds its names.
    fn bind_pat(&mut self, id: PatId) {
        self.bind_param(id, &mut HashSet::new());
    }

    /// [`Self::bind_pat`] for one of the parameters of a routine or closure:
    /// `taken` has the names of the earlier ones.
    fn bind_param(&mut self, id: PatId, taken: &mut HashSet<Symbol>) {
        let mut names = Names::default();
        self.pattern(id, &mut names);
        for bound in names.found {
            self.claim(bound.name, bound.span, taken);
            for other in bound.others {
                self.out.alternatives.insert((self.file, other), bound.pat);
            }
            self.bind(
                bound.name,
                Entry::Local(Local::Binding {
                    file: self.file,
                    pat: bound.pat,
                }),
            );
        }
    }

    /// Takes `name`, reporting it if it is taken already.
    fn claim(&mut self, name: Symbol, span: Span, taken: &mut HashSet<Symbol>) {
        if !taken.insert(name) {
            self.duplicate_binding(span);
        }
    }

    fn duplicate_binding(&mut self, span: Span) {
        self.errors.extend([AirError::DuplicateBinding {
            file: self.file,
            span,
        }]);
    }

    /// Adds `bound` to the names of a pattern, which may not repeat one.
    fn add_bound(&mut self, names: &mut Names, bound: Bound) {
        if names.at.contains_key(&bound.name) {
            self.duplicate_binding(bound.span);
        } else {
            names.push(bound);
        }
    }

    /// Resolves the paths in a pattern and gathers the names it binds.
    fn pattern(&mut self, id: PatId, names: &mut Names) {
        let kind = self.hir.pat(id).kind;
        match kind {
            PatKind::Error | PatKind::Wild | PatKind::Rest | PatKind::Lit { .. } => {}
            PatKind::Binding { mode, name, sub } => {
                if let BindingName::Ident(ident) = name {
                    // It could name a constant, so it has to mean one thing.
                    let ambiguous = self.is_ambiguous(ident.name);
                    if ambiguous {
                        self.ambiguous(ident.span);
                    }
                    let names_const = if sub.is_none() {
                        self.names_const(ident.name)
                    } else {
                        None
                    };
                    if let Some(res) = names_const {
                        self.refer(res);
                        self.out.pats.insert((self.file, id), res);
                    } else {
                        // A capital first letter usually means a `const` that
                        // isn't in scope, which as a binding matches anything
                        // (Q24, AIR 3). `X @ pat` is plainly a binding.
                        if sub.is_none()
                            && !ambiguous
                            && self
                                .program
                                .name(ident.name)
                                .starts_with(|c: char| c.is_uppercase())
                        {
                            self.errors.extend([AirError::CapitalBinding {
                                file: self.file,
                                span: ident.span,
                            }]);
                        }
                        self.add_bound(
                            names,
                            Bound {
                                name: ident.name,
                                mode,
                                pat: id,
                                span: ident.span,
                                others: Vec::new(),
                            },
                        );
                    }
                }
                if let Some(sub) = sub {
                    self.pattern(sub, names);
                }
            }
            PatKind::Range { start, end, .. } => {
                if let Some(start) = start {
                    self.pattern(start, names);
                }
                if let Some(end) = end {
                    self.pattern(end, names);
                }
            }
            PatKind::Path(path) => {
                if let Some(res) = self.path_ref(path) {
                    self.out.pats.insert((self.file, id), res);
                }
            }
            PatKind::Or(list) => {
                let alternatives = self.hir.list(list);
                self.or_pattern(alternatives, names);
            }
            PatKind::Tuple(list) => {
                for pat in self.hir.list(list).iter().copied() {
                    self.pattern(pat, names);
                }
            }
            PatKind::Paren(inner) => self.pattern(inner, names),
            PatKind::TupleStruct { path, elems } => {
                if let Some(res) = self.path_ref(path) {
                    self.out.pats.insert((self.file, id), res);
                }
                for pat in self.hir.list(elems).iter().copied() {
                    self.pattern(pat, names);
                }
            }
            PatKind::Struct { path, fields, .. } => {
                if let Some(res) = self.path_ref(path) {
                    self.out.pats.insert((self.file, id), res);
                }
                for field in self.hir.list(fields).iter().copied() {
                    self.pattern(field.pat, names);
                }
            }
            PatKind::AnonStruct { fields, .. } => {
                for field in self.hir.list(fields).iter().copied() {
                    self.pattern(field.pat, names);
                }
            }
        }
    }

    /// Every alternative must bind the same names in the same way (as in
    /// Rust), and each name is one local, whichever alternative matched.
    fn or_pattern(&mut self, alternatives: &[PatId], names: &mut Names) {
        let mut all = Names::default();
        // How many alternatives bind each name.
        let mut count: HashMap<Symbol, usize> = HashMap::new();
        let mut broken = false;
        for &alternative in alternatives {
            broken |= matches!(self.hir.pat(alternative).kind, PatKind::Error);
            let mut own = Names::default();
            self.pattern(alternative, &mut own);
            for bound in own.found {
                *count.entry(bound.name).or_default() += 1;
                match all.get_mut(bound.name) {
                    Some(first) => {
                        if first.mode != bound.mode {
                            self.errors.extend([AirError::BoundDifferently {
                                file: self.file,
                                span: bound.span,
                            }]);
                        }
                        first.others.push(bound.pat);
                        first.others.extend(bound.others);
                    }
                    None => all.push(bound),
                }
            }
        }
        for bound in all.found {
            // A syntax error may have taken a binding with it.
            if !broken && count.get(&bound.name) != Some(&alternatives.len()) {
                self.errors.extend([AirError::NotInEveryAlternative {
                    file: self.file,
                    span: bound.span,
                }]);
            }
            self.add_bound(names, bound);
        }
    }

    /// `Some(res)` if `name`, written alone in a pattern, names a `const`
    /// item or a variant (not a variable), so it is a path pattern rather
    /// than a binding.
    fn names_const(&self, name: Symbol) -> Option<Res> {
        let res = match self.lookup(name) {
            // A variable counts even where a `proc` closure hides it.
            Lookup::NotCaptured(_) | Lookup::Found(Entry::Local(_)) => return None,
            Lookup::Found(Entry::Def(def)) => Res::Def(def),
            Lookup::Found(Entry::Import(res)) => res,
            Lookup::Found(Entry::Ambiguous) => return None,
            Lookup::Missing => self.scopes.module(self.module).get(name)?,
        };
        match res {
            Res::Def(def) => match self.program.file(def.file).hir.item(def.item).kind {
                ItemKind::Const { .. } => Some(Res::Def(def)),
                _ => None,
            },
            Res::Variant { def, index } => Some(Res::Variant { def, index }),
            _ => None,
        }
    }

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
            TypeKind::Paren(inner)
            | TypeKind::Slice(inner)
            | TypeKind::Dyn(inner)
            | TypeKind::Maybe(inner)
            | TypeKind::Ref { inner, .. }
            | TypeKind::Pointer { inner, .. } => self.ty(inner),
            TypeKind::Tuple(list) | TypeKind::Bounds(list) => self.types(list),
            TypeKind::Array { elem, len } => {
                self.ty(elem);
                self.expr(len);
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
                self.types(supertraits);
                for member in self.hir.list(items).iter().copied() {
                    self.item(member);
                }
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
