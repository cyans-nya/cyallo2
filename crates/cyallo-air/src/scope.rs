//! Module scopes: the names each module defines and imports, and the
//! resolution of paths through them.
//!
//! *Assumed (follows from S3):* one namespace per module. Every named type
//! is a `const` item, so types and values share names, and Rust's split
//! between the two isn't needed.
//!
//! *Assumed (follows Rust, S17):* a path starts at `crate`, `self`,
//! `super`, `Self`, a name in the current module, another component bound
//! by name (`core`), or a built-in type. `use` items are resolved together,
//! repeating until no more resolve, so their order doesn't matter. An
//! explicit item or import shadows a glob import, and a name that two globs
//! give different meanings is ambiguous: an error where it is used.
//!
//! Visibility has three levels (S18, Q23.2): an unmarked item or import is
//! visible in its whole component, a `pub` one in other components too,
//! and a `priv` one only in its module and the modules inside it. A glob
//! brings what the importing module can see, and re-exports it no further
//! than both the name and the glob allow.

use hashbrown::{HashMap, HashSet};

use cyallo_hir::hir::{ExprKind, TypeKind};
use cyallo_hir::hir::{ItemKind, PathRef, PathSegment, SegmentName, UseTree, UseTreeKind};
use cyallo_hir::{ExprId, Hir, ItemId, TypeId};
use cyallo_lexer::{Span, Symbol};

use crate::error::AirError;
use crate::prim::Prim;
use crate::program::{FileId, ModuleId, Program};
use crate::res::{DefId, Res};

/// The name `core` is bound under.
const CORE: &str = "core";

/// The module of `core` that every module imports.
const PRELUDE: &str = "prelude";

/// How many `const`s that only name another [`followed`] goes through.
const MAX_ALIASES: usize = 64;

/// The names of one module.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModuleScope {
    names: HashMap<Symbol, Res>,
    /// Names that came from a glob import, which anything explicit shadows.
    from_glob: HashSet<Symbol>,
    /// Names that globs give different meanings. They are not in `names`.
    ambiguous: HashSet<Symbol>,
    /// How far each name is visible. A name missing here is visible in the
    /// component.
    levels: HashMap<Symbol, Level>,
}

/// One name a glob gives a module: the module, the name, what it means
/// (`None` if ambiguous) and how far it is visible.
type GlobName = (u32, u32, Option<Res>, Option<Level>);

/// Buffers [`Scopes::apply_globs`] refills each round of resolving imports.
#[derive(Default)]
struct GlobScratch {
    names: Vec<(Symbol, Option<Res>, Level)>,
    before: Vec<GlobName>,
    after: Vec<GlobName>,
}

/// How far a name is visible (S18): a `priv` item only in its module and
/// the modules inside it, an unmarked one in its whole component, and a
/// `pub` one everywhere. Ordered from the narrowest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// `priv`.
    Priv,
    /// No marker.
    Component,
    /// `pub`.
    Pub,
}

impl From<cyallo_hir::hir::Visibility> for Level {
    fn from(visibility: cyallo_hir::hir::Visibility) -> Self {
        match visibility {
            cyallo_hir::hir::Visibility::Priv => Self::Priv,
            cyallo_hir::hir::Visibility::Component => Self::Component,
            cyallo_hir::hir::Visibility::Pub => Self::Pub,
        }
    }
}

impl ModuleScope {
    /// What `name` means in this module, if anything.
    pub fn get(&self, name: Symbol) -> Option<Res> {
        self.names.get(&name).copied()
    }

