//! Native routines: only a built-in component may declare one.
//!
//! A routine marked `#[native]` has no body; the runtime implements it,
//! found by the item's path in its component (`docs/design_note.md`,
//! "Native routines"). A native routine is outside every check the
//! language makes, so a user component may not declare one. For now
//! `core` is the only built-in component; `std` and `raw` join it when
//! they exist.

use cyallo_hir::hir::SegmentName;

use crate::error::AirError;
use crate::program::{ComponentId, FileId, Program, to_index};

/// The attribute that marks a native routine.
const NATIVE: &str = "native";

/// Reports every `#[native]` item outside the built-in components.
pub fn check(program: &Program, builtin: Option<ComponentId>, errors: &mut impl Extend<AirError>) {
    for (index, source) in program.files.iter().enumerate() {
        let file = FileId(to_index(index));
        let in_builtin = program
            .modules
            .iter()
            .any(|m| m.file == file && Some(m.component) == builtin);
        if in_builtin {
            continue;
        }
        for item in source.hir.items() {
            for attr in source.hir.list(item.attrs) {
                let native = matches!(
                    source.hir.list(attr.path.segments),
                    [segment] if matches!(segment.name, SegmentName::Ident(name)
                        if program.name(name) == NATIVE)
                );
                if native {
                    errors.extend([AirError::NativeOutsideBuiltin {
                        file,
                        span: attr.span,
                    }]);
                }
            }
        }
    }
}
