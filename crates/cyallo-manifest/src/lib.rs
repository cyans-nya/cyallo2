//! A component's manifest, `cyallo.toml` (Q31), and loading a component
//! with what it imports.
//!
//! ```toml
//! [component]
//! name = "shout"
//! version = "0.1.0"
//! entry = "lib.ya"          # optional: `main.ya` if there is one, else `lib.ya`
//!
//! [world]
//! sdk = "host_sdk@^1.2"
//! name = "Extension"
//!
//! [imports]
//! text = { path = "../text" }   # bound as `text::`
//! ```
//!
//! A folder with a manifest is a component, and a subfolder with its own
//! manifest is another one. A `.ya` file with no manifest above it is a
//! component of its own: the file and what it declares with `mod`.
//!
//! Imports are read from a path only, for now. A version range
//! (`text = "^1"`) is recorded but not resolved: that comes with the
//! loading API (Q22.2).

use std::collections::HashMap;
use std::fmt;
use std::path::{Component as PathPart, Path, PathBuf};

use cyallo_air::{ComponentId, Loader, Options, Program, load_with_core};
use toml_edit::{DocumentMut, Item, Table, Value};

/// The manifest's file name.
pub const MANIFEST_FILE: &str = "cyallo.toml";

/// The entry file of a component that runs, used when the manifest names
/// none and the folder has one.
pub const MAIN_FILE: &str = "main.ya";

/// The entry file otherwise.
pub const LIB_FILE: &str = "lib.ya";

/// A parsed `cyallo.toml`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    /// `[component] name`.
    pub name: String,
    /// `[component] version`, if given.
    pub version: Option<String>,
    /// `[component] entry`, if given.
    pub entry: Option<String>,
    /// `[world]`, if the component has one.
    pub world: Option<World>,
    /// `[imports]`, in the order written.
    pub imports: Vec<Import>,
}

/// The world a component implements: `[world]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct World {
    /// The SDK that declares it, with a version range: `host_sdk@^1.2`.
    pub sdk: String,
    /// The world's name in the SDK.
    pub name: String,
}

/// One entry of `[imports]`: a component bound under `name`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Import {
    /// The name it is reached by, as in `text::loud(..)`.
    pub name: String,
    /// Where it comes from.
    pub source: ImportSource,
}

/// Where an imported component comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportSource {
    /// `{ path = "../text" }`, relative to the manifest's folder.
    Path(String),
    /// `"^1"`: a version range, not resolved yet.
    Version(String),
}

/// Why a manifest can't be used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ManifestError {
    /// The file isn't valid TOML.
    Syntax(String),
    /// A required key is missing: `component.name`.
    Missing(&'static str),
    /// A key has a value of the wrong kind.
    WrongType {
        /// The key, as `section.key`.
        key: String,
        /// What it should be.
        expected: &'static str,
    },
    /// A section or key the manifest doesn't have, probably misspelled.
    Unknown(String),
    /// An import that is a version range, which isn't resolved yet.
    VersionImport(String),
    /// A path import whose folder has no manifest.
    NoManifestAt {
        /// The import's name.
        name: String,
        /// The folder.
        dir: PathBuf,
    },
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax(message) => write!(f, "invalid TOML: {message}"),
            Self::Missing(key) => write!(f, "`{key}` is missing"),
            Self::WrongType { key, expected } => write!(f, "`{key}` must be {expected}"),
            Self::Unknown(key) => write!(f, "unknown key `{key}`"),
            Self::VersionImport(name) => write!(
                f,
                "import `{name}`: only path imports are read for now; write `{name} = {{ path = \"..\" }}`"
            ),
            Self::NoManifestAt { name, dir } => write!(
                f,
                "import `{name}`: `{}` has no {MANIFEST_FILE}, so it isn't a component",
                dir.display()
            ),
        }
    }
}

impl std::error::Error for ManifestError {}

