//! Words and places for resolved names, for tools: hover text, go to
//! definition, and the playground's AIR view.

use cyallo_hir::hir::{ExprKind, ItemKind, ParamKind, PathRef, RoutineKind, TypeKind};
use cyallo_hir::{ExprId, PatId, TypeId};
use cyallo_lexer::{Span, Symbol};

use crate::Analysis;
use crate::lang::LangTarget;
use crate::program::{FileId, Program};
use crate::res::{DefId, Local, Res};
use crate::resolve::item_name;
use crate::scope::defined_type;

/// `fn max`, `const Point`, or `impl` for an `impl` block.
pub fn def_name(program: &Program, def: DefId) -> String {
    let hir = &program.file(def.file).hir;
    let word = match hir.item(def.item).kind {
        ItemKind::Const { .. } => "const",
        ItemKind::Routine(r) => match r.kind {
            RoutineKind::Fn => "fn",
            RoutineKind::Proc => "proc",
            RoutineKind::UnsafeProc => "unsafe proc",
        },
        ItemKind::Impl { .. } => return "impl".to_owned(),
        ItemKind::Mod { .. } => "mod",
        ItemKind::Use(_) => "use",
        ItemKind::Error => "item",
    };
    match item_name(hir, def.item) {
        Some((name, _)) => format!("{word} {}", program.name(name)),
        None => word.to_owned(),
    }
}

/// What stage 1 of type checking knows of `def`, to follow its name: a
/// routine's signature, `(x: i32) -> bool` as `(i32) -> bool`, or what a
/// `const` is.
fn signature(program: &Program, analysis: &Analysis, def: DefId) -> String {
    use crate::types::{ConstClass, NominalKind};
    if let Some(sig) = analysis.types.routines.get(&def) {
        return analysis.types.display_routine(program, sig);
    }
    match analysis.types.consts.get(&def) {
        Some(ConstClass::Alias(ty)) => format!(" = {}", analysis.types.display(program, *ty)),
        Some(ConstClass::Nominal(kind)) => format!(
            ", a {}",
            match kind {
                NominalKind::Record => "record type",
                NominalKind::Object => "object type",
                NominalKind::Dynamic => "view type",
                NominalKind::Enum => "enum",
                NominalKind::Trait => "trait",
                NominalKind::World => "world",
            }
        ),
        _ => String::new(),
    }
}

/// An item's name, or the whole item for an `impl`.
pub fn def_span(program: &Program, def: DefId) -> Span {
    let hir = &program.file(def.file).hir;
    item_name(hir, def.item).map_or_else(|| hir.item(def.item).span, |(_, span)| span)
}

/// The name of the `index`-th variant of the enum `def` defines.
fn variant(program: &Program, def: DefId, index: u32) -> Option<(Symbol, Span)> {
    let hir = &program.file(def.file).hir;
    match hir.ty(defined_type(program, def)?).kind {
        TypeKind::Enum { variants, .. } => hir
            .list(variants)
            .get(index as usize)
            .map(|v| (v.name.name, v.name.span)),
        _ => None,
    }
}

/// What a lang item is bound to, in words: `fn Range (range.ya)`.
pub fn lang_target(program: &Program, target: LangTarget) -> String {
    let def = target.def();
    let base = format!(
        "{} ({})",
        def_name(program, def),
        program.file(def.file).path
    );
    match target {
        LangTarget::Item(_) => base,
        LangTarget::Variant { def, index } => match variant(program, def, index) {
            Some((name, _)) => format!("variant {} of {base}", program.name(name)),
            None => format!("variant {index} of {base}"),
        },
        LangTarget::Member { member, .. } => {
            let hir = &program.file(def.file).hir;
            let name = item_name(hir, member).map_or_else(String::new, |(n, _)| program.name(n));
            format!("`{name}` in {base}")
        }
    }
}

/// What `res` names, in words. Items outside `from` say which file they
/// are in.
pub fn describe(program: &Program, analysis: &Analysis, res: Res, from: FileId) -> String {
    let in_file = |def: DefId| {
        if def.file == from {
            String::new()
        } else {
            format!(" in {}", program.file(def.file).path)
        }
    };
    match res {
        Res::Module(m) => match program.module(m).name {
            Some(name) => format!("module {}", program.name(name)),
            None => "the root module".to_owned(),
        },
        Res::Component(_) => "component core".to_owned(),
        Res::Def(def) => format!(
            "{}{}{}",
            def_name(program, def),
            signature(program, analysis, def),
            in_file(def)
        ),
        Res::Variant { def, index } => {
            let name = variant(program, def, index)
                .map_or_else(|| index.to_string(), |(n, _)| program.name(n));
            format!(
                "variant {name} of {}{}",
                def_name(program, def),
                in_file(def)
            )
        }
        Res::Local(Local::Binding { file, pat }) => {
            match analysis.types.local_types.get(&(file, pat)) {
                Some(&ty) => format!("local variable: {}", analysis.types.display(program, ty)),
                None => "local variable".to_owned(),
            }
        }
        Res::Local(Local::ConstParam { .. }) => "const parameter".to_owned(),
        Res::Local(Local::GenericParam { .. }) => "generic parameter".to_owned(),
        Res::Primitive(name) => format!("built-in type {}", program.name(name)),
        Res::Lang(item) => match analysis.lang.get(item) {
            Some(target) => format!("<lang {}>: {}", item.name(), lang_target(program, target)),
            None => format!("<lang {}>, not bound", item.name()),
        },
        Res::SelfValue => "self".to_owned(),
        Res::SelfType => "Self".to_owned(),
        Res::Deferred { base: Some(def) } => {
            format!(
                "through {}{}; the rest needs types",
                def_name(program, def),
                in_file(def)
            )
        }
        Res::Deferred { base: None } => "needs types to resolve".to_owned(),
    }
}

