//! The AIR part of the report: the source loaded as the entry file of a
//! component with `core`, its names resolved, its lang items bound, its
//! items' signatures, and what each type-building call expands to. The
//! MIR part ([`crate::mir`]) is built from the same analysis.
//!
//! Only the entry file is shown: `mod name;` finds no other file here, so
//! it is reported as a missing module.

use cyallo_air::lang::ALL;
use cyallo_air::resolve::item_name;
use cyallo_air::{
    Analysis, ComponentId, DefId, FileId, LangTarget, MemoryLoader, Options, Program, Res,
    describe, load_with_core,
};
use cyallo_lexer::Span;

use crate::json::Json;
use crate::report::MAX_TREE_HEIGHT;

/// The path the source is loaded under.
const ENTRY: &str = "main.ya";

/// Loads a whole-file source with `core` and analyses it: the program,
/// and its component with the analysis if the entry loaded.
pub(crate) fn load(source: &[u8]) -> (Program, Option<(ComponentId, Analysis)>) {
    let loader = MemoryLoader::new().file(ENTRY, source.to_vec());
    let options = Options {
        max_tree_height: MAX_TREE_HEIGHT,
        ..Options::default()
    };
    let (program, root) = load_with_core(&loader, ENTRY, options);
    // On WebAssembly no thread is started, so `analyze` cannot fail there.
    let analysed = root.and_then(|root| Some((root, cyallo_eval::analyze(&program).ok()?)));
    (program, analysed)
}

/// Writes the `air`, `mir` and `bytecode` objects for a whole-file source.
pub fn write_air(j: &mut Json, source: &[u8]) {
    let (program, analysed) = load(source);
    let Some((component, analysis)) = analysed else {
        j.key("air");
        j.null();
        j.key("mir");
        j.null();
        j.key("bytecode");
        j.null();
        return;
    };
    let entry = program.module(program.component(component).root).file;
    let view = View {
        program: &program,
        analysis: &analysis,
        entry,
    };
    j.key("air");
    j.begin_object();
    j.key("errors");
    view.errors(j);
    j.key("names");
    view.names(j);
    j.key("lang");
    view.lang(j);
    j.key("signatures");
    view.signatures(j);
    j.key("expansions");
    view.expansions(j);
    j.end_object();
    j.key("mir");
    crate::mir::write_mir(j, &program, &analysis, entry);
    j.key("bytecode");
    crate::bytecode::write_bytecode(j, &program, &analysis, entry);
}

struct View<'a> {
    program: &'a Program,
    analysis: &'a Analysis,
    entry: FileId,
}