    /// Every name, in no particular order.
    pub fn names(&self) -> impl Iterator<Item = (Symbol, Res)> + '_ {
        self.names.iter().map(|(&name, &res)| (name, res))
    }

    /// How far `name` is visible.
    pub fn level(&self, name: Symbol) -> Level {
        self.levels.get(&name).copied().unwrap_or(Level::Component)
    }

    /// True if globs give `name` different meanings.
    pub fn is_ambiguous(&self, name: Symbol) -> bool {
        self.ambiguous.contains(&name)
    }

    /// Every ambiguous name, in no particular order.
    pub(crate) fn ambiguous(&self) -> impl Iterator<Item = Symbol> + '_ {
        self.ambiguous.iter().copied()
    }

    /// Forgets everything that came from a glob.
    fn drop_globs(&mut self) {
        for name in self.from_glob.drain() {
            self.names.remove(&name);
            self.levels.remove(&name);
        }
        self.ambiguous.clear();
    }

    /// Takes `name` from a glob, where it means `res`, or is ambiguous
    /// already, visible as far as `level`. Returns whether that changed
    /// anything.
    fn add_from_glob(&mut self, name: Symbol, res: Option<Res>, level: Level) -> bool {
        let explicit = self.names.contains_key(&name) && !self.from_glob.contains(&name);
        if explicit || self.ambiguous.contains(&name) {
            return false;
        }
        match (self.names.get(&name).copied(), res) {
            (None, Some(res)) => {
                self.names.insert(name, res);
                self.from_glob.insert(name);
                self.levels.insert(name, level);
            }
            (Some(old), Some(res)) if old == res => return false,
            _ => {
                self.names.remove(&name);
                self.from_glob.remove(&name);
                self.levels.remove(&name);
                self.ambiguous.insert(name);
            }
        }
        true
    }
}

/// Why a path did not resolve.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathError {
    /// The segment at `span` names nothing.
    NotFound(Span),
    /// `super` in a root module.
    SuperAtRoot(Span),
    /// The segment at `span` names something two globs disagree on.
    Ambiguous(Span),
    /// The segment at `span` names a `priv` item of a module the path is
    /// not inside.
    Private(Span),
    /// The segment at `span` names an item of another component that is
    /// not `pub`.
    NotExported(Span),
}

/// One `use` tree, flattened: a path to import, and how.
#[derive(Clone, Debug)]
pub(crate) struct Import {
    pub(crate) module: ModuleId,
    pub(crate) file: FileId,
    pub(crate) path: Vec<PathSegment>,
    /// The name it binds; `None` for a glob.
    pub(crate) binds: Option<(Symbol, Span)>,
    /// How far what it imports is visible in `module`: the `use` item's
    /// own visibility.
    pub(crate) level: Level,
}

/// Every module's scope, and the built-in type names.
#[derive(Clone, Debug)]
pub struct Scopes {
    modules: Vec<ModuleScope>,
    primitives: Vec<Symbol>,
    /// What the value of each module's `const X = path;` names, by the
    /// value: known before anything is walked, for [`followed`].
    aliases: HashMap<(FileId, ExprId), Res>,
}

impl Scopes {
    /// The scope of `module`.
    pub fn module(&self, module: ModuleId) -> &ModuleScope {
        &self.modules[module.0 as usize]
    }

    /// True if `name` is a built-in type.
    pub fn is_primitive(&self, name: Symbol) -> bool {
        self.primitives.contains(&name)
    }

