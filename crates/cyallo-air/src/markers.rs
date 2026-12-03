//! `#[not(..)]`: a type gives up computed markers on purpose (Q34.4), so a
//! marker is a promise its author makes rather than an accident of its
//! fields. Each name must be one of the markers the compiler computes.
//!
//! Type checking computes the markers and checks that `#[not(..)]` is on a
//! type (`types/check/marker.rs`).

use cyallo_hir::hir::SegmentName;
use cyallo_lexer::Span;

use crate::error::AirError;
use crate::program::{FileId, Program, to_index};

/// The attribute.
const NOT: &str = "not";

/// The computed markers a type may give up.
pub const MARKERS: [&str; 4] = ["Plain", "Owned", "Send", "Sync"];

/// Reports a `#[not]` with no list, and each name in one that isn't a
/// marker.
pub fn check(program: &Program, errors: &mut impl Extend<AirError>) {
    for (index, source) in program.files.iter().enumerate() {
        let file = FileId(to_index(index));
        let text = source.source.bytes();
        for item in source.hir.items() {
            for attr in source.hir.list(item.attrs) {
                let is_not = matches!(
                    source.hir.list(attr.path.segments),
                    [segment] if matches!(segment.name, SegmentName::Ident(name)
                        if program.name_is(name, NOT))
                );
                if !is_not {
                    continue;
                }
                let names = attr
                    .args
                    .map(|args| names_in(text, args))
                    .unwrap_or_default();
                if names.is_empty() {
                    errors.extend([AirError::EmptyMarkerList {
                        file,
                        span: attr.span,
                    }]);
                }
                for (name, span) in names {
                    if !MARKERS.contains(&name.as_str()) {
                        errors.extend([AirError::UnknownMarker { file, span }]);
                    }
                }
            }
        }
    }
}

/// The markers the item `def` gives up with `#[not(..)]`.
pub(crate) fn given_up(program: &Program, def: crate::res::DefId) -> Vec<String> {
    let source = program.file(def.file);
    let hir = &source.hir;
    let mut out = Vec::new();
    for attr in hir.list(hir.item(def.item).attrs) {
        let is_not = matches!(
            hir.list(attr.path.segments),
            [segment] if matches!(segment.name, SegmentName::Ident(name)
                if program.name_is(name, NOT))
        );
        if is_not && let Some(args) = attr.args {
            out.extend(
                names_in(source.source.bytes(), args)
                    .into_iter()
                    .map(|(n, _)| n),
            );
        }
    }
    out
}

/// The `#[not(..)]` attributes of the item `def`, by span.
pub(crate) fn not_attributes(program: &Program, def: crate::res::DefId) -> Vec<Span> {
    let hir = &program.file(def.file).hir;
    hir.list(hir.item(def.item).attrs)
        .iter()
        .filter(|attr| {
            matches!(
                hir.list(attr.path.segments),
                [segment] if matches!(segment.name, SegmentName::Ident(name)
                    if program.name_is(name, NOT))
            )
        })
        .map(|attr| attr.span)
        .collect()
}

/// The comma-separated names in `args`, each with its span.
fn names_in(text: &[u8], args: Span) -> Vec<(String, Span)> {
    let (start, end) = (args.start as usize, args.end as usize);
    let Some(inside) = text.get(start..end) else {
        return Vec::new();
    };
    let mut names = Vec::new();
    let mut at = start;
    for part in inside.split(|&b| b == b',') {
        let lead = part.iter().take_while(|b| b.is_ascii_whitespace()).count();
        let trail = part
            .iter()
            .rev()
            .take_while(|b| b.is_ascii_whitespace())
            .count();
        if lead < part.len() {
            let name = &part[lead..part.len() - trail];
            let from = at + lead;
            names.push((
                String::from_utf8_lossy(name).into_owned(),
                Span {
                    start: to_index(from),
                    end: to_index(from + name.len()),
                },
            ));
        }
        at += part.len() + 1;
    }
    names
}
