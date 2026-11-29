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
//! explicit item or import shadows a glob import.
//!
//! OPEN: what a private item is visible to. Visibility is not checked yet.

use std::collections::HashMap;

use cyallo_hir::hir::{ExprKind, TypeKind};
use cyallo_hir::hir::{ItemKind, PathSegment, SegmentName, UseTree, UseTreeKind};
use cyallo_hir::{Hir, ItemId, TypeId};
use cyallo_lexer::{Span, Symbol};

use crate::error::AirError;
use crate::program::{FileId, ModuleId, Program};
use crate::res::{DefId, Res};

/// Built-in type names. *Assumed:* Rust's primitive types, plus `string`
/// (used throughout the docs) and `type`, the type of types (Q17.6).
pub const PRIMITIVES: [&str; 18] = [
    "bool", "char", "string", "str", "type", "i8", "i16", "i32", "i64", "i128", "isize", "u8",
    "u16", "u32", "u64", "u128", "usize", "f64",
];

/// The names of one module.
#[derive(Clone, Debug, Default)]
pub struct ModuleScope {
    names: HashMap<Symbol, Res>,
    /// Names that came from a glob import, which anything explicit shadows.
    from_glob: std::collections::HashSet<Symbol>,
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
}

/// Why a path did not resolve.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathError {
    /// The segment at `span` names nothing.
    NotFound(Span),
    /// `super` in a root module.
    SuperAtRoot(Span),
}

/// One `use` tree, flattened: a path to import, and how.
#[derive(Clone, Debug)]
struct Import {
    module: ModuleId,
    file: FileId,
    path: Vec<PathSegment>,
    /// The name it binds; `None` for a glob.
    binds: Option<(Symbol, Span)>,
}

/// Every module's scope, and the built-in type names.
#[derive(Clone, Debug)]
pub struct Scopes {
    modules: Vec<ModuleScope>,
    primitives: Vec<Symbol>,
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
    pub fn build(program: &Program, errors: &mut Vec<AirError>) -> Self {
        let primitives = PRIMITIVES
            .iter()
            .filter_map(|name| program.intern(name))
            .collect();
        let mut scopes = Self {
            modules: vec![ModuleScope::default(); program.modules.len()],
            primitives,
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
                        flatten(&file.hir, id, module.file, tree, &[], &mut imports);
                        None
                    }
                    ItemKind::Impl { .. } | ItemKind::Error => None,
                };
                if let Some((name, span, res)) = named {
                    scopes.define(id, name, res, module.file, span, errors);
                }
            }
        }
        scopes.resolve_imports(program, imports, errors);
        scopes
    }

    /// Adds an explicit name, reporting a clash with another explicit one.
    fn define(
        &mut self,
        module: ModuleId,
        name: Symbol,
        res: Res,
        file: FileId,
        span: Span,
        errors: &mut Vec<AirError>,
    ) {
        let scope = &mut self.modules[module.0 as usize];
        let from_glob = scope.from_glob.remove(&name);
        match scope.names.insert(name, res) {
            Some(old) if old != res && !from_glob => {
                errors.push(AirError::DuplicateName { file, span });
            }
            _ => {}
        }
    }

    /// Resolves `use` items, repeating while any new one resolves.
    fn resolve_imports(
        &mut self,
        program: &Program,
        imports: Vec<Import>,
        errors: &mut Vec<AirError>,
    ) {
        let mut pending: Vec<Import> = imports;
        let mut globs: Vec<(ModuleId, ModuleId)> = Vec::new();
        loop {
            let mut progress = false;
            let mut still = Vec::new();
            for import in pending {
                match self.resolve_path(program, import.module, &import.path, &|_| None) {
                    Ok(res) => {
                        progress = true;
                        match import.binds {
                            Some((name, span)) => {
                                self.define(import.module, name, res, import.file, span, errors);
                            }
                            None => match (glob_source(program, res), import.path.last()) {
                                (Some(source), _) => globs.push((import.module, source)),
                                (None, Some(segment)) => errors.push(AirError::Unresolved {
                                    file: import.file,
                                    span: segment.span,
                                }),
                                (None, None) => {}
                            },
                        }
                    }
                    Err(_) => still.push(import),
                }
            }
            for &(into, from) in &globs {
                let names: Vec<(Symbol, Res)> = self.module(from).names().collect();
                let scope = &mut self.modules[into.0 as usize];
                for (name, res) in names {
                    if let std::collections::hash_map::Entry::Vacant(slot) = scope.names.entry(name)
                    {
                        slot.insert(res);
                        scope.from_glob.insert(name);
                        progress = true;
                    }
                }
            }
            pending = still;
            if !progress || pending.is_empty() {
                break;
            }
        }
        for import in pending {
            let span = match self.resolve_path(program, import.module, &import.path, &|_| None) {
                Err(PathError::NotFound(span) | PathError::SuperAtRoot(span)) => span,
                Ok(_) => continue,
            };
            errors.push(AirError::Unresolved {
                file: import.file,
                span,
            });
        }
    }

    /// Resolves `path` as written in `module`. `local` answers for a first
    /// segment that names a local, such as a generic parameter.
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
                if let Some(res) = local(name) {
                    if rest.is_empty() {
                        return Ok(res);
                    }
                    return Ok(Res::Deferred { base: None });
                }
                match self.lookup_root(program, module, name) {
                    Some(res) => res,
                    None => return Err(PathError::NotFound(first.span)),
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
                (Res::Module(m), SegmentName::Ident(name)) => self
                    .module(m)
                    .get(name)
                    .ok_or(PathError::NotFound(segment.span))?,
                (Res::Component(c), SegmentName::Ident(name)) => self
                    .module(program.component(c).root)
                    .get(name)
                    .ok_or(PathError::NotFound(segment.span))?,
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

/// The module a glob import copies names from.
fn glob_source(program: &Program, res: Res) -> Option<ModuleId> {
    match res {
        Res::Module(m) => Some(m),
        Res::Component(c) => Some(program.component(c).root),
        _ => None,
    }
}

/// Flattens a use tree into imports, each with its whole path.
fn flatten(
    hir: &Hir,
    module: ModuleId,
    file: FileId,
    tree: UseTree,
    prefix: &[PathSegment],
    out: &mut Vec<Import>,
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
                out.push(Import {
                    module,
                    file,
                    path: segments,
                    binds,
                });
            }
        }
        UseTreeKind::Glob { prefix: path } => out.push(Import {
            module,
            file,
            path: with(path),
            binds: None,
        }),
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
        TypeKind::Enum(variants) => hir
            .list(variants)
            .iter()
            .position(|v| v.name.name == name)
            .map(crate::program::to_index),
        _ => None,
    }
}

/// The member routine `name` of the trait that `def` defines.
pub fn trait_member(program: &Program, def: DefId, name: Symbol) -> Option<ItemId> {
    let hir = &program.file(def.file).hir;
    match hir.ty(defined_type(program, def)?).kind {
        TypeKind::Trait(items) => {
            hir.list(items).iter().copied().find(
                |&id| matches!(hir.item(id).kind, ItemKind::Routine(r) if r.name.name == name),
            )
        }
        _ => None,
    }
}
