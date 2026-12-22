//! The MIR part of the report: each body written in the entry file, built
//! from its AIR, as text, and the problems that checking moves and
//! `match` exhaustiveness finds there.

use std::alloc::Global;

use cyallo_air::{Analysis, FileId, Program};
use cyallo_mir::{BuildError, print};

use crate::air::write_span;
use crate::json::Json;

/// Writes the `mir` object: `{ errors, bodies }`.
pub fn write_mir(j: &mut Json, program: &Program, analysis: &Analysis, entry: FileId) {
    let mir = match cyallo_mir::build_file(program, analysis, entry, Global) {
        Ok(mir) => mir,
        Err(error @ BuildError::Unchecked { .. }) => {
            write_not_built(j, &error, "bodies");
            return;
        }
        // On WebAssembly no thread is started, so this cannot happen there.
        Err(BuildError::Thread(_)) => {
            j.null();
            return;
        }
    };
    j.begin_object();
    j.key("errors");
    j.begin_array();
    for error in &mir.errors {
        let at = match error.place() {
            Some((file, _)) if file != entry => continue,
            place => place.map(|(_, span)| span),
        };
        j.begin_object();
        j.field_str("message", &error.to_string());
        write_span(j, at);
        j.key("warning");
        j.bool(error.is_warning());
        j.end_object();
    }
    j.end_array();
    j.key("bodies");
    j.begin_array();
    for (id, body) in mir.bodies_in(entry) {
        j.begin_object();
        j.field_str("name", &print::body_path(program, analysis, &mir, id));
        write_span(j, Some(body.span));
        j.field_num("blocks", body.blocks.len() as u64);
        j.field_num("locals", body.locals.len() as u64);
        j.field_str("text", &print::body(program, analysis, &mir, id));
        j.end_object();
    }
    j.end_array();
    j.end_object();
}

/// Writes `{ errors: [why], <list>: [] }` for a stage that wasn't run
/// because the program has errors.
pub(crate) fn write_not_built(j: &mut Json, error: &dyn std::fmt::Display, list: &str) {
    j.begin_object();
    j.key("errors");
    j.begin_array();
    j.begin_object();
    j.field_str("message", &error.to_string());
    write_span(j, None);
    j.key("warning");
    j.bool(false);
    j.end_object();
    j.end_array();
    j.key(list);
    j.begin_array();
    j.end_array();
    j.end_object();
}
