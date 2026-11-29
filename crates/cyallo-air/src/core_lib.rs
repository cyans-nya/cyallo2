//! `core`'s source, embedded so every program can load it without a file
//! system. The files are in the repository's `core/` directory.

use crate::loader::MemoryLoader;

/// The entry file of `core`.
pub const ENTRY: &str = "lib.ya";

/// Every file of `core`, by its path inside `core/`.
pub const FILES: [(&str, &str); 7] = [
    ("lib.ya", include_str!("../../../core/lib.ya")),
    ("cmp.ya", include_str!("../../../core/cmp.ya")),
    ("option.ya", include_str!("../../../core/option.ya")),
    ("result.ya", include_str!("../../../core/result.ya")),
    ("ops.ya", include_str!("../../../core/ops.ya")),
    ("range.ya", include_str!("../../../core/range.ya")),
    ("iter.ya", include_str!("../../../core/iter.ya")),
];

/// A loader holding `core`'s files.
pub fn loader() -> MemoryLoader {
    FILES
        .iter()
        .fold(MemoryLoader::new(), |loader, &(path, text)| {
            loader.file(path, text)
        })
}