    /// Builds every module's scope: its items, then its imports.
    pub fn build(program: &Program, errors: &mut impl Extend<AirError>) -> Self {
        let primitives = Prim::ALL
            .iter()
            .filter_map(|p| program.intern(p.name()))
            .collect();
        let mut scopes = Self {
            modules: vec![ModuleScope::default(); program.modules.len()],
            primitives,
            aliases: HashMap::default(),
        };
        let mut imports = Vec::new();
        for (index, module) in program.modules.iter().enumerate() {
            let id = ModuleId(crate::program::to_index(index));
            let file = program.file(module.file);
            for &item_id in file.hir.list(module.items) {
                let item = file.hir.item(item_id);
                let def = DefId {
                    file: module.file,
                    item: item_id,
                };
                let level = Level::from(item.visibility);
                let named = match item.kind {
                    ItemKind::Const { name, .. } => Some((name.name, name.span, Res::Def(def))),
                    ItemKind::Routine(routine) => {
                        Some((routine.name.name, routine.name.span, Res::Def(def)))
                    }
                    ItemKind::Mod { name, .. } => module
                        .children
                        .iter()
                        .find(|(child, _)| *child == name.name)
                        .map(|&(_, child)| (name.name, name.span, Res::Module(child))),
                    ItemKind::Use(tree) => {
                        let from = imports.len();
                        flatten(&file.hir, id, module.file, tree, &[], &mut imports);
                        for import in &mut imports[from..] {
                            import.level = level;
                        }
                        None
                    }
                    ItemKind::Impl { .. } | ItemKind::Error => None,
                };
                if let Some((name, span, res)) = named {
                    scopes.define(id, name, res, module.file, span, errors);
                    scopes.modules[index].levels.insert(name, level);
                }
            }
        }
        scopes.resolve_imports(program, imports, errors);
        scopes.add_prelude(program);
        scopes.resolve_aliases(program);
        scopes
    }

    /// What the path `value`, a module's `const`'s whole value, names.
    pub(crate) fn alias(&self, file: FileId, value: ExprId) -> Option<Res> {
        self.aliases.get(&(file, value)).copied()
    }

    /// Fills `aliases`. A path that names nothing is reported when its
    /// `const` is walked.
    fn resolve_aliases(&mut self, program: &Program) {
        for (index, module) in program.modules.iter().enumerate() {
            let id = ModuleId(crate::program::to_index(index));
            let hir = &program.file(module.file).hir;
            for &item in hir.list(module.items) {
                let ItemKind::Const {
                    value: Some(value), ..
                } = hir.item(item).kind
                else {
                    continue;
                };
                let ExprKind::Path(PathRef::Written(path)) = hir.expr(value).kind else {
                    continue;
                };
                if let Ok(res) = self.resolve_path(program, id, hir.list(path.segments), &|_| None)
                {
                    self.aliases.insert((module.file, value), res);
                }
            }
        }
    }

    /// Gives every module of a component that has `core` the names of
    /// `core::prelude`, where the module has no name of its own: the
    /// prelude ranks below the module's items, imports and glob imports,
    /// as in Rust.
    fn add_prelude(&mut self, program: &Program) {
        let Some(core_name) = program.intern(CORE) else {
            return;
        };
        let Some(prelude_name) = program.intern(PRELUDE) else {
            return;
        };
        for (index, module) in program.modules.iter().enumerate() {
            let externs = &program.component(module.component).externs;
            let Some(&(_, core)) = externs.iter().find(|(name, _)| *name == core_name) else {
                continue;
            };
            let core_root = program.module(program.component(core).root);
            let Some(&(_, prelude)) = core_root
                .children
                .iter()
                .find(|(name, _)| *name == prelude_name)
            else {
                continue;
            };
            let names: Vec<(Symbol, Res)> = self.module(prelude).names().collect();
            let scope = &mut self.modules[index];
            for (name, res) in names {
                // The prelude's names are not re-exported from the module.
                if !scope.ambiguous.contains(&name) && !scope.names.contains_key(&name) {
                    scope.names.insert(name, res);
                    scope.levels.insert(name, Level::Priv);
                }
            }
        }
    }

    /// Adds an explicit name, reporting a clash with another explicit one.
    fn define(
        &mut self,
        module: ModuleId,
        name: Symbol,
        res: Res,
        file: FileId,
        span: Span,
        errors: &mut impl Extend<AirError>,
    ) {
        let scope = &mut self.modules[module.0 as usize];
        let from_glob = scope.from_glob.remove(&name);
        scope.ambiguous.remove(&name);
        match scope.names.insert(name, res) {
            Some(old) if old != res && !from_glob => {
                errors.extend([AirError::DuplicateName { file, span }]);
            }
            _ => {}
        }
    }

