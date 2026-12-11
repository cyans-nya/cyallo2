//! Loading components: every file of a module tree, lexed, parsed and
//! lowered to HIR.
//!
//! A component is one module tree, found from its entry file by following
//! `mod name;` items (`docs/design_note.md`, "Finding the files"). The
//! module `name` declared in a module whose directory is `dir` is
//! `dir/name.ya` or `dir/name/mod.ya`, and its own children are in
//! `dir/name/`. The entry file's directory is the root module's.
//!
//! All files share one interner, so a name is the same symbol in every
//! file and component.

use std::collections::HashSet;

use cyallo_hir::hir::{self, ItemKind};
use cyallo_hir::{Hir, ItemId, LangField, LowerError, lower_file};
use cyallo_lexer::{Interner, LexError, SourceBuffer, Span, Symbol, lex};
use cyallo_parser::{ParseError, ParseOptions, parse_file_with};

use crate::error::AirError;
use crate::loader::{Loader, dir_of, join};
use crate::options::{Options, ThreadError};

/// The file extension of Cyallo source.
const EXTENSION: &str = ".ya";

/// The file that holds a module's items when it has its own directory.
const MOD_FILE: &str = "mod.ya";

/// Index of a file in a [`Program`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FileId(pub u32);

/// Index of a module in a [`Program`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ModuleId(pub u32);

/// Index of a component in a [`Program`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ComponentId(pub u32);

/// One source file and everything the front end made of it.
#[derive(Debug)]
pub struct SourceFile {
    /// The path the loader was given.
    pub path: String,
    /// The bytes.
    pub source: SourceBuffer,
    /// The lowered file.
    pub hir: Hir,
    /// Its root.
    pub root: hir::File,
    /// Lexing problems.
    pub lex_errors: Vec<LexError>,
    /// Parsing problems.
    pub parse_errors: Vec<ParseError>,
    /// Lowering problems.
    pub lower_errors: Vec<LowerError>,
}

/// A module: a file, or an inline `mod name { .. }`.
#[derive(Clone, Debug)]
pub struct Module {
    /// The component it belongs to.
    pub component: ComponentId,
    /// The enclosing module; `None` for a component's root.
    pub parent: Option<ModuleId>,
    /// Its name; `None` for a component's root.
    pub name: Option<Symbol>,
    /// The file its items are in.
    pub file: FileId,
    /// Its items.
    pub items: hir::List<ItemId>,
    /// Child modules, by name, in declaration order.
    pub children: Vec<(Symbol, ModuleId)>,
}

/// A component: one module tree, and the names of the other components it
/// can reach (`core`, and later what its host binds).
#[derive(Clone, Debug)]
pub struct Component {
    /// The root module.
    pub root: ModuleId,
    /// Other components reachable by name as a path root: `core::..`.
    pub externs: Vec<(Symbol, ComponentId)>,
}

/// Every loaded component, module and file.
pub struct Program {
    /// Shared by every file.
    pub interner: Interner,
    /// All files.
    pub files: Vec<SourceFile>,
    /// All modules.
    pub modules: Vec<Module>,
    /// All components.
    pub components: Vec<Component>,
    /// Problems found while loading.
    pub errors: Vec<AirError>,
    /// The built-in components, such as `core` and `debug`, with the name
    /// each is known by: only they may declare `#[cyallo::runtime]` routines, whose
    /// paths start with that name. Marked by whoever loads them, never by
    /// the name a component is bound under, which a manifest chooses.
    builtins: Vec<(&'static str, ComponentId)>,
    /// How to load and analyse.
    options: Options,
    /// The names the compiler itself writes, interned once.
    well_known: WellKnown,
}

/// The names generated code uses, interned when the program is made, so
/// asking for one can't fail the way interning a new name can.
#[derive(Clone, Copy, Debug)]
struct WellKnown {
    /// `'_`, the anonymous lifetime.
    anonymous_region: Symbol,
    /// The fields of the range types, by [`LangField`].
    start: Symbol,
    end: Symbol,
    last: Symbol,
}

impl WellKnown {
    fn new(interner: &Interner) -> Self {
        let intern = |name: &str| {
            interner
                .intern(name)
                .expect("a new interner has room for a few names")
        };
        Self {
            anonymous_region: intern("'_"),
            start: intern(LangField::Start.name()),
            end: intern(LangField::End.name()),
            last: intern(LangField::Last.name()),
        }
    }
}

impl Default for Program {
    fn default() -> Self {
        Self::new(Options::default())
    }
}

impl Program {
    /// True if any file has a problem from the lexer, the parser or HIR
    /// lowering. The parser recovers from syntax problems, so later stages
    /// run and report more, but a program with any of them may not run.
    pub fn has_syntax_errors(&self) -> bool {
        self.files.iter().any(|file| {
            !file.lex_errors.is_empty()
                || !file.parse_errors.is_empty()
                || !file.lower_errors.is_empty()
        })
    }

