//! AIR, the analyzed IR: HIR with names resolved and, later, types.
//!
//! This first part covers what comes before type checking:
//!
//! 1. **Loading** ([`program`]): a component's module tree, from its entry
//!    file through `mod` items, each file lexed, parsed and lowered.
//! 2. **Name resolution** ([`scope`], [`resolve`]): module scopes and `use`
//!    items, then every path, local and parameter inside items.
//! 3. **Lang items** ([`lang`]): `#[lang = ".."]` items in `core`, bound to
//!    the lang items desugared code names.
//! 4. **Reachability** ([`reach`]): the declarations referenced from
//!    `proc main()`. Only those go on to type checking.
//! 5. **Jumps** ([`flow`]): which loop or block each `break` and `continue`
//!    leaves, with Rust's rules for them.
//!
//! Type checking is not here yet: it needs decisions that aren't made (see
//! `docs/open_questions.md`).

pub mod core_lib;
pub mod describe;
pub mod error;
pub mod flow;
pub mod lang;
pub mod loader;
pub mod program;
pub mod reach;
pub mod res;
pub mod resolve;
pub mod scope;

pub use error::AirError;
pub use lang::{LangItems, LangTarget};
pub use loader::{DirLoader, Loader, MemoryLoader};
pub use program::{ComponentId, FileId, ModuleId, Program};
pub use res::{DefId, Local, Res};
pub use resolve::{Reference, Resolution};
pub use scope::Scopes;

use cyallo_hir::hir::ItemKind;

/// The result of analysing a program.
#[derive(Debug)]
pub struct Analysis {
    /// Every module's names.
    pub scopes: Scopes,
    /// Every resolved name.
    pub resolution: Resolution,
    /// The lang-item table.
    pub lang: LangItems,
    /// `proc main()`, if the entry component has one.
    pub main: Option<DefId>,
    /// The declarations reachable from `main`, in the order reached.
    pub reachable: Vec<DefId>,
    /// Where each `break` and `continue` goes.
    pub jumps: flow::Jumps,
    /// Problems found by the analysis. Loading problems are in
    /// [`Program::errors`], and each file keeps its own syntax problems.
    pub errors: Vec<AirError>,
}

/// Loads the component at `entry` with `core` bound as `core`.
pub fn load_with_core(loader: &dyn Loader, entry: &str) -> (Program, Option<ComponentId>) {
    let mut program = Program::new();
    let core = program.load_component(&core_lib::loader(), core_lib::ENTRY);
    let root = program.load_component(loader, entry);
    if let (Some(root), Some(core), Some(name)) = (root, core, program.intern("core")) {
        program.bind_extern(root, name, core);
    }
    (program, root)
}

/// Resolves names, binds lang items and finds what `entry`'s `main`
/// reaches. Lang items are required if any component is `core`, that is,
/// if one is bound under the name `core`.
pub fn analyze(program: &Program, entry: ComponentId) -> Analysis {
    let mut errors = Vec::new();
    let scopes = Scopes::build(program, &mut errors);
    let resolution = resolve::resolve(program, &scopes, &mut errors);
    let has_core = program.components.iter().any(|c| {
        c.externs
            .iter()
            .any(|&(name, _)| program.name(name) == "core")
    });
    let lang = lang::bind(program, &resolution, has_core, &mut errors);
    let jumps = flow::check(program, &mut errors);
    let main = find_main(program, &scopes, entry);
    let reachable = match main {
        Some(main) => reach::reachable(main, &resolution, &lang),
        None => {
            errors.push(AirError::NoMain);
            Vec::new()
        }
    };
    Analysis {
        scopes,
        resolution,
        lang,
        main,
        reachable,
        jumps,
        errors,
    }
}

/// `proc main()` in the entry component's root module (S20).
fn find_main(program: &Program, scopes: &Scopes, entry: ComponentId) -> Option<DefId> {
    let root = program.component(entry).root;
    match scopes.module(root).get(program.intern("main")?)? {
        Res::Def(def) => match program.file(def.file).hir.item(def.item).kind {
            ItemKind::Routine(_) => Some(def),
            _ => None,
        },
        _ => None,
    }
}