impl Manifest {
    /// Parses a manifest. Every section and key must be one it knows.
    pub fn parse(text: &str) -> Result<Self, ManifestError> {
        let doc: DocumentMut = text
            .parse()
            .map_err(|e: toml_edit::TomlError| ManifestError::Syntax(e.message().to_owned()))?;
        let root = doc.as_table();
        only_keys(root, "", &["component", "world", "imports"])?;
        let component =
            table(root, "component")?.ok_or(ManifestError::Missing("component.name"))?;
        only_keys(component, "component.", &["name", "version", "entry"])?;
        let name =
            string(component, "component.name")?.ok_or(ManifestError::Missing("component.name"))?;
        let version = string(component, "component.version")?;
        let entry = string(component, "component.entry")?;
        let world = match table(root, "world")? {
            Some(world) => {
                only_keys(world, "world.", &["sdk", "name"])?;
                Some(World {
                    sdk: string(world, "world.sdk")?.ok_or(ManifestError::Missing("world.sdk"))?,
                    name: string(world, "world.name")?
                        .ok_or(ManifestError::Missing("world.name"))?,
                })
            }
            None => None,
        };
        let mut imports = Vec::new();
        if let Some(table) = table(root, "imports")? {
            for (name, item) in table {
                imports.push(Import {
                    name: name.to_owned(),
                    source: import_source(name, item)?,
                });
            }
        }
        Ok(Self {
            name,
            version,
            entry,
            world,
            imports,
        })
    }
}

/// Reports the first key of `table` that isn't in `known`.
fn only_keys(table: &Table, prefix: &str, known: &[&str]) -> Result<(), ManifestError> {
    match table.iter().find(|(key, _)| !known.contains(key)) {
        Some((key, _)) => Err(ManifestError::Unknown(format!("{prefix}{key}"))),
        None => Ok(()),
    }
}

/// The section `key` of `table`, if present.
fn table<'a>(table: &'a Table, key: &'static str) -> Result<Option<&'a Table>, ManifestError> {
    match table.get(key) {
        None => Ok(None),
        Some(item) => item.as_table().map(Some).ok_or(ManifestError::WrongType {
            key: key.to_owned(),
            expected: "a section",
        }),
    }
}

/// The string at `path`'s last part in `table`, if present.
fn string(table: &Table, path: &'static str) -> Result<Option<String>, ManifestError> {
    let key = path.rsplit('.').next().unwrap_or(path);
    match table.get(key) {
        None => Ok(None),
        Some(item) => item
            .as_str()
            .map(|s| Some(s.to_owned()))
            .ok_or(ManifestError::WrongType {
                key: path.to_owned(),
                expected: "a string",
            }),
    }
}

/// `"^1"` or `{ path = ".." }`.
fn import_source(name: &str, item: &Item) -> Result<ImportSource, ManifestError> {
    let wrong = || ManifestError::WrongType {
        key: format!("imports.{name}"),
        expected: "a version string or `{ path = \"..\" }`",
    };
    match item {
        Item::Value(Value::String(version)) => Ok(ImportSource::Version(version.value().clone())),
        Item::Value(Value::InlineTable(inline)) => {
            if let Some((key, _)) = inline.iter().find(|(key, _)| *key != "path") {
                return Err(ManifestError::Unknown(format!("imports.{name}.{key}")));
            }
            inline
                .get("path")
                .and_then(Value::as_str)
                .map(|path| ImportSource::Path(path.to_owned()))
                .ok_or_else(wrong)
        }
        _ => Err(wrong()),
    }
}

/// How the files of a component are read: from disk, or with an editor's
/// unsaved text first.
pub trait Files {
    /// The bytes of the file at `path`, if there is one.
    fn read(&self, path: &Path) -> Option<Vec<u8>>;

    /// The folder a relative path is in, if there are folders above it.
    fn current_dir(&self) -> Option<PathBuf> {
        None
    }
}

/// Files on disk.
#[derive(Clone, Copy, Debug, Default)]
pub struct Disk;

impl Files for Disk {
    fn read(&self, path: &Path) -> Option<Vec<u8>> {
        std::fs::read(path).ok()
    }

    fn current_dir(&self) -> Option<PathBuf> {
        std::env::current_dir().ok()
    }
}