    /// Resolves `use` items, repeating while any new one resolves.
    fn resolve_imports(
        &mut self,
        program: &Program,
        imports: Vec<Import>,
        errors: &mut impl Extend<AirError>,
    ) {
        let mut pending: Vec<Import> = imports;
        let mut globs: Vec<Glob> = Vec::new();
        let mut scratch = GlobScratch::default();
        loop {
            let mut progress = false;
            let mut still = Vec::new();
            for import in pending {
                match self.resolve_import(program, import.module, &import.path, &|_| None) {
                    Ok(res) => {
                        progress = true;
                        match import.binds {
                            Some((name, span)) => {
                                self.define(import.module, name, res, import.file, span, errors);
                                self.modules[import.module.0 as usize]
                                    .levels
                                    .insert(name, import.level);
                            }
                            None => match (glob_source(program, res), import.path.last()) {
                                (Some(source), _) => globs.push(Glob {
                                    into: import.module,
                                    from: source,
                                    level: import.level,
                                }),
                                (None, Some(segment)) => errors.extend([AirError::Unresolved {
                                    file: import.file,
                                    span: segment.span,
                                }]),
                                (None, None) => {}
                            },
                        }
                    }
                    Err(_) => still.push(import),
                }
            }
            progress |= self.apply_globs(program, &globs, &mut scratch);
            pending = still;
            if !progress || pending.is_empty() {
                break;
            }
        }
        for import in pending {
            let file = import.file;
            errors.extend([
                match self.resolve_import(program, import.module, &import.path, &|_| None) {
                    Err(PathError::Ambiguous(span)) => AirError::Ambiguous { file, span },
                    Err(PathError::NotFound(span) | PathError::SuperAtRoot(span)) => {
                        AirError::Unresolved { file, span }
                    }
                    Err(PathError::Private(span)) => AirError::Private { file, span },
                    Err(PathError::NotExported(span)) => AirError::NotExported { file, span },
                    Ok(_) => continue,
                },
            ]);
        }
    }

    /// Gives each module the names its globs bring, starting over so that a
    /// name an explicit import has since replaced doesn't linger. Returns
    /// whether anything differs from before.
    fn apply_globs(
        &mut self,
        program: &Program,
        globs: &[Glob],
        scratch: &mut GlobScratch,
    ) -> bool {
        // Only what globs give changes here, so only that is compared.
        self.glob_names(&mut scratch.before);
        for scope in &mut self.modules {
            scope.drop_globs();
        }
        let names = &mut scratch.names;
        let mut changed = true;
        while changed {
            changed = false;
            for glob in globs {
                // A glob brings only what the importing module can see, and
                // re-exports it no further than both it and the glob allow.
                let source = self.module(glob.from);
                names.clear();
                names.extend(
                    source
                        .names()
                        .filter(|&(name, _)| {
                            sees(program, glob.into, glob.from, source.level(name))
                        })
                        .map(|(name, res)| (name, Some(res), source.level(name).min(glob.level)))
                        .chain(source.ambiguous().map(|name| (name, None, Level::Priv))),
                );
                let scope = &mut self.modules[glob.into.0 as usize];
                for &(name, res, level) in names.iter() {
                    changed |= scope.add_from_glob(name, res, level);
                }
            }
        }
        self.glob_names(&mut scratch.after);
        scratch.before != scratch.after
    }

    /// What globs give every module, in order: refills `out`.
    fn glob_names(&self, out: &mut Vec<GlobName>) {
        out.clear();
        for (module, scope) in (0u32..).zip(&self.modules) {
            out.extend(scope.from_glob.iter().map(|&name| {
                (
                    module,
                    name.0,
                    scope.names.get(&name).copied(),
                    scope.levels.get(&name).copied(),
                )
            }));
            out.extend(
                scope
                    .ambiguous
                    .iter()
                    .map(|&name| (module, name.0, None, None)),
            );
        }
        out.sort_unstable_by_key(|&(module, name, ..)| (module, name));
    }

