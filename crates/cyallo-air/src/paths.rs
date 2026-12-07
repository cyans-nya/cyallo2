//! Fully qualified names, for dumps that people read: the MIR and bytecode
//! text. Messages and hovers keep the short names the source would use.
//!
//! An item of the initial component's root module is its bare name. Any
//! other item has its module path, from the component's name if it isn't
//! the initial one: `core::option::Option`.

use cyallo_hir::hir::{ItemKind, TypeKind};

use crate::program::{ModuleId, Program};
use crate::resolve::{Resolution, item_name};
use crate::types::TyId;
use crate::{AnalysisRef, DefId};

/// The path of the item `def`, or of the trait member `def` after its
/// trait's. A member of an `impl` is its bare name here: see
/// [`AnalysisRef::qualified_path`].
pub fn item_path(program: &Program, resolution: &Resolution, def: DefId) -> String {
    let name = item_name(&program.file(def.file).hir, def.item)
        .map_or_else(|| "{unnamed}".to_owned(), |(sym, _)| program.name(sym));
    if let Some(module) = resolution.module_of(def) {
        return match module_path(program, module) {
            path if path.is_empty() => name,
            path => format!("{path}::{name}"),
        };
    }
    match trait_of(program, resolution, def) {
        Some(owner) => format!("{}::{name}", item_path(program, resolution, owner)),
        None => name,
    }
}

/// The path of `module`, empty for the initial component's root.
fn module_path(program: &Program, module: ModuleId) -> String {
    let mut module = program.module(module);
    let mut names = Vec::new();
    while let (Some(name), Some(parent)) = (module.name, module.parent) {
        names.push(program.name(name));
        module = program.module(parent);
    }
    // A built-in component is bound by its own name. Any other that some
    // component imports goes by the name it is bound by.
    let component = module.component;
    if let Some(name) = program.builtin_name(component) {
        names.push(name.to_owned());
    } else if let Some(&(name, _)) = program
        .components
        .iter()
        .flat_map(|c| &c.externs)
        .find(|&&(_, other)| other == component)
    {
        names.push(program.name(name));
    }
    names.reverse();
    names.join("::")
}

/// The item whose trait declares the member `def`.
fn trait_of(program: &Program, resolution: &Resolution, def: DefId) -> Option<DefId> {
    let hir = &program.file(def.file).hir;
    resolution
        .defs
        .iter()
        .map(|&(owner, _)| owner)
        .find(|&owner| {
            owner.file == def.file
                && crate::scope::defined_type(program, owner).is_some_and(|ty| {
                    matches!(hir.ty(ty).kind, TypeKind::Trait { items, .. }
                    if hir.list(items).contains(&def.item))
                })
        })
}

impl AnalysisRef<'_> {
    /// `ty` as Cyallo would write it, with every item's full path.
    pub fn qualified_type(&self, program: &Program, ty: TyId) -> String {
        self.types.display_qualified(program, self.resolution, ty)
    }

    /// The full path of `def`: [`item_path`], or `Type::name` and
    /// `<Type as Trait>::name` for a member of an `impl`.
    pub fn qualified_path(&self, program: &Program, def: DefId) -> String {
        let hir = &program.file(def.file).hir;
        let member_of = self.resolution.impls.iter().find_map(|info| {
            if info.def.file != def.file {
                return None;
            }
            match hir.item(info.def.item).kind {
                ItemKind::Impl {
                    trait_ref,
                    self_ty,
                    items,
                    ..
                } if hir.list(items).contains(&def.item) => Some((trait_ref, self_ty)),
                _ => None,
            }
        });
        let name = item_path(program, self.resolution, def);
        let Some((trait_ref, self_ty)) = member_of else {
            return name;
        };
        let written = |ty| {
            self.types
                .of(def.file, ty)
                .map_or_else(|| "_".to_owned(), |ty| self.qualified_type(program, ty))
        };
        match trait_ref {
            Some(trait_ref) => {
                format!("<{} as {}>::{name}", written(self_ty), written(trait_ref))
            }
            None => format!("{}::{name}", written(self_ty)),
        }
    }
}
