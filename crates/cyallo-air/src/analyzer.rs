//! Analysis for a host that runs a program: only what the declarations it
//! asks for reach, each walked once however many of them reach it.
//!
//! Tools use [`analyze`](crate::analyze) instead, which checks everything.
//!
//! What counts as one declaration here is an item written in a module: a
//! block's items are walked with the routine they are in, and the methods of
//! an `impl` with the `impl`. So an `impl` written inside a routine that is
//! never walked is not seen.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;

use cyallo_hir::hir::ItemKind;
use cyallo_lexer::Symbol;

use crate::error::AirError;
use crate::program::{ComponentId, ModuleId, Program};
use crate::reach::{enabled, members_used, referred};
use crate::res::{DefId, Res};
use crate::resolve::{
    ImplInfo, Resolution, TraitsByMember, impl_headers, module_items, resolve_item,
    traits_by_module,
};
use crate::scope::{PathError, Scopes, flatten, glob_source};
use crate::{Analysis, ThreadError, core_of, flow, lang};

/// Analyses a program on demand, keeping what it has done.
pub struct Analyzer {
    program: Program,
    state: State,
}

/// What a [`Analyzer::require`] found.
#[derive(Clone, Debug)]
pub struct Required {
    /// The declaration asked for.
    pub root: DefId,
    /// The declarations this call was the first to reach, in the order
    /// reached: what the host has yet to take on to the next stage.
    pub new: Vec<DefId>,
    /// Every problem a run of `root` meets: those of the program as a whole,
    /// and those in anything `root` reaches, whether found by this call or an
    /// earlier one. Syntax problems stay with their files in the program.
    pub errors: Vec<AirError>,
}

/// Why [`Analyzer::require`] has nothing to run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RequireError {
    /// The root module has nothing of that name.
    Missing,
    /// The name stands for something that is no item, such as a module or an
    /// enum's variant.
    NotAnItem(Res),
    /// Two `*` imports give the name different meanings.
    Ambiguous,
    /// A `use` that gives the name, or a `*` import that might have, does
    /// not resolve. This is its problem.
    Import(AirError),
    /// No thread could be started to analyse on.
    Thread(ThreadError),
}