    /// [`Self::resolve_path`] for a `use`, which imports modules, items and
    /// variants. A path that goes on into something only types can show,
    /// such as a variant that isn't there or an associated item, is not
    /// found.
    pub(crate) fn resolve_import(
        &self,
        program: &Program,
        module: ModuleId,
        path: &[PathSegment],
        local: &dyn Fn(Symbol) -> Option<Res>,
    ) -> Result<Res, PathError> {
        match (
            self.resolve_path(program, module, path, local)?,
            path.last(),
        ) {
            (Res::Deferred { .. } | Res::Primitive(_), Some(last)) if path.len() > 1 => {
                Err(PathError::NotFound(last.span))
            }
            (res, _) => Ok(res),
        }
    }

    /// Resolves `path` as written in `module`. `local` answers for a first
    /// segment that names a local, such as a generic parameter, or an item
    /// or import of a block.
    pub fn resolve_path(
        &self,
        program: &Program,
        module: ModuleId,
        path: &[PathSegment],
        local: &dyn Fn(Symbol) -> Option<Res>,
    ) -> Result<Res, PathError> {
        let Some((first, rest)) = path.split_first() else {
            return Ok(Res::Deferred { base: None });
        };
        let mut current = match first.name {
            SegmentName::Crate => {
                let component = program.module(module).component;
                Res::Module(program.component(component).root)
            }
            SegmentName::SelfValue if rest.is_empty() => return Ok(Res::SelfValue),
            SegmentName::SelfValue => Res::Module(module),
            SegmentName::Super => match program.module(module).parent {
                Some(parent) => Res::Module(parent),
                None => return Err(PathError::SuperAtRoot(first.span)),
            },
            SegmentName::SelfType if rest.is_empty() => return Ok(Res::SelfType),
            SegmentName::SelfType => return Ok(Res::Deferred { base: None }),
            SegmentName::Ident(name) => {
                match local(name) {
                    // What a local variable or parameter has behind `::`
                    // only types can show.
                    Some(res @ Res::Local(_)) if rest.is_empty() => return Ok(res),
                    Some(Res::Local(_)) => return Ok(Res::Deferred { base: None }),
                    // A block's item or import: the path goes on from it.
                    Some(res) => res,
                    None if self.module(module).is_ambiguous(name) => {
                        return Err(PathError::Ambiguous(first.span));
                    }
                    None => match self.lookup_root(program, module, name) {
                        Some(res) => res,
                        None => return Err(PathError::NotFound(first.span)),
                    },
                }
            }
        };
        for (i, segment) in rest.iter().enumerate() {
            let last = i + 1 == rest.len();
            current = match (current, segment.name) {
                (Res::Module(m), SegmentName::Super) => match program.module(m).parent {
                    Some(parent) => Res::Module(parent),
                    None => return Err(PathError::SuperAtRoot(segment.span)),
                },
                (Res::Module(m), SegmentName::Ident(name)) => {
                    self.member(program, module, m, name, segment.span)?
                }
                (Res::Component(c), SegmentName::Ident(name)) => self.member(
                    program,
                    module,
                    program.component(c).root,
                    name,
                    segment.span,
                )?,
                (Res::Def(def), SegmentName::Ident(name)) if last => {
                    match variant_index(program, def, name) {
                        Some(index) => Res::Variant { def, index },
                        None => Res::Deferred { base: Some(def) },
                    }
                }
                (Res::Def(def), _) => return Ok(Res::Deferred { base: Some(def) }),
                (Res::Deferred { .. } | Res::Primitive(_), _) => return Ok(current),
                _ => return Err(PathError::NotFound(segment.span)),
            };
        }
        Ok(current)
    }

