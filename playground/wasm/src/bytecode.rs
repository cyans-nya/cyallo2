//! The bytecode part of the report: each routine of the entry file lowered
//! from its MIR, with every instance of a generic routine it calls,
//! `core`'s included, as text, and why each routine that isn't lowered yet
//! wasn't (Q39).

use std::alloc::Global;

use cyallo_air::{Analysis, FileId, Program};
use cyallo_bytecode::lower::lower;
use cyallo_bytecode::{disasm, verify};
use cyallo_mir::{BodyOwner, BuildError};

use crate::air::write_span;
use crate::json::Json;
use crate::mir::write_not_built;

/// Writes the `bytecode` object: `{ errors, functions }`.
pub fn write_bytecode(j: &mut Json, program: &Program, analysis: &Analysis, entry: FileId) {
    // Every body is built: the instances the entry file calls may be
    // anywhere, `core` included.
    let mir = match cyallo_mir::build(program, analysis, Global) {
        Ok(mir) => mir,
        Err(error @ BuildError::Unchecked { .. }) => {
            write_not_built(j, &error, "functions");
            return;
        }
        Err(BuildError::Thread(_)) => {
            j.null();
            return;
        }
    };
    let lowered = match lower(program, analysis, &mir, Some(&[entry])) {
        Ok(lowered) => lowered,
        Err(rejected) => {
            write_not_built(j, &rejected, "functions");
            return;
        }
    };
    let verified = verify(&lowered.module);
    j.begin_object();
    j.key("errors");
    j.begin_array();
    // An instance elsewhere that fails is reported through what in the
    // entry file calls it.
    for error in lowered.errors.iter().filter(|e| e.file == entry) {
        j.begin_object();
        j.field_str("message", &error.to_string());
        write_span(j, Some(error.span));
        j.end_object();
    }
    if let Err(error) = verified {
        j.begin_object();
        j.field_str("message", &error.to_string());
        write_span(j, None);
        j.end_object();
    }
    j.end_array();
    j.key("functions");
    j.begin_array();
    for (function, def) in lowered.module.functions.iter().zip(&lowered.routines) {
        let span = mir
            .bodies
            .iter()
            .find(|b| b.owner == BodyOwner::Routine(*def) && b.file == entry)
            .map(|b| b.span);
        j.begin_object();
        j.field_str("name", &function.name);
        write_span(j, span);
        j.field_num("size", function.code.len() as u64);
        j.field_num("registers", u64::from(function.registers));
        j.field_str("text", &disasm::function(&lowered.module, function));
        j.end_object();
    }
    j.end_array();
    j.end_object();
}