    /// No components yet. Loading and analysis follow `options`.
    pub fn new(options: Options) -> Self {
        let interner = Interner::new();
        let well_known = WellKnown::new(&interner);
        Self {
            options,
            interner,
            well_known,
            files: Vec::new(),
            modules: Vec::new(),
            components: Vec::new(),
            errors: Vec::new(),
            builtins: Vec::new(),
        }
    }

    /// Marks `component` as the built-in component `name`.
    pub fn mark_builtin(&mut self, name: &'static str, component: ComponentId) {
        self.builtins.push((name, component));
    }

    /// The name of `component` if it is a built-in one.
    pub fn builtin_name(&self, component: ComponentId) -> Option<&'static str> {
        self.builtins
            .iter()
            .find(|&&(_, c)| c == component)
            .map(|&(name, _)| name)
    }

    /// The options the program was made with.
    pub fn options(&self) -> Options {
        self.options
    }

    /// The file `id`.
    pub fn file(&self, id: FileId) -> &SourceFile {
        &self.files[id.0 as usize]
    }

    /// The module `id`.
    pub fn module(&self, id: ModuleId) -> &Module {
        &self.modules[id.0 as usize]
    }

    /// The component `id`.
    pub fn component(&self, id: ComponentId) -> &Component {
        &self.components[id.0 as usize]
    }

    /// The text of `name`, or `?` if the interner doesn't know it.
    pub fn name(&self, name: Symbol) -> String {
        // An owned copy: for messages and output. To compare a name, use
        // `name_is`, which allocates nothing.
        self.interner
            .resolve(name)
            .map_or_else(|| "?".to_owned(), |s| s.to_string())
    }

    /// True if `name` is spelled `text`. Compares the interner's copy, so
    /// it allocates nothing.
    pub fn name_is(&self, name: Symbol, text: &str) -> bool {
        self.interner.resolve(name).is_some_and(|s| *s == *text)
    }

    /// The interner's copy of `name`: shared, so taking it allocates
    /// nothing.
    pub fn name_str(&self, name: Symbol) -> Option<std::sync::Arc<str>> {
        self.interner.resolve(name)
    }

    /// The name of a range type's field.
    pub fn lang_field(&self, field: LangField) -> Symbol {
        match field {
            LangField::Start => self.well_known.start,
            LangField::End => self.well_known.end,
            LangField::Last => self.well_known.last,
        }
    }

    /// The anonymous lifetime, `'_`.
    pub fn anonymous_region(&self) -> Symbol {
        self.well_known.anonymous_region
    }

    /// Interns `name`. The interner only fails when it is full.
    pub fn intern(&self, name: &str) -> Option<Symbol> {
        self.interner.intern(name).ok()
    }

    /// Loads the module tree that starts at `entry`. Returns `None`, with
    /// an error recorded, if the entry file can't be read.
    pub fn load_component(&mut self, loader: &dyn Loader, entry: &str) -> Option<ComponentId> {
        let Some(bytes) = loader.read(entry) else {
            self.errors.push(AirError::EntryNotFound {
                path: entry.to_owned(),
            });
            return None;
        };
        let file = self.add_file(entry, bytes)?;
        let component = ComponentId(to_index(self.components.len()));
        let items = self.file(file).root.items;
        let root = self.add_module(Module {
            component,
            parent: None,
            name: None,
            file,
            items,
            children: Vec::new(),
        });
        self.components.push(Component {
            root,
            externs: Vec::new(),
        });
        self.load_children(loader, root, dir_of(entry).to_owned());
        Some(component)
    }