    /// The name `name` of `module`, written at `span` in `from`, if `from`
    /// can see it (S18).
    fn member(
        &self,
        program: &Program,
        from: ModuleId,
        module: ModuleId,
        name: Symbol,
        span: Span,
    ) -> Result<Res, PathError> {
        let scope = self.module(module);
        match scope.get(name) {
            Some(_) if !sees(program, from, module, scope.level(name)) => {
                Err(match scope.level(name) {
                    Level::Priv => PathError::Private(span),
                    _ => PathError::NotExported(span),
                })
            }
            Some(res) => Ok(res),
            None if scope.is_ambiguous(name) => Err(PathError::Ambiguous(span)),
            None => Err(PathError::NotFound(span)),
        }
    }

    /// A path's first name: the module's own, another component's, or a
    /// built-in type.
    fn lookup_root(&self, program: &Program, module: ModuleId, name: Symbol) -> Option<Res> {
        if let Some(res) = self.module(module).get(name) {
            return Some(res);
        }
        let component = program.module(module).component;
        if let Some(&(_, other)) = program
            .component(component)
            .externs
            .iter()
            .find(|(n, _)| *n == name)
        {
            return Some(Res::Component(other));
        }
        self.is_primitive(name).then_some(Res::Primitive(name))
    }
}

/// A glob import: `into` takes the names of `from` it can see, visible no
/// further than `level`, the `use` item's own visibility.
#[derive(Clone, Copy, Debug)]
struct Glob {
    into: ModuleId,
    from: ModuleId,
    level: Level,
}

/// True if code in `from` can see a name of `owner` visible as far as
/// `level`.
fn sees(program: &Program, from: ModuleId, owner: ModuleId, level: Level) -> bool {
    match level {
        Level::Pub => true,
        Level::Component => program.module(from).component == program.module(owner).component,
        Level::Priv => is_within(program, from, owner),
    }
}

/// True if `module` is `outer` or inside it, so it sees `outer`'s private
/// names.
fn is_within(program: &Program, module: ModuleId, outer: ModuleId) -> bool {
    let mut current = Some(module);
    while let Some(m) = current {
        if m == outer {
            return true;
        }
        current = program.module(m).parent;
    }
    false
}

/// The module a glob import copies names from.
pub(crate) fn glob_source(program: &Program, res: Res) -> Option<ModuleId> {
    match res {
        Res::Module(m) => Some(m),
        Res::Component(c) => Some(program.component(c).root),
        _ => None,
    }
}

/// Flattens a use tree into imports, each with its whole path.
pub(crate) fn flatten(
    hir: &Hir,
    module: ModuleId,
    file: FileId,
    tree: UseTree,
    prefix: &[PathSegment],
    out: &mut impl Extend<Import>,
) {
    let with = |path: Option<cyallo_hir::hir::Path>| -> Vec<PathSegment> {
        let mut segments = prefix.to_vec();
        if let Some(path) = path {
            segments.extend_from_slice(hir.list(path.segments));
        }
        segments
    };
    match tree.kind {
        UseTreeKind::Error => {}
        UseTreeKind::Simple { path, rename } => {
            let mut segments = with(Some(path));
            // `use a::{self}` imports `a` itself.
            if segments.len() > 1
                && segments
                    .last()
                    .is_some_and(|s| s.name == SegmentName::SelfValue)
            {
                segments.pop();
            }
            let binds = match (rename, segments.last()) {
                (Some(rename), _) => Some((rename.name, rename.span)),
                (None, Some(segment)) => match segment.name {
                    SegmentName::Ident(name) => Some((name, segment.span)),
                    _ => None,
                },
                (None, None) => None,
            };
            if binds.is_some() {
                out.extend([Import {
                    module,
                    file,
                    path: segments,
                    binds,
                    level: Level::Component,
                }]);
            }
        }
        UseTreeKind::Glob { prefix: path } => out.extend([Import {
            module,
            file,
            path: with(path),
            binds: None,
            level: Level::Component,
        }]),
        UseTreeKind::Group {
            prefix: path,
            trees,
        } => {
            let segments = with(path);
            for &tree in hir.list(trees) {
                flatten(hir, module, file, tree, &segments, out);
            }
        }
    }
}

