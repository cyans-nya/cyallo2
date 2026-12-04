//! The text form of bytecode, for people: one instruction per line, with
//! its offset, its width when wide, and its operands.
//!
//! ```text
//! fn abs (registers 3, returns 1, params 1)
//!   0000  move.imm          r2, 0
//!   0003  cmp.lt.i64        r2, r1, r2
//!   0007  br.if             r2, -> 0013
//! ```

use std::fmt::Write;

use crate::decode::instructions;
use crate::module::{Function, Module, TrapCode};
use crate::op::OperandKind;

/// The text of every function of `module`.
pub fn module(module: &Module) -> String {
    let mut out = String::new();
    for (index, function) in module.functions.iter().enumerate() {
        if index > 0 {
            out.push('\n');
        }
        out.push_str(&self::function(module, function));
    }
    out
}

/// The text of one function.
pub fn function(module: &Module, function: &Function) -> String {
    let mut out = format!("fn {} (registers {}", function.name, function.registers);
    if function.area > 0 {
        out.push_str(&format!(", area {}", function.area));
    }
    out.push_str(&format!(
        ", returns {}, params {})\n",
        function.returns, function.params
    ));
    for insn in instructions(&function.code) {
        let Ok(insn) = insn else {
            out.push_str("  ????  (undecodable)\n");
            break;
        };
        let wide = match insn.width.bytes() {
            1 => String::new(),
            bytes => format!(".w{}", bytes * BITS_PER_BYTE),
        };
        let name = format!("{}{wide}", insn.op.mnemonic());
        let mut operands = Vec::new();
        for (slot, kind) in insn.op.operands().iter().enumerate() {
            let value = insn.operand(slot);
            operands.push(match kind {
                OperandKind::Reg => format!("r{value}"),
                OperandKind::Imm => value.to_string(),
                OperandKind::Const => {
                    let bits = function.constants.get(value as usize).copied().unwrap_or(0);
                    format!("k{value}({bits:#x})")
                }
                OperandKind::Target => format!("-> {:04}", insn.target(slot)),
                OperandKind::Func => module
                    .functions
                    .get(value as usize)
                    .map_or_else(|| format!("f{value}"), |f| f.name.clone()),
                OperandKind::Intrinsic => module
                    .intrinsics
                    .get(value as usize)
                    .map_or_else(|| format!("i{value}"), |path| path.to_string()),
                OperandKind::Runtime => module
                    .runtime
                    .get(value as usize)
                    .map_or_else(|| format!("r{value}"), |path| path.to_string()),
                OperandKind::Table => {
                    let mut text = format!("t{value}[");
                    if let Some(table) = function.tables.get(value as usize) {
                        for (value, to) in &table.cases {
                            let _ = write!(text, "{value}: {to:04}, ");
                        }
                        let _ = write!(text, "otherwise: {:04}", table.otherwise);
                    }
                    text.push(']');
                    text
                }
                OperandKind::Trap => u32::try_from(value)
                    .ok()
                    .and_then(TrapCode::from_value)
                    .map_or_else(|| value.to_string(), |c| c.to_string()),
            });
        }
        let line = format!(
            "  {:04}  {:<NAME_COLUMN$}{}",
            insn.offset,
            name,
            operands.join(", ")
        );
        let _ = writeln!(out, "{}", line.trim_end());
    }
    out
}

/// Bits in a byte, to name a width by its operand size.
const BITS_PER_BYTE: usize = 8;

/// The column the operands start in, after the mnemonic: past the
/// longest name, `mem.store.i16`, with a width suffix, `.w32`.
pub const NAME_COLUMN: usize = 18;
