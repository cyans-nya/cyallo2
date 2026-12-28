//! Native routines: only a built-in component may declare one.
//!
//! A routine marked `#[cyallo::runtime]` has no body; the runtime implements it,
//! found by the item's path in its component (`docs/design_note.md`,
//! "Native routines"). A native routine is outside every check the
//! language makes, so a user component may not declare one. The built-in
//! components are `core`, whose natives the VM provides, and `debug`,
//! whose natives the host does (Q43.2); `std` and `raw` join them when
//! they exist.

use cyallo_hir::hir::SegmentName;

use crate::DefId;
use crate::error::AirError;
use crate::program::{FileId, Program, to_index};

/// The path of the attribute that marks a native routine.
const NATIVE: [&str; 2] = ["cyallo", "runtime"];

/// The built-in component whose natives the VM itself provides.
pub const CORE: &str = "core";

/// True if `attr` is `#[cyallo::runtime]` or `#[cyallo::runtime(..)]`.
fn is_runtime_attr(
    hir: &cyallo_hir::Hir,
    attr: &cyallo_hir::hir::Attribute,
    program: &Program,
) -> bool {
    let segments = hir.list(attr.path.segments);
    segments.len() == NATIVE.len()
        && segments.iter().zip(NATIVE).all(|(segment, word)| {
            matches!(segment.name, SegmentName::Ident(name) if program.name_is(name, word))
        })
}

/// Reports every `#[cyallo::runtime]` item outside the built-in components.
pub fn check(program: &Program, errors: &mut impl Extend<AirError>) {
    for (index, source) in program.files.iter().enumerate() {
        let file = FileId(to_index(index));
        let in_builtin = program
            .modules
            .iter()
            .any(|m| m.file == file && program.builtin_name(m.component).is_some());
        if in_builtin {
            continue;
        }
        for item in source.hir.items() {
            for attr in source.hir.list(item.attrs) {
                if is_runtime_attr(&source.hir, attr, program) {
                    errors.extend([AirError::NativeOutsideBuiltin {
                        file,
                        span: attr.span,
                    }]);
                }
            }
        }
    }
}

/// True if the item `def` is marked `#[cyallo::runtime]`.
pub fn is_native(program: &Program, def: DefId) -> bool {
    let hir = &program.file(def.file).hir;
    hir.list(hir.item(def.item).attrs)
        .iter()
        .any(|attr| is_runtime_attr(hir, attr, program))
}

/// True if `def` is a native routine of `core`. One runs no code but its
/// own, save what it is given to call (`catch`'s `f`), and writes only what
/// its arguments refer to. A new one that drops a value of the program's,
/// so may run a `Drop`, must not be declared native.
pub fn is_core_native(program: &Program, def: DefId) -> bool {
    is_native(program, def)
        && program
            .modules
            .iter()
            .find(|m| m.file == def.file)
            .is_some_and(|m| program.builtin_name(m.component) == Some(CORE))
}

/// The built-in component `file` is in, by name, and the path of the
/// module written in it, `core::utf8` or `debug`: where a native routine
/// of a built-in component is found, before the routine's own name
/// (Q43.2). `None` if `file` isn't in a built-in component.
pub fn builtin_module_path(program: &Program, file: FileId) -> Option<(&'static str, String)> {
    let outermost = program
        .modules
        .iter()
        .position(|m| m.file == file && m.parent.is_none_or(|p| program.module(p).file != file))?;
    let mut module = &program.modules[outermost];
    let component = program.builtin_name(module.component)?;
    let mut names = Vec::new();
    while let (Some(name), Some(parent)) = (module.name, module.parent) {
        names.push(program.name(name));
        module = program.module(parent);
    }
    names.push(component.to_owned());
    names.reverse();
    Some((component, names.join("::")))
}
