//! `core`'s source, embedded so every program can load it without a file
//! system. The files are in the repository's `core/` directory.

use crate::loader::MemoryLoader;

/// The entry file of `core`.
pub const ENTRY: &str = "lib.ya";

/// Every file of `core`, by its path inside `core/`.
pub const FILES: [(&str, &str); 22] = [
    ("lib.ya", include_str!("../../../core/lib.ya")),
    ("cmp.ya", include_str!("../../../core/cmp.ya")),
    ("marker.ya", include_str!("../../../core/marker.ya")),
    ("convert.ya", include_str!("../../../core/convert.ya")),
    ("option.ya", include_str!("../../../core/option.ya")),
    ("result.ya", include_str!("../../../core/result.ya")),
    ("ops.ya", include_str!("../../../core/ops.ya")),
    ("range.ya", include_str!("../../../core/range.ya")),
    ("int.ya", include_str!("../../../core/int.ya")),
    ("iter.ya", include_str!("../../../core/iter.ya")),
    ("init.ya", include_str!("../../../core/init.ya")),
    ("property.ya", include_str!("../../../core/property.ya")),
    ("slice.ya", include_str!("../../../core/slice.ya")),
    (
        "collections.ya",
        include_str!("../../../core/collections.ya"),
    ),
    ("pointer.ya", include_str!("../../../core/pointer.ya")),
    ("boxed.ya", include_str!("../../../core/boxed.ya")),
    ("string.ya", include_str!("../../../core/string.ya")),
    ("text.ya", include_str!("../../../core/text.ya")),
    ("utf8.ya", include_str!("../../../core/utf8.ya")),
    ("fmt.ya", include_str!("../../../core/fmt.ya")),
    ("panicking.ya", include_str!("../../../core/panicking.ya")),
    ("prelude.ya", include_str!("../../../core/prelude.ya")),
];

/// A loader holding `core`'s files.
pub fn loader() -> MemoryLoader {
    FILES
        .iter()
        .fold(MemoryLoader::new(), |loader, &(path, text)| {
            loader.file(path, text)
        })
}
