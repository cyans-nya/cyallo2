//! Writing bytecode: an assembler with labels that picks each
//! instruction's width (Q39.3).
//!
//! An instruction is its opcode byte and one operand per slot, each one
//! byte wide; if any operand doesn't fit, the instruction is prefixed by
//! [`WIDE16`](crate::op::WIDE16) or [`WIDE32`](crate::op::WIDE32) and all of
//! its operands take that width. A jump's distance depends on the widths
//! of the instructions it crosses, so layout starts narrow and widens what
//! doesn't fit until nothing changes.

use std::fmt;

use crate::decode::MAX_OPERANDS;
use crate::module::{MirLocation, SwitchTable, TrapCode};
use crate::op::{Op, OperandKind, WIDE16, WIDE32};

/// How wide each operand of an instruction is, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Width {
    /// One byte, with no prefix.
    Narrow = 1,
    /// Two bytes, after [`WIDE16`].
    Wide16 = 2,
    /// Four bytes, after [`WIDE32`].
    Wide32 = 4,
}

impl Width {
    /// The bytes one operand takes.
    pub fn bytes(self) -> usize {
        self as usize
    }

    /// The prefix byte, if any.
    pub fn prefix(self) -> Option<u8> {
        match self {
            Self::Narrow => None,
            Self::Wide16 => Some(WIDE16),
            Self::Wide32 => Some(WIDE32),
        }
    }

    /// The width a prefix byte asks for, if it is one.
    pub fn of_prefix(byte: u8) -> Option<Self> {
        match byte {
            WIDE16 => Some(Self::Wide16),
            WIDE32 => Some(Self::Wide32),
            _ => None,
        }
    }

    /// The narrowest width that holds `value`, read signed or not.
    fn for_value(value: i64, signed: bool) -> Option<Self> {
        let fits = |bits: u32| {
            if signed {
                let half = 1i64 << (bits - 1);
                (-half..half).contains(&value)
            } else {
                (0..1i64 << bits).contains(&value)
            }
        };
        [Self::Narrow, Self::Wide16, Self::Wide32]
            .into_iter()
            .find(|w| fits(u32::try_from(w.bytes() * BITS_PER_BYTE).unwrap_or(u32::MAX)))
    }

    /// The size of an instruction with `operands` operands at this width.
    pub fn size(self, operands: usize) -> usize {
        usize::from(self.prefix().is_some()) + OPCODE_BYTES + operands * self.bytes()
    }
}

/// Bits in a byte.
const BITS_PER_BYTE: usize = 8;

/// The bytes an opcode takes.
const OPCODE_BYTES: usize = 1;

/// A position in the code, bound to an instruction once it is emitted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Label(pub(crate) u32);

/// One operand as written to the assembler.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arg {
    /// A register.
    Reg(u32),
    /// An immediate value; one beyond 32 bits goes in the constant pool.
    Imm(i64),
    /// A constant-pool index.
    Const(u32),
    /// Where a jump goes.
    Target(Label),
    /// A function's index.
    Func(u32),
    /// An intrinsic's index.
    Intrinsic(u32),
    /// A runtime routine's index.
    Runtime(u32),
    /// A switch table's index.
    Table(u32),
    /// A trap's code.
    Trap(TrapCode),
}

/// What went wrong laying out code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EncodeError {
    /// A jump goes to a label never bound.
    UnboundLabel,
    /// An operand doesn't fit in 32 bits.
    OperandTooLarge {
        /// The instruction's opcode.
        op: Op,
    },
    /// An operand isn't of the kind its slot takes.
    WrongOperand {
        /// The instruction's opcode.
        op: Op,
    },
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnboundLabel => f.write_str("a jump goes to a label that was never bound"),
            Self::OperandTooLarge { op } => {
                write!(
                    f,
                    "an operand of `{}` doesn't fit in 32 bits",
                    op.mnemonic()
                )
            }
            Self::WrongOperand { op } => {
                write!(
                    f,
                    "an operand of `{}` isn't of the kind its slot takes",
                    op.mnemonic()
                )
            }
        }
    }
}

/// An instruction's operands, held inline: no instruction has more than
/// [`MAX_OPERANDS`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Args {
    items: [Arg; MAX_OPERANDS],
    len: u8,
}

impl Args {
    /// The operands `args`.
    pub(crate) fn new(args: &[Arg]) -> Self {
        assert!(args.len() <= MAX_OPERANDS, "{} operands", args.len());
        let mut items = [Arg::Imm(0); MAX_OPERANDS];
        items[..args.len()].copy_from_slice(args);
        Self {
            items,
            len: args.len() as u8,
        }
    }

    /// Drops every operand.
    pub(crate) fn clear(&mut self) {
        self.len = 0;
    }
}

impl std::ops::Deref for Args {
    type Target = [Arg];

    fn deref(&self) -> &[Arg] {
        &self.items[..usize::from(self.len)]
    }
}

impl std::ops::DerefMut for Args {
    fn deref_mut(&mut self) -> &mut [Arg] {
        &mut self.items[..usize::from(self.len)]
    }
}