/// Where a component is: its folder, its entry file and its manifest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComponentRoot {
    /// The folder its paths are relative to.
    pub dir: PathBuf,
    /// The entry file, relative to `dir`.
    pub entry: String,
    /// Its manifest; `None` for a single file with none above it.
    pub manifest: Option<Manifest>,
}

/// A manifest that can't be used, and where it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManifestProblem {
    /// The manifest file.
    pub path: PathBuf,
    /// What is wrong.
    pub error: ManifestError,
}

/// The component the `.ya` file at `path` belongs to: the nearest folder
/// above it with a manifest, or the file alone if there is none. `path`
/// may also be a component's folder.
pub fn locate(path: &Path, files: &dyn Files) -> Result<ComponentRoot, ManifestProblem> {
    let start = if path.extension().is_some_and(|e| e == "ya") {
        path.parent()
    } else {
        Some(path)
    };
    // A relative path names only folders below the current one; the
    // folders above that are found through the absolute path.
    let whole = start.map(|start| absolute(start, files));
    let found = (start.into_iter().chain(whole.as_deref()))
        .flat_map(Path::ancestors)
        .find_map(|dir| {
            files
                .read(&dir.join(MANIFEST_FILE))
                .map(|bytes| (dir, bytes))
        });
    match found {
        Some((dir, bytes)) => in_folder(dir, &bytes, files),
        None => {
            let dir = path.parent().unwrap_or(Path::new(".")).to_path_buf();
            let entry = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default()
                .to_owned();
            Ok(ComponentRoot {
                dir,
                entry,
                manifest: None,
            })
        }
    }
}

/// The component in `dir`, whose manifest's text is `bytes`.
fn in_folder(
    dir: &Path,
    bytes: &[u8],
    files: &dyn Files,
) -> Result<ComponentRoot, ManifestProblem> {
    let problem = |error| ManifestProblem {
        path: dir.join(MANIFEST_FILE),
        error,
    };
    let text = String::from_utf8_lossy(bytes);
    let manifest = Manifest::parse(&text).map_err(problem)?;
    let entry = manifest.entry.clone().unwrap_or_else(|| {
        if files.read(&dir.join(MAIN_FILE)).is_some() {
            MAIN_FILE.to_owned()
        } else {
            LIB_FILE.to_owned()
        }
    });
    Ok(ComponentRoot {
        dir: dir.to_path_buf(),
        entry,
        manifest: Some(manifest),
    })
}

/// A loaded component, with `core` and every component it imports.
pub struct Loaded {
    /// Everything loaded.
    pub program: Program,
    /// The component itself; `None` if its entry couldn't be read.
    pub component: Option<ComponentId>,
    /// The folder of each component read from disk, for showing paths.
    pub dirs: Vec<(ComponentId, PathBuf)>,
    /// Manifests that couldn't be used.
    pub problems: Vec<ManifestProblem>,
}

impl Loaded {
    /// The folder of `component`, if it was read from disk.
    pub fn dir(&self, component: ComponentId) -> Option<&Path> {
        self.dirs
            .iter()
            .find(|(id, _)| *id == component)
            .map(|(_, dir)| dir.as_path())
    }
}

/// Loads the component at `root` with `core`, then each component it
/// imports from a path, bound under its import name, and theirs in turn.
/// A component imported twice is loaded once.
pub fn load(root: &ComponentRoot, files: &dyn Files, options: Options) -> Loaded {
    let loader = FolderLoader {
        dir: &root.dir,
        files,
    };
    let (program, component) = load_with_core(&loader, &root.entry, options);
    let mut loaded = Loaded {
        program,
        component,
        dirs: Vec::new(),
        problems: Vec::new(),
    };
    if let Some(component) = component {
        let mut seen = HashMap::new();
        seen.insert(absolute(&root.dir, files), component);
        loaded.dirs.push((component, root.dir.clone()));
        imports(&mut loaded, root, component, files, &mut seen);
    }
    loaded
}