impl View<'_> {
    /// `{ message, start, end, warning }` for each problem in the entry file, and
    /// each problem with no place (such as a missing lang item).
    fn errors(&self, j: &mut Json) {
        j.begin_array();
        let all = self.program.errors.iter().chain(&self.analysis.errors);
        for error in all {
            let at = match error.place() {
                Some((file, _)) if file != self.entry => continue,
                place => place.map(|(_, span)| span),
            };
            j.begin_object();
            j.field_str(
                "message",
                &error.display(self.program, &self.analysis.types).to_string(),
            );
            write_span(j, at);
            j.key("warning");
            j.bool(error.is_warning());
            j.end_object();
        }
        j.end_array();
    }

    /// `{ start, end, kind, label, target }` for each resolved name in the
    /// entry file, in source order. `target` is the source range of what it
    /// names, if that is in the entry file.
    fn names(&self, j: &mut Json) {
        let names: Vec<(Span, Res)> = describe::names_in(self.program, self.analysis, self.entry)
            .into_iter()
            .map(|n| (n.span, n.res))
            .collect();
        j.begin_array();
        for (span, res) in names {
            j.begin_object();
            j.field_num("start", u64::from(span.start));
            j.field_num("end", u64::from(span.end));
            j.field_str("kind", kind(res));
            j.field_str("label", &self.label(res));
            j.key("target");
            match self.target(res) {
                Some(span) => {
                    j.begin_object();
                    j.field_num("start", u64::from(span.start));
                    j.field_num("end", u64::from(span.end));
                    j.end_object();
                }
                None => j.null(),
            }
            j.end_object();
        }
        j.end_array();
    }

    /// `{ item, target }` for each lang item: what `core` binds it to.
    fn lang(&self, j: &mut Json) {
        j.begin_array();
        for item in ALL {
            j.begin_object();
            j.field_str("item", item.name());
            j.key("target");
            match self.analysis.lang.get(item) {
                Some(target) => j.string(&self.lang_target(target)),
                None => j.null(),
            }
            j.end_object();
        }
        j.end_array();
    }

    /// `{ name, kind, text, start, end }` for each routine and `const` in
    /// the entry file, in source order: its signature, or what the `const`
    /// is (stage 1 of type checking).
    fn signatures(&self, j: &mut Json) {
        use cyallo_air::types::{ConstClass, NominalKind};
        let types = &self.analysis.types;
        let hir = &self.program.file(self.entry).hir;
        let mut rows = Vec::new();
        for item in hir.item_ids() {
            let def = DefId {
                file: self.entry,
                item,
            };
            let Some((name, span)) = item_name(hir, item) else {
                continue;
            };
            let row = if let Some(sig) = types.routines.get(&def) {
                let word = match hir.item(item).kind {
                    cyallo_hir::hir::ItemKind::Routine(r) => match r.kind {
                        cyallo_hir::hir::RoutineKind::Fn => "fn",
                        cyallo_hir::hir::RoutineKind::Proc => "proc",
                        cyallo_hir::hir::RoutineKind::UnsafeProc => "unsafe proc",
                    },
                    _ => "fn",
                };
                (word, types.display_routine(self.program, sig))
            } else if let Some(class) = types.consts.get(&def) {
                let text = match class {
                    ConstClass::Alias(ty) => format!("= {}", types.display(self.program, *ty)),
                    ConstClass::Nominal(kind) => match kind {
                        NominalKind::Record => "a record type",
                        NominalKind::Object => "an object type",
                        NominalKind::Dynamic => "a view type",
                        NominalKind::Enum => "an enum",
                        NominalKind::Trait => "a trait",
                        NominalKind::World => "a world",
                    }
                    .to_owned(),
                    ConstClass::Computed => "a type only evaluation can tell".to_owned(),
                    ConstClass::Value => "a value".to_owned(),
                };
                ("const", text)
            } else {
                continue;
            };
            rows.push((span, self.program.name(name), row));
        }
        rows.sort_by_key(|(span, ..)| span.start);
        j.begin_array();
        for (span, name, (kind, text)) in rows {
            j.begin_object();
            j.field_str("name", &name);
            j.field_str("kind", kind);
            j.field_str("text", &text);
            write_span(j, Some(span));
            j.end_object();
        }
        j.end_array();
    }

    /// `{ call, result, start, end }` for each distinct type-building call
    /// written in the entry file, at its first place: what it expands to
    /// (stage 2).
    fn expansions(&self, j: &mut Json) {
        use cyallo_air::types::Expansion;
        let types = &self.analysis.types;
        let hir = &self.program.file(self.entry).hir;
        let mut rows: Vec<(Span, cyallo_air::types::TyId)> = types
            .written
            .iter()
            .filter(|((file, _), _)| *file == self.entry)
            .filter(|(_, ty)| types.expansion(**ty).is_some())
            .map(|(&(_, written), &ty)| (hir.ty(written).span, ty))
            .collect();
        rows.sort_by_key(|(span, _)| (span.start, span.end));
        let mut seen = std::collections::HashSet::new();
        j.begin_array();
        for (span, ty) in rows {
            if !seen.insert(ty) {
                continue;
            }
            let result = match types.expansion(ty) {
                Some(Expansion::Nominal { body, .. }) => types.display(self.program, *body),
                Some(Expansion::Alias(to)) => format!("= {}", types.display(self.program, *to)),
                Some(Expansion::Native) => "provided by the runtime".to_owned(),
                Some(Expansion::Stuck) | None => "stays as written".to_owned(),
            };
            j.begin_object();
            j.field_str("call", &types.display(self.program, ty));
            j.field_str("result", &result);
            write_span(j, Some(span));
            j.end_object();
        }
        j.end_array();
    }

    fn lang_target(&self, target: LangTarget) -> String {
        describe::lang_target(self.program, target)
    }

    fn label(&self, res: Res) -> String {
        describe::describe(self.program, self.analysis, res, self.entry)
    }

    /// Where the named thing is written, if in the entry file.
    fn target(&self, res: Res) -> Option<Span> {
        describe::definition(self.program, self.analysis, res)
            .filter(|&(file, span)| file == self.entry && span.end > span.start)
            .map(|(_, span)| span)
    }
}

/// A short kind for colouring: `item`, `local`, `type`, `lang`, `module`
/// or `deferred`.
fn kind(res: Res) -> &'static str {
    match res {
        Res::Def(_) | Res::Variant { .. } => "item",
        Res::Local(_) | Res::SelfValue => "local",
        Res::Primitive(_) | Res::SelfType => "type",
        Res::Lang(_) => "lang",
        Res::Module(_) | Res::Component(_) => "module",
        Res::Deferred { .. } => "deferred",
    }
}

/// `start` and `end`, or both `null`.
pub(crate) fn write_span(j: &mut Json, span: Option<Span>) {
    match span {
        Some(span) => {
            j.field_num("start", u64::from(span.start));
            j.field_num("end", u64::from(span.end));
        }
        None => {
            j.key("start");
            j.null();
            j.key("end");
            j.null();
        }
    }
}