impl<'a> IntoIterator for &'a Args {
    type Item = &'a Arg;
    type IntoIter = std::slice::Iter<'a, Arg>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

/// An instruction waiting for layout.
#[derive(Clone, Copy)]
pub(crate) struct Pending {
    pub(crate) op: Op,
    pub(crate) args: Args,
    pub(crate) location: Option<MirLocation>,
}

/// The code an [`Assembler`] produces.
#[derive(Clone, Debug, Default)]
pub struct Code {
    /// The instructions.
    pub bytes: Vec<u8>,
    /// The constant pool.
    pub constants: Vec<u64>,
    /// The switch tables, with offsets resolved.
    pub tables: Vec<SwitchTable>,
    /// Each instruction's offset and the MIR location it came from.
    pub locations: Vec<(u32, MirLocation)>,
    /// For each [`Assembler::mark`], in order, the offset of the
    /// instruction after the one it marked.
    pub marks: Vec<u32>,
}

/// Builds one function's code.
#[derive(Clone, Default)]
pub struct Assembler {
    pub(crate) insns: Vec<Pending>,
    /// The instruction each label is bound to.
    pub(crate) labels: Vec<Option<usize>>,
    constants: Vec<u64>,
    pub(crate) tables: Vec<(Vec<(u64, Label)>, Label)>,
    location: Option<MirLocation>,
    /// The instructions [`Self::mark`] marked, by index.
    pub(crate) marks: Vec<usize>,
    /// Registers known to hold a value since the last label, which
    /// [`Self::load`] needn't load again.
    known: Vec<(u32, u64)>,
    /// Where each constant-pool entry is.
    pool: std::collections::HashMap<u64, u32>,
}

impl Assembler {
    /// An empty function.
    pub fn new() -> Self {
        Self::default()
    }

    /// A new label, bound later with [`Self::bind`].
    pub fn label(&mut self) -> Label {
        self.labels.push(None);
        Label(cyallo_lexer::error::to_offset(self.labels.len() - 1))
    }

    /// Binds `label` to the next instruction emitted.
    pub fn bind(&mut self, label: Label) {
        if let Some(slot) = self.labels.get_mut(label.0 as usize) {
            *slot = Some(self.insns.len());
        }
        // Another path may arrive here with other values.
        self.known.clear();
    }

    /// The MIR location the next instructions come from.
    pub fn at(&mut self, location: MirLocation) {
        self.location = Some(location);
    }

    /// Appends an instruction.
    pub fn emit(&mut self, op: Op, args: &[Arg]) {
        self.forget(op, args);
        self.insns.push(Pending {
            op,
            args: Args::new(args),
            location: self.location,
        });
    }

    /// Drops what [`Self::known`] holds that `op` may change: a compute
    /// instruction writes only its first register, a write to memory none,
    /// and anything else, as a call or a copy of several registers, may
    /// write any.
    fn forget(&mut self, op: Op, args: &[Arg]) {
        let name = op.mnemonic();
        if name.starts_with("mem.store") || matches!(op, Op::MemCopy | Op::MemCopyN | Op::MemFill) {
            return;
        }
        let computes = (["math.", "cmp.", "bits."]
            .iter()
            .any(|prefix| name.starts_with(prefix))
            && args.iter().all(|a| matches!(a, Arg::Reg(_))))
            || matches!(op, Op::MoveImm | Op::MoveConst);
        match args.first() {
            Some(&Arg::Reg(dst)) if computes => self.known.retain(|&(r, _)| r != dst),
            _ => self.known.clear(),
        }
    }

    /// Marks the last instruction emitted, so [`Code::marks`] gives the
    /// offset after it: where a call returns to.
    pub fn mark(&mut self) {
        self.marks.push(self.insns.len());
    }

    /// The constant-pool index of `bits`, added if new.
    pub fn constant(&mut self, bits: u64) -> u32 {
        if let Some(&index) = self.pool.get(&bits) {
            return index;
        }
        self.constants.push(bits);
        let index = cyallo_lexer::error::to_offset(self.constants.len() - 1);
        self.pool.insert(bits, index);
        index
    }

    /// A new switch table.
    pub fn table(&mut self, mut cases: Vec<(u64, Label)>, otherwise: Label) -> u32 {
        cases.sort_by_key(|&(value, _)| value);
        self.tables.push((cases, otherwise));
        cyallo_lexer::error::to_offset(self.tables.len() - 1)
    }

    /// A new label, where the switch table `table` jumps for `value`, which
    /// it has no case for yet.
    pub fn case(&mut self, table: u32, value: u64) -> Label {
        let label = self.label();
        let (cases, _) = &mut self.tables[table as usize];
        let at = cases.partition_point(|&(v, _)| v < value);
        cases.insert(at, (value, label));
        label
    }

    /// Emits `dst = value`, as an immediate if it fits in 32 bits and from
    /// the constant pool otherwise.
    pub fn load(&mut self, dst: u32, bits: u64) {
        if self.known.contains(&(dst, bits)) {
            return;
        }
        let value = bits as i64;
        if Width::for_value(value, true).is_some() {
            self.emit(Op::MoveImm, &[Arg::Reg(dst), Arg::Imm(value)]);
        } else {
            let index = self.constant(bits);
            self.emit(Op::MoveConst, &[Arg::Reg(dst), Arg::Const(index)]);
        }
        self.known.retain(|&(r, _)| r != dst);
        self.known.push((dst, bits));
    }