/// Loads and binds what `root`'s manifest imports into `component`.
fn imports(
    loaded: &mut Loaded,
    root: &ComponentRoot,
    component: ComponentId,
    files: &dyn Files,
    seen: &mut HashMap<PathBuf, ComponentId>,
) {
    let Some(manifest) = &root.manifest else {
        return;
    };
    let path = root.dir.join(MANIFEST_FILE);
    for import in &manifest.imports {
        let dir = match &import.source {
            ImportSource::Path(dir) => absolute(&root.dir.join(dir), files),
            ImportSource::Version(_) => {
                loaded.problems.push(ManifestProblem {
                    path: path.clone(),
                    error: ManifestError::VersionImport(import.name.clone()),
                });
                continue;
            }
        };
        let other = match seen.get(&dir) {
            Some(&other) => Some(other),
            None => load_import(loaded, &path, import, &dir, files, seen),
        };
        if let (Some(other), Some(name)) = (other, loaded.program.intern(&import.name)) {
            loaded.program.bind_extern(component, name, other);
        }
    }
}

/// Loads the component in `dir`, imported by the manifest at `by`.
fn load_import(
    loaded: &mut Loaded,
    by: &Path,
    import: &Import,
    dir: &Path,
    files: &dyn Files,
    seen: &mut HashMap<PathBuf, ComponentId>,
) -> Option<ComponentId> {
    let Some(bytes) = files.read(&dir.join(MANIFEST_FILE)) else {
        loaded.problems.push(ManifestProblem {
            path: by.to_path_buf(),
            error: ManifestError::NoManifestAt {
                name: import.name.clone(),
                dir: dir.to_path_buf(),
            },
        });
        return None;
    };
    let root = match in_folder(dir, &bytes, files) {
        Ok(root) => root,
        Err(problem) => {
            loaded.problems.push(problem);
            return None;
        }
    };
    let loader = FolderLoader { dir, files };
    let other = loaded.program.load_component(&loader, &root.entry)?;
    seen.insert(dir.to_path_buf(), other);
    loaded.dirs.push((other, dir.to_path_buf()));
    imports(loaded, &root, other, files, seen);
    Some(other)
}

/// The absolute path of `path`, with `.` and `..` parts resolved by text,
/// so a component reached by two paths, a relative one included, is one.
/// Where `files` has no current folder, it stays relative.
fn absolute(path: &Path, files: &dyn Files) -> PathBuf {
    match files.current_dir() {
        Some(current) if path.is_relative() => normalize(&current.join(path)),
        _ => normalize(path),
    }
}

/// `path` with `.` and `..` parts resolved by text.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            PathPart::CurDir => {}
            PathPart::ParentDir => match out.components().next_back() {
                Some(PathPart::Normal(_)) => {
                    out.pop();
                }
                // The folder above the root is the root.
                Some(PathPart::RootDir | PathPart::Prefix(_)) => {}
                Some(PathPart::ParentDir | PathPart::CurDir) | None => out.push(".."),
            },
            other => out.push(other),
        }
    }
    out
}

/// Reads a component's files below its folder. A file in a subfolder
/// with its own manifest belongs to that other component, so it isn't
/// found here.
struct FolderLoader<'a> {
    dir: &'a Path,
    files: &'a dyn Files,
}

impl Loader for FolderLoader<'_> {
    fn read(&self, path: &str) -> Option<Vec<u8>> {
        let parts: Vec<&str> = path.split('/').collect();
        if parts.contains(&"..") {
            return None;
        }
        let (_, folders) = parts.split_last()?;
        let mut dir = self.dir.to_path_buf();
        for folder in folders {
            dir.push(folder);
            if self.files.read(&dir.join(MANIFEST_FILE)).is_some() {
                return None;
            }
        }
        self.files.read(&self.dir.join(path))
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::normalize;

    #[test]
    fn a_path_is_resolved_by_text() {
        for (path, resolved) in [
            ("../../text", "../../text"),
            ("a/../../text", "../text"),
            ("a/./b/../c", "a/c"),
            ("/../text", "/text"),
            ("/a/../../text", "/text"),
        ] {
            assert_eq!(
                normalize(Path::new(path)),
                PathBuf::from(resolved),
                "{path}"
            );
        }
    }
}
