//! The AIR part of the report: the source loaded as the entry file of a
//! component with `core`, its names resolved, its lang items bound, and
//! what `main` reaches.
//!
//! Only the entry file is shown: `mod name;` finds no other file here, so
//! it is reported as a missing module.

use cyallo_air::lang::ALL;
use cyallo_air::{
    Analysis, DefId, FileId, LangTarget, MemoryLoader, Program, Res, analyze, describe,
    load_with_core,
};
use cyallo_lexer::Span;

use crate::json::Json;

/// The path the source is loaded under.
const ENTRY: &str = "main.ya";

/// Writes the `air` object for a whole-file source.
pub fn write_air(j: &mut Json, source: &[u8]) {
    let loader = MemoryLoader::new().file(ENTRY, source.to_vec());
    let (program, root) = load_with_core(&loader, ENTRY);
    let Some(root) = root else {
        j.null();
        return;
    };
    let analysis = analyze(&program, root);
    let entry = program.module(program.component(root).root).file;
    let view = View {
        program: &program,
        analysis: &analysis,
        entry,
    };
    j.begin_object();
    j.key("errors");
    view.errors(j);
    j.key("names");
    view.names(j);
    j.key("reachable");
    view.reachable(j);
    j.key("lang");
    view.lang(j);
    j.end_object();
}

struct View<'a> {
    program: &'a Program,
    analysis: &'a Analysis,
    entry: FileId,
}

impl View<'_> {
    /// `{ message, start, end }` for each problem in the entry file, and
    /// each problem with no place (such as a missing `main`).
    fn errors(&self, j: &mut Json) {
        j.begin_array();
        let all = self.program.errors.iter().chain(&self.analysis.errors);
        for error in all {
            let at = match error.place() {
                Some((file, _)) if file != self.entry => continue,
                place => place.map(|(_, span)| span),
            };
            j.begin_object();
            j.field_str("message", &error.to_string());
            write_span(j, at);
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

    /// `{ name, where, start, end }` for each reachable declaration, in the
    /// order reached. `start` and `end` are set for the entry file's own.
    fn reachable(&self, j: &mut Json) {
        j.begin_array();
        for &def in &self.analysis.reachable {
            j.begin_object();
            j.field_str("name", &self.def_name(def));
            j.field_str("where", &self.program.file(def.file).path);
            let span = (def.file == self.entry).then(|| self.def_span(def));
            write_span(j, span);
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

    fn def_name(&self, def: DefId) -> String {
        describe::def_name(self.program, def)
    }

    fn def_span(&self, def: DefId) -> Span {
        describe::def_span(self.program, def)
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
fn write_span(j: &mut Json, span: Option<Span>) {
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
