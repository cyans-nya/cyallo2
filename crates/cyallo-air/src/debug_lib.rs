//! `debug`'s source, embedded as `core`'s is (Q43.4). The files are in
//! the repository's `debug/` directory.

use crate::loader::MemoryLoader;

/// The entry file of `debug`.
pub const ENTRY: &str = "lib.ya";

/// Every file of `debug`, by its path inside `debug/`.
pub const FILES: [(&str, &str); 1] = [("lib.ya", include_str!("../../../debug/lib.ya"))];

/// A loader holding `debug`'s files.
pub fn loader() -> MemoryLoader {
    FILES
        .iter()
        .fold(MemoryLoader::new(), |loader, &(path, text)| {
            loader.file(path, text)
        })
}