    /// Lets `component` reach `other` by the name `name`, as in `core::..`.
    pub fn bind_extern(&mut self, component: ComponentId, name: Symbol, other: ComponentId) {
        self.components[component.0 as usize]
            .externs
            .push((name, other));
    }

    /// Lexes, parses and lowers one file, and adds it.
    fn add_file(&mut self, path: &str, bytes: Vec<u8>) -> Option<FileId> {
        let files = vec![(path.to_owned(), bytes)];
        let file = parse_all(&self.interner, files, self.options).pop()?;
        self.push_file(file)
    }

    /// Adds a file the front end made, or records why it couldn't.
    fn push_file(&mut self, file: Result<SourceFile, AirError>) -> Option<FileId> {
        match file {
            Ok(file) => {
                let id = FileId(to_index(self.files.len()));
                self.files.push(file);
                Some(id)
            }
            Err(error) => {
                self.errors.push(error);
                None
            }
        }
    }

    fn add_module(&mut self, module: Module) -> ModuleId {
        let id = ModuleId(to_index(self.modules.len()));
        self.modules.push(module);
        id
    }

    /// Loads the module tree below `root`, one level at a time: the files
    /// of one level are lexed, parsed and lowered in parallel, then added
    /// in declaration order, so ids don't depend on timing.
    fn load_children(&mut self, loader: &dyn Loader, root: ModuleId, dir: String) {
        let mut level = vec![(root, dir)];
        while !level.is_empty() {
            let mut slots = Vec::new();
            let mut reads = Vec::new();
            for (module, dir) in &level {
                let mut declared = HashSet::new();
                for (name, inline, span) in self.mod_items(*module) {
                    // A second `mod` of one name is reported and not loaded.
                    if !declared.insert(name.name) {
                        self.errors.push(AirError::DuplicateName {
                            file: self.module(*module).file,
                            span: name.span,
                        });
                        continue;
                    }
                    let name = name.name;
                    let text = self.name(name);
                    let child_dir = join(dir, &text);
                    let slot = match inline {
                        Some(items) => Slot::Inline(items),
                        None => match self.find_module_file(loader, *module, span, dir, &text) {
                            Some(read) => {
                                reads.push(read);
                                Slot::File(reads.len() - 1)
                            }
                            None => continue,
                        },
                    };
                    slots.push((*module, name, child_dir, slot));
                }
            }
            let mut files: Vec<Option<FileId>> = parse_all(&self.interner, reads, self.options)
                .into_iter()
                .map(|file| self.push_file(file))
                .collect();
            let mut next = Vec::new();
            for (parent, name, child_dir, slot) in slots {
                let (file, items) = match slot {
                    Slot::Inline(items) => (self.module(parent).file, items),
                    Slot::File(index) => match files.get_mut(index).and_then(Option::take) {
                        Some(file) => (file, self.file(file).root.items),
                        None => continue,
                    },
                };
                let child = self.add_module(Module {
                    component: self.module(parent).component,
                    parent: Some(parent),
                    name: Some(name),
                    file,
                    items,
                    children: Vec::new(),
                });
                self.modules[parent.0 as usize].children.push((name, child));
                next.push((child, child_dir));
            }
            level = next;
        }
    }

    /// The `mod` items of `module`: name, inline items, and the item's range.
    fn mod_items(&self, module: ModuleId) -> Vec<(hir::Ident, Option<hir::List<ItemId>>, Span)> {
        let module = self.module(module);
        let file = self.file(module.file);
        file.hir
            .list(module.items)
            .iter()
            .filter_map(|&id| {
                let item = file.hir.item(id);
                match item.kind {
                    ItemKind::Mod { name, items } => Some((name, items, item.span)),
                    _ => None,
                }
            })
            .collect()
    }

