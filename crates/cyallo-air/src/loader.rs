//! Where a component's files come from.
//!
//! The compiler never searches for files: a [`Loader`] answers for one
//! path at a time, as old cyallo's loader trait did. Paths are relative,
//! with `/` between parts, and never contain `..`.

use std::collections::BTreeMap;
use std::path::PathBuf;

/// Reads a component's files.
pub trait Loader {
    /// The bytes of the file at `path`, or `None` if there is none.
    fn read(&self, path: &str) -> Option<Vec<u8>>;
}

/// Files held in memory: for tests, the playground, and `core` embedded
/// in a binary.
#[derive(Clone, Debug, Default)]
pub struct MemoryLoader {
    files: BTreeMap<String, Vec<u8>>,
}

impl MemoryLoader {
    /// An empty set of files.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds the file `path`, replacing any earlier one.
    pub fn file(mut self, path: &str, text: impl Into<Vec<u8>>) -> Self {
        self.files.insert(path.to_owned(), text.into());
        self
    }
}

impl Loader for MemoryLoader {
    fn read(&self, path: &str) -> Option<Vec<u8>> {
        self.files.get(path).cloned()
    }
}

/// Files under one directory on disk.
#[derive(Clone, Debug)]
pub struct DirLoader {
    root: PathBuf,
}

impl DirLoader {
    /// Reads files below `root`.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }
}

impl Loader for DirLoader {
    fn read(&self, path: &str) -> Option<Vec<u8>> {
        if path.split('/').any(|part| part == "..") {
            return None;
        }
        std::fs::read(self.root.join(path)).ok()
    }
}

/// The directory part of `path`: `a/b` for `a/b/c.ya`, empty for `c.ya`.
pub(crate) fn dir_of(path: &str) -> &str {
    path.rfind('/').map_or("", |i| &path[..i])
}

/// `dir/name`, or `name` when `dir` is empty.
pub(crate) fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_owned()
    } else {
        format!("{dir}/{name}")
    }
}