/// Where the thing `res` names is written: a file and the name's range.
pub fn definition(program: &Program, analysis: &Analysis, res: Res) -> Option<(FileId, Span)> {
    match res {
        Res::Def(def) | Res::Deferred { base: Some(def) } => {
            Some((def.file, def_span(program, def)))
        }
        Res::Variant { def, index } => {
            let (_, span) = variant(program, def, index)?;
            Some((def.file, span))
        }
        Res::Local(Local::Binding { file, pat }) => {
            Some((file, program.file(file).hir.pat(pat).span))
        }
        Res::Local(Local::GenericParam { def, index }) => {
            let hir = &program.file(def.file).hir;
            let generics = match hir.item(def.item).kind {
                ItemKind::Routine(r) => r.generics,
                ItemKind::Impl { generics, .. } => generics,
                _ => return None,
            };
            let param = hir.list(generics).get(index as usize)?;
            match param.kind {
                cyallo_hir::hir::GenericParamKind::Type { name, .. } => Some((def.file, name.span)),
                cyallo_hir::hir::GenericParamKind::Lifetime { .. } => None,
            }
        }
        Res::Local(Local::ConstParam { def, index }) => {
            let hir = &program.file(def.file).hir;
            let ItemKind::Routine(r) = hir.item(def.item).kind else {
                return None;
            };
            match hir.list(r.params).get(index as usize)?.kind {
                ParamKind::Const { name, .. } => Some((def.file, name.span)),
                _ => None,
            }
        }
        Res::Module(m) => {
            let module = program.module(m);
            let start = Span { start: 0, end: 0 };
            Some((module.file, start))
        }
        Res::Lang(item) => match analysis.lang.get(item)? {
            LangTarget::Item(def) => Some((def.file, def_span(program, def))),
            LangTarget::Variant { def, index } => {
                definition(program, analysis, Res::Variant { def, index })
            }
            LangTarget::Member { def, member } => {
                let hir = &program.file(def.file).hir;
                item_name(hir, member).map(|(_, span)| (def.file, span))
            }
        },
        Res::Component(c) => {
            let root = program.module(program.component(c).root);
            Some((root.file, Span { start: 0, end: 0 }))
        }
        Res::Primitive(_) | Res::SelfValue | Res::SelfType | Res::Deferred { base: None } => None,
    }
}

/// A resolved name in a file: its range, and what it refers to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NameAt {
    /// The name's range.
    pub span: Span,
    /// What it refers to.
    pub res: Res,
}

/// Every resolved name in `file`, in source order. Nodes made by a
/// desugaring are left out: their ranges are those of the code they came
/// from, not of a name.
pub fn names_in(program: &Program, analysis: &Analysis, file: FileId) -> Vec<NameAt> {
    let hir = &program.file(file).hir;
    let resolution = &analysis.resolution;
    let mut names = Vec::new();
    let exprs = resolution
        .exprs
        .iter()
        .filter(|((f, id), _)| *f == file && hir.expr(*id).desugaring.is_none())
        .map(|(&(_, id), &res): (&(FileId, ExprId), &Res)| (expr_name_span(hir, id), res));
    let types = resolution
        .types
        .iter()
        .filter(|((f, _), _)| *f == file)
        .map(|(&(_, id), &res): (&(FileId, TypeId), &Res)| (hir.ty(id).span, res));
    let pats = resolution
        .pats
        .iter()
        .filter(|((f, id), _)| *f == file && hir.pat(*id).desugaring.is_none())
        .map(|(&(_, id), &res): (&(FileId, PatId), &Res)| (hir.pat(id).span, res));
    for (span, res) in exprs.chain(types).chain(pats) {
        names.push(NameAt { span, res });
    }
    names.sort_by_key(|n| (n.span.start, n.span.end));
    names
}

/// The range of the name in a resolved expression: the path of a typed
/// literal `Point{ .. }`, or the whole path expression.
fn expr_name_span(hir: &cyallo_hir::Hir, id: ExprId) -> Span {
    let expr = hir.expr(id);
    match expr.kind {
        ExprKind::TypedLiteral {
            path: PathRef::Written(path),
            ..
        } => path.span,
        _ => expr.span,
    }
}

/// The innermost resolved name in `file` whose range holds `offset`.
pub fn name_at(
    program: &Program,
    analysis: &Analysis,
    file: FileId,
    offset: u32,
) -> Option<NameAt> {
    names_in(program, analysis, file)
        .into_iter()
        .filter(|n| n.span.start <= offset && offset <= n.span.end)
        .min_by_key(|n| n.span.end - n.span.start)
}