/// What `res` names once each `const` whose whole value is a path is
/// followed to what that names: `T` for `U` after `const U = T;`. Ask this,
/// not `res` itself, what kind of thing a name stands for where types aren't
/// known; where they are, `Builder::const_type` says which type a `const`
/// names. `value_of` gives what resolution made of a `const`'s value.
pub(crate) fn followed(
    program: &Program,
    res: Res,
    value_of: impl Fn(FileId, ExprId) -> Option<Res>,
) -> Res {
    let mut res = res;
    // An alias of itself is reported when it is classified.
    for _ in 0..MAX_ALIASES {
        let Res::Def(def) = res else { return res };
        let ItemKind::Const {
            value: Some(value), ..
        } = program.file(def.file).hir.item(def.item).kind
        else {
            return res;
        };
        match value_of(def.file, value) {
            Some(to) => res = to,
            None => return res,
        }
    }
    res
}

/// The type an item defines, if its source shows one: the value of
/// `const X = record { .. };`, or the last expression of a type-building
/// `fn`'s body.
pub fn defined_type(program: &Program, def: DefId) -> Option<TypeId> {
    let hir = &program.file(def.file).hir;
    let value = match hir.item(def.item).kind {
        ItemKind::Const { value, .. } => value?,
        ItemKind::Routine(routine) => match hir.expr(routine.body?).kind {
            ExprKind::Block { tail, .. } => tail?,
            _ => return None,
        },
        _ => return None,
    };
    match hir.expr(value).kind {
        ExprKind::Type(ty) => Some(ty),
        _ => None,
    }
}

/// The position of the variant `name` in the enum that `def` defines.
pub fn variant_index(program: &Program, def: DefId, name: Symbol) -> Option<u32> {
    let hir = &program.file(def.file).hir;
    match hir.ty(defined_type(program, def)?).kind {
        TypeKind::Enum { variants, .. } => hir
            .list(variants)
            .iter()
            .position(|v| v.name.name == name)
            .map(crate::program::to_index),
        _ => None,
    }
}

/// The names of the members of the trait that `def` defines, if it defines
/// one.
pub fn trait_members(program: &Program, def: DefId) -> impl Iterator<Item = Symbol> + '_ {
    let hir = &program.file(def.file).hir;
    let items: &[ItemId] = match defined_type(program, def).map(|ty| hir.ty(ty).kind) {
        Some(TypeKind::Trait { items, .. }) => hir.list(items),
        _ => &[],
    };
    items.iter().filter_map(|&id| match hir.item(id).kind {
        ItemKind::Const { name, .. } => Some(name.name),
        ItemKind::Routine(routine) => Some(routine.name.name),
        _ => None,
    })
}

/// The supertraits written in the trait that `def` defines, if it defines
/// one: `A + B` in `trait: A + B { .. }`.
pub fn trait_supertraits(program: &Program, def: DefId) -> &[cyallo_hir::TypeId] {
    let hir = &program.file(def.file).hir;
    match defined_type(program, def).map(|ty| hir.ty(ty).kind) {
        Some(TypeKind::Trait { supertraits, .. }) => hir.list(supertraits),
        _ => &[],
    }
}

/// The member routine `name` of the trait that `def` defines.
pub fn trait_member(program: &Program, def: DefId, name: Symbol) -> Option<ItemId> {
    let hir = &program.file(def.file).hir;
    match hir.ty(defined_type(program, def)?).kind {
        TypeKind::Trait { items, .. } => {
            hir.list(items).iter().copied().find(
                |&id| matches!(hir.item(id).kind, ItemKind::Routine(r) if r.name.name == name),
            )
        }
        _ => None,
    }
}