    /// Lays the code out.
    pub fn finish(self) -> Result<Code, EncodeError> {
        let mut widths = vec![Width::Narrow; self.insns.len()];
        let offsets = loop {
            let offsets = self.offsets(&widths);
            let mut changed = false;
            for (i, insn) in self.insns.iter().enumerate() {
                let needed = self.width(insn, offsets[i], &offsets)?;
                if needed > widths[i] {
                    widths[i] = needed;
                    changed = true;
                }
            }
            if !changed {
                break offsets;
            }
        };
        let mut bytes = Vec::with_capacity(offsets[self.insns.len()]);
        let mut locations = Vec::new();
        for (i, insn) in self.insns.iter().enumerate() {
            if let Some(location) = insn.location {
                locations.push((to_u32(offsets[i]), location));
            }
            let width = widths[i];
            bytes.extend(width.prefix());
            bytes.push(insn.op as u8);
            for &arg in &insn.args {
                let value = self.value(arg, offsets[i], &offsets)?;
                bytes.extend_from_slice(&value.to_le_bytes()[..width.bytes()]);
            }
        }
        let tables = self
            .tables
            .iter()
            .map(|(cases, otherwise)| {
                let cases = cases
                    .iter()
                    .map(|&(value, label)| Ok((value, to_u32(self.bound(label, &offsets)?))))
                    .collect::<Result<_, EncodeError>>()?;
                Ok(SwitchTable {
                    cases,
                    otherwise: to_u32(self.bound(*otherwise, &offsets)?),
                })
            })
            .collect::<Result<_, EncodeError>>()?;
        let marks = self.marks.iter().map(|&i| to_u32(offsets[i])).collect();
        Ok(Code {
            bytes,
            constants: self.constants,
            tables,
            locations,
            marks,
        })
    }

    /// Each instruction's offset at these widths, and the end.
    fn offsets(&self, widths: &[Width]) -> Vec<usize> {
        let mut offsets = Vec::with_capacity(self.insns.len() + 1);
        let mut at = 0;
        for (insn, width) in self.insns.iter().zip(widths) {
            offsets.push(at);
            at += width.size(insn.args.len());
        }
        offsets.push(at);
        offsets
    }

    /// The offset `label` is bound to.
    fn bound(&self, label: Label, offsets: &[usize]) -> Result<usize, EncodeError> {
        let insn = self
            .labels
            .get(label.0 as usize)
            .copied()
            .flatten()
            .ok_or(EncodeError::UnboundLabel)?;
        Ok(offsets[insn])
    }

    /// The value an operand encodes, for an instruction at `at`.
    fn value(&self, arg: Arg, at: usize, offsets: &[usize]) -> Result<i64, EncodeError> {
        Ok(match arg {
            Arg::Reg(v)
            | Arg::Const(v)
            | Arg::Func(v)
            | Arg::Intrinsic(v)
            | Arg::Runtime(v)
            | Arg::Table(v) => i64::from(v),
            Arg::Imm(v) => v,
            Arg::Target(label) => {
                let to = self.bound(label, offsets)?;
                i64::try_from(to).unwrap_or(i64::MAX) - i64::try_from(at).unwrap_or(i64::MAX)
            }
            Arg::Trap(code) => i64::from(code as u8),
        })
    }

    /// The narrowest width every operand of `insn` fits.
    fn width(&self, insn: &Pending, at: usize, offsets: &[usize]) -> Result<Width, EncodeError> {
        let kinds = insn.op.operands();
        if kinds.len() != insn.args.len() {
            return Err(EncodeError::WrongOperand { op: insn.op });
        }
        let mut width = Width::Narrow;
        for (&kind, &arg) in kinds.iter().zip(&insn.args) {
            if !arg_fits(kind, arg) {
                return Err(EncodeError::WrongOperand { op: insn.op });
            }
            let value = self.value(arg, at, offsets)?;
            let needed = Width::for_value(value, kind.signed())
                .ok_or(EncodeError::OperandTooLarge { op: insn.op })?;
            width = width.max(needed);
        }
        Ok(width)
    }
}

/// True if `arg` is of the kind a slot of kind `kind` takes.
fn arg_fits(kind: OperandKind, arg: Arg) -> bool {
    matches!(
        (kind, arg),
        (OperandKind::Reg, Arg::Reg(_))
            | (OperandKind::Imm, Arg::Imm(_))
            | (OperandKind::Const, Arg::Const(_))
            | (OperandKind::Target, Arg::Target(_))
            | (OperandKind::Func, Arg::Func(_))
            | (OperandKind::Intrinsic, Arg::Intrinsic(_))
            | (OperandKind::Runtime, Arg::Runtime(_))
            | (OperandKind::Table, Arg::Table(_))
            | (OperandKind::Trap, Arg::Trap(_))
    )
}

use cyallo_lexer::error::to_offset as to_u32;