impl fmt::Display for RequireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing => f.write_str("there is no item of that name"),
            Self::NotAnItem(_) => f.write_str("that name is not an item"),
            Self::Ambiguous => f.write_str("that name comes from more than one `*` import"),
            Self::Import(error) => write!(f, "an import does not resolve: {error}"),
            Self::Thread(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for RequireError {}

impl From<ThreadError> for RequireError {
    fn from(error: ThreadError) -> Self {
        Self::Thread(error)
    }
}

impl Analyzer {
    /// Starts on `program`: its module scopes, `impl` headers and `core`.
    ///
    /// Runs on a thread with the stack the program's
    /// [`Options`](crate::Options) ask for, and fails only if that thread
    /// cannot be started.
    pub fn new(program: Program) -> Result<Self, ThreadError> {
        let state = program.options().run(|| State::new(&program))?;
        Ok(Self { program, state })
    }

    /// Analyses what `name`, in the root module of `component`, reaches and
    /// no earlier call has. The name may be an item of that module or one it
    /// imports. Nothing is asked of the item: what it has to be is the host's
    /// business.
    ///
    /// Runs on a thread like [`Self::new`].
    ///
    /// # Errors
    ///
    /// [`RequireError`] says why there is no such item to analyse. Problems
    /// in the item and in what it reaches are not errors here: they are in
    /// [`Required::errors`].
    pub fn require(
        &mut self,
        component: ComponentId,
        name: &str,
    ) -> Result<Required, RequireError> {
        let Self { program, state } = self;
        let program = &*program;
        let root = state.find(program, program.component(component).root, name)?;
        Ok(program.options().run(|| state.require(program, root))?)
    }

    /// True if what `required` found may run: nothing in the program failed
    /// to load, no file has a syntax problem, and nothing the run reaches
    /// has a problem. Recovery lets later stages run on broken code to
    /// report everything at once; it never makes that code runnable.
    pub fn may_run(&self, required: &Required) -> bool {
        self.program.errors.is_empty()
            && !self.program.has_syntax_errors()
            && required.errors.is_empty()
    }

    /// The program being analysed.
    pub fn program(&self) -> &Program {
        &self.program
    }

    /// Everything analysed so far, for all the calls together.
    pub fn analysis(&self) -> &Analysis {
        &self.state.analysis
    }
}

#[derive(Debug)]
struct State {
    analysis: Analysis,
    traits: Vec<TraitsByMember>,
    /// Every module's `impl` headers, walked or not.
    headers: Vec<ImplInfo>,
    /// The method and associated item names reached items use.
    used_members: HashSet<Symbol>,
    core: Option<ComponentId>,
    /// The items written in modules, with their module.
    modules: HashMap<DefId, ModuleId>,
    /// Those of them walked.
    walked: HashSet<DefId>,
    /// For a declaration inside another, the walked item it is in.
    within: HashMap<DefId, DefId>,
    /// What all the calls together have reached.
    reached: HashSet<DefId>,
    /// The problems of each walked item that has any, in the order walked.
    item_errors: Vec<(DefId, Vec<AirError>)>,
    /// Problems of the program as a whole, and of `core`.
    program_errors: Vec<AirError>,
}

impl State {
    fn new(program: &Program) -> Self {
        let mut errors = Vec::new();
        let scopes = Scopes::build(program, &mut errors);
        let traits = traits_by_module(program, &scopes);
        let headers = impl_headers(program, &scopes, &traits);
        let items = module_items(program);
        let core = core_of(program);
        let mut resolution = Resolution::default();
        let mut jumps = flow::Jumps::default();
        // All of `core`: lang items are bound from it, and it is small.
        let mut walked = HashSet::new();
        for &(def, module) in &items {
            if core == Some(program.module(module).component) {
                let item = (def, module);
                resolve_item(
                    program,
                    &scopes,
                    &traits,
                    item,
                    &mut resolution,
                    &mut errors,
                );
                flow::check_item(program, def, &mut jumps, &mut errors);
                walked.insert(def);
            }
        }
        let lang = lang::bind(program, &resolution, core, &mut errors);
        crate::native::check(program, &mut errors);
        crate::fields::check(program, &mut errors);
        crate::interface::check(program, &resolution, &mut errors);
        crate::markers::check(program, &mut errors);
        // Only `core` is resolved here, so other files' types come later.
        let types = crate::types::build(
            program,
            &scopes,
            &resolution,
            &lang,
            &jumps,
            None,
            &mut Vec::new(),
        );
        let mut program_errors = program.errors.clone();
        program_errors.extend(errors.iter().cloned());
        Self {
            analysis: Analysis {
                scopes,
                resolution,
                lang,
                jumps,
                types,
                errors,
            },
            traits,
            headers,
            used_members: HashSet::new(),
            core,
            modules: items.into_iter().collect(),
            walked,
            within: HashMap::new(),
            reached: HashSet::new(),
            item_errors: Vec::new(),
            program_errors,
        }
    }

    /// The item `name` stands for in `module`.
    fn find(&self, program: &Program, module: ModuleId, name: &str) -> Result<DefId, RequireError> {
        let scope = self.analysis.scopes.module(module);
        let name = program.intern(name);
        match name.and_then(|name| scope.get(name)) {
            Some(Res::Def(def)) => Ok(def),
            Some(other) => Err(RequireError::NotAnItem(other)),
            None if name.is_some_and(|name| scope.is_ambiguous(name)) => {
                Err(RequireError::Ambiguous)
            }
            None => Err(self
                .failed_import(program, module, name)
                .map_or(RequireError::Missing, RequireError::Import)),
        }
    }

    /// The problem of the `use` in `module` that should have given `name`,
    /// or else of a `*` import there that might have.
    fn failed_import(
        &self,
        program: &Program,
        module: ModuleId,
        name: Option<Symbol>,
    ) -> Option<AirError> {
        let file = program.module(module).file;
        let hir = &program.file(file).hir;
        let mut imports = Vec::new();
        for &item in hir.list(program.module(module).items) {
            if let ItemKind::Use(tree) = hir.item(item).kind {
                flatten(hir, module, file, tree, &[], &mut imports);
            }
        }
        // The named ones first: they say what they give.
        imports.sort_by_key(|import| import.binds.is_none());
        let scopes = &self.analysis.scopes;
        imports.iter().find_map(|import| {
            let glob = import.binds.is_none();
            if !glob && import.binds.map(|(binds, _)| binds) != name {
                return None;
            }
            match scopes.resolve_import(program, module, &import.path, &|_| None) {
                Ok(res) if glob && glob_source(program, res).is_none() => {
                    let span = import.path.last()?.span;
                    Some(AirError::Unresolved { file, span })
                }
                Ok(_) => None,
                Err(PathError::Ambiguous(span)) => Some(AirError::Ambiguous { file, span }),
                Err(PathError::SuperAtRoot(span)) => Some(AirError::SuperAtRoot { file, span }),
                Err(PathError::NotFound(span)) => Some(AirError::Unresolved { file, span }),
                Err(PathError::Private(span)) => Some(AirError::Private { file, span }),
                Err(PathError::NotExported(span)) => Some(AirError::NotExported { file, span }),
            }
        })
    }

    fn require(&mut self, program: &Program, root: DefId) -> Required {
        let new = self.reach(program, root);
        let items: HashSet<DefId> = self
            .reached_by(root)
            .iter()
            .chain(&new)
            .map(|def| self.within.get(def).copied().unwrap_or(*def))
            .collect();
        let mut errors = self.program_errors.clone();
        for (item, found) in &self.item_errors {
            if items.contains(item) {
                errors.extend(found.iter().cloned());
            }
        }
        Required { root, new, errors }
    }

    /// Walks `def` if it is an item of a module that hasn't been.
    fn walk(&mut self, program: &Program, def: DefId) {
        let Some(&module) = self.modules.get(&def) else {
            return;
        };
        if !self.walked.insert(def) {
            return;
        }
        let mut errors = Vec::new();
        let known = self.analysis.resolution.defs.len();
        resolve_item(
            program,
            &self.analysis.scopes,
            &self.traits,
            (def, module),
            &mut self.analysis.resolution,
            &mut errors,
        );
        flow::check_item(program, def, &mut self.analysis.jumps, &mut errors);
        let added = self
            .analysis
            .resolution
            .defs
            .get(known..)
            .unwrap_or_default();
        lang::outside_core(program, added, self.core, &mut errors);
        for &(inner, _) in added {
            if inner != def {
                self.within.insert(inner, def);
            }
        }
        if !errors.is_empty() {
            self.analysis.errors.extend(errors.iter().cloned());
            self.item_errors.push((def, errors));
        }
    }

    /// Adds what `root` reaches to what has been reached, walking as it
    /// goes, and returns what was not there yet. An `impl` is decided
    /// against all that every call has reached.
    fn reach(&mut self, program: &Program, root: DefId) -> Vec<DefId> {
        let mut new = Vec::new();
        let mut queue = VecDeque::from([root]);
        loop {
            while let Some(def) = queue.pop_front() {
                if !self.reached.insert(def) {
                    continue;
                }
                new.push(def);
                // Its references are known once it has been walked.
                self.walk(program, def);
                let next = referred(def, &self.analysis.resolution, &self.analysis.lang);
                queue.extend(next.filter(|d| !self.reached.contains(d)));
                self.used_members
                    .extend(members_used(def, &self.analysis.resolution));
            }
            let found = &self.analysis.resolution.impls;
            let impls: Vec<DefId> = self
                .headers
                .iter()
                .chain(found)
                .filter(|info| !self.reached.contains(&info.def))
                .filter(|info| enabled(program, info, &self.reached, &self.used_members))
                .map(|info| info.def)
                .collect();
            if impls.is_empty() {
                return new;
            }
            queue.extend(impls);
        }
    }

    /// What a run of `root` meets, of what has been reached: what it refers
    /// to, directly or not, and the reached `impl`s with a side among that.
    fn reached_by(&self, root: DefId) -> HashSet<DefId> {
        let resolution = &self.analysis.resolution;
        let mut seen = HashSet::new();
        let mut queue = VecDeque::from([root]);
        loop {
            while let Some(def) = queue.pop_front() {
                if seen.insert(def) {
                    queue.extend(referred(def, resolution, &self.analysis.lang));
                }
            }
            let impls: Vec<DefId> = resolution
                .impls
                .iter()
                .filter(|info| !seen.contains(&info.def) && self.reached.contains(&info.def))
                .filter(|info| {
                    let sides = [info.self_def, info.trait_def];
                    // One with no side that is an item is anyone's.
                    sides.iter().all(Option::is_none)
                        || sides.iter().flatten().any(|d| seen.contains(d))
                })
                .map(|info| info.def)
                .collect();
            if impls.is_empty() {
                return seen;
            }
            queue.extend(impls);
        }
    }
}