    /// Finds and reads the file of `mod name;`, declared in `module` (whose
    /// directory is `dir`) at `span`: `dir/name.ya` or `dir/name/mod.ya`.
    fn find_module_file(
        &mut self,
        loader: &dyn Loader,
        module: ModuleId,
        span: Span,
        dir: &str,
        name: &str,
    ) -> Option<(String, Vec<u8>)> {
        let file = self.module(module).file;
        let flat = join(dir, &format!("{name}{EXTENSION}"));
        let nested = join(&join(dir, name), MOD_FILE);
        match (loader.read(&flat), loader.read(&nested)) {
            (Some(bytes), None) => Some((flat, bytes)),
            (None, Some(bytes)) => Some((nested, bytes)),
            (Some(_), Some(_)) => {
                self.errors.push(AirError::ModuleFileConflict {
                    file,
                    span,
                    found: [flat, nested],
                });
                None
            }
            (None, None) => {
                self.errors.push(AirError::ModuleNotFound {
                    file,
                    span,
                    tried: [flat, nested],
                });
                None
            }
        }
    }
}

/// Where a child module's items are: inline in its parent's file, or in
/// the `index`-th file read for this level.
enum Slot {
    Inline(hir::List<ItemId>),
    File(usize),
}

/// Lexes, parses and lowers one file.
fn front_end(
    interner: &Interner,
    path: String,
    bytes: Vec<u8>,
    options: ParseOptions,
) -> Result<SourceFile, AirError> {
    let source = SourceBuffer::new(bytes).map_err(|error| AirError::Source {
        path: path.clone(),
        error,
    })?;
    let lexed = lex(&source, interner);
    let parsed = parse_file_with(&source, &lexed, options);
    let lowered = lower_file(&parsed.ast, parsed.root);
    Ok(SourceFile {
        path,
        lex_errors: lexed.diagnostics,
        source,
        hir: lowered.hir,
        root: lowered.root,
        parse_errors: parsed.diagnostics,
        lower_errors: lowered.diagnostics,
    })
}

/// Runs [`front_end`] on every file, on up to one thread per core with the
/// stack `options` asks for, and returns the results in the order given.
/// The interner is shared: it is sharded, so threads rarely wait for each
/// other.
fn parse_all(
    interner: &Interner,
    files: Vec<(String, Vec<u8>)>,
    options: Options,
) -> Vec<Result<SourceFile, AirError>> {
    let parse_options = options.parse_options();
    if !Options::HAS_THREADS {
        return files
            .into_iter()
            .map(|(path, bytes)| front_end(interner, path, bytes, parse_options))
            .collect();
    }
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    let chunk = files.len().div_ceil(threads);
    let mut chunks: Vec<Vec<(String, Vec<u8>)>> = Vec::new();
    let mut files = files.into_iter().peekable();
    while files.peek().is_some() {
        chunks.push(files.by_ref().take(chunk).collect());
    }
    std::thread::scope(|scope| {
        let handles: Vec<_> = chunks
            .into_iter()
            .map(|chunk| {
                let count = chunk.len();
                let thread = options.thread().spawn_scoped(scope, move || {
                    chunk
                        .into_iter()
                        .map(|(path, bytes)| front_end(interner, path, bytes, parse_options))
                        .collect::<Vec<_>>()
                });
                (count, thread)
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|(count, thread)| match thread {
                Ok(thread) => match thread.join() {
                    Ok(results) => results,
                    // A panic in the front end is a bug in it; carry it on.
                    Err(payload) => std::panic::resume_unwind(payload),
                },
                // None of the chunk's files was parsed.
                Err(error) => {
                    let error = AirError::Thread(ThreadError::new(options, &error));
                    std::iter::repeat_with(|| Err(error.clone()))
                        .take(count)
                        .collect()
                }
            })
            .collect()
    })
}

/// Converts an arena length to a `u32` index. Programs are far smaller
/// than `u32::MAX` files or modules; saturating keeps this from panicking.
pub(crate) fn to_index(len: usize) -> u32 {
    u32::try_from(len).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_range_field_is_its_own_name() {
        let program = Program::default();
        let mut seen = Vec::new();
        for field in [LangField::Start, LangField::End, LangField::Last] {
            let symbol = program.lang_field(field);
            assert_eq!(program.name(symbol), field.name(), "{field:?}");
            assert!(!seen.contains(&symbol), "{field:?} shares a symbol");
            seen.push(symbol);
        }
        assert_eq!(program.name(program.anonymous_region()), "'_");
    }
}
