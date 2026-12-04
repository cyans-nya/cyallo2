//! The instruction set: every opcode, its operands and its name.
//!
//! Instructions are typed and take three operands where they compute
//! (Q39.2): `add.i64 r3, r1, r2` writes `r1 + r2` to `r3`. Registers hold
//! scalars of at most 8 bytes (Q39.7). A signed integer is kept
//! sign-extended to 64 bits and an unsigned one zero-extended, so equality,
//! the bitwise operations and 64-bit moves need no type, and only
//! arithmetic that can overflow, shifts, ordering and conversions do.
//!
//! Every instruction that moves the program counter anywhere but to the
//! next instruction starts with `br`.

/// What one operand of an instruction is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OperandKind {
    /// A register of the frame.
    Reg,
    /// A signed immediate value.
    Imm,
    /// An index into the function's constant pool.
    Const,
    /// A jump distance, signed, from the start of the instruction.
    Target,
    /// An index into the module's functions.
    Func,
    /// An index into the function's switch tables.
    Table,
    /// What a trap reports, as a [`crate::TrapCode`].
    Trap,
}

impl OperandKind {
    /// True if the operand is read sign-extended.
    pub fn signed(self) -> bool {
        matches!(self, Self::Imm | Self::Target)
    }
}

/// Declares the opcodes: each variant, its operands and its name. The
/// leading `$` lets it declare [`with_opcodes!`], which needs `$` of its
/// own.
macro_rules! opcodes {
    ($d:tt $( $(#[$doc:meta])* $name:ident = $text:literal ( $($kind:ident),* ); )*) => {
        /// Calls the macro `callback` with every opcode's name, in
        /// encoding order: `callback! { Nop Mov Imm .. }`. The interpreter
        /// builds its handler tables from it.
        #[macro_export]
        macro_rules! with_opcodes {
            ($d callback:ident) => {
                $d callback! { $($name)* }
            };
        }

        /// An opcode. Its value is the byte that encodes it.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        #[repr(u8)]
        pub enum Op {
            $( $(#[$doc])* $name, )*
        }

        impl Op {
            /// Every opcode, in encoding order.
            pub const ALL: &'static [Op] = &[ $(Op::$name,)* ];

            /// Its operands, in order.
            pub fn operands(self) -> &'static [OperandKind] {
                match self {
                    $( Op::$name => &[$(OperandKind::$kind),*], )*
                }
            }

            /// Its name in the text form.
            pub fn mnemonic(self) -> &'static str {
                match self {
                    $( Op::$name => $text, )*
                }
            }
        }
    };
}

opcodes! { $
    /// Does nothing.
    Nop = "nop" ();
    /// `dst = src`.
    Mov = "mov" (Reg, Reg);
    /// `dst = imm`, sign-extended.
    Imm = "imm" (Reg, Imm);
    /// `dst = constants[index]`, the raw 64 bits.
    Const = "const" (Reg, Const);
    /// `dst = the address of byte `offset` of the frame's area`, where
    /// values that live in memory are kept (Q39.7).
    Area = "area" (Reg, Imm);
    /// `dst = ptr + offset`: an address further into what `ptr` points to.
    Offset = "offset" (Reg, Reg, Imm);
    /// `dst = memory[ptr + offset]`, as many bytes as the name says, sign-
    /// or zero-extended as a register holds them. Every address is checked
    /// to be in the frame area of this frame or one below it.
    LoadI8 = "load.i8" (Reg, Reg, Imm);
    LoadU8 = "load.u8" (Reg, Reg, Imm);
    LoadI16 = "load.i16" (Reg, Reg, Imm);
    LoadU16 = "load.u16" (Reg, Reg, Imm);
    LoadI32 = "load.i32" (Reg, Reg, Imm);
    LoadU32 = "load.u32" (Reg, Reg, Imm);
    Load64 = "load.64" (Reg, Reg, Imm);
    /// `memory[ptr + offset] = src`, its low bytes as the name says.
    Store8 = "store.8" (Reg, Imm, Reg);
    Store16 = "store.16" (Reg, Imm, Reg);
    Store32 = "store.32" (Reg, Imm, Reg);
    Store64 = "store.64" (Reg, Imm, Reg);
    /// `memory[dst..dst + size] = memory[src..src + size]`; the two may
    /// overlap.
    Copy = "copy" (Reg, Reg, Imm);
    /// Repeats the first `size` bytes at `ptr` until `count` copies of
    /// them lie in a row: `[x; count]` once `x` is written.
    Splat = "splat" (Reg, Imm, Imm);
    /// `dst = ptr + index * stride`: the address of an array's element,
    /// trapping when `index` is not below `len`.
    Index = "index" (Reg, Reg, Reg, Imm, Imm);
    /// `dst = ptr + index * stride`, as `index` but with the length in a
    /// register: a slice's element.
    IndexLen = "index.len" (Reg, Reg, Reg, Reg, Imm);
    /// Traps unless `start <= end <= len`: a range of a slice, checked.
    Bounds = "bounds" (Reg, Reg, Reg);
    /// `dst = ptr + index * stride`, unchecked: where a range of a slice
    /// starts, once `bounds` has checked it.
    Advance = "advance" (Reg, Reg, Reg, Imm);
    /// Traps unless `index` is `len` or the byte at `ptr + index` starts
    /// a character: where `&utf8` text is cut, once `bounds` has checked
    /// it.
    Boundary = "boundary" (Reg, Reg, Reg);

    /// Signed and unsigned arithmetic, trapping on overflow (Q17.3) and on
    /// a zero divisor.
    AddI8 = "add.i8" (Reg, Reg, Reg);
    AddI16 = "add.i16" (Reg, Reg, Reg);
    AddI32 = "add.i32" (Reg, Reg, Reg);
    AddI64 = "add.i64" (Reg, Reg, Reg);
    AddU8 = "add.u8" (Reg, Reg, Reg);
    AddU16 = "add.u16" (Reg, Reg, Reg);
    AddU32 = "add.u32" (Reg, Reg, Reg);
    AddU64 = "add.u64" (Reg, Reg, Reg);
    SubI8 = "sub.i8" (Reg, Reg, Reg);
    SubI16 = "sub.i16" (Reg, Reg, Reg);
    SubI32 = "sub.i32" (Reg, Reg, Reg);
    SubI64 = "sub.i64" (Reg, Reg, Reg);
    SubU8 = "sub.u8" (Reg, Reg, Reg);
    SubU16 = "sub.u16" (Reg, Reg, Reg);
    SubU32 = "sub.u32" (Reg, Reg, Reg);
    SubU64 = "sub.u64" (Reg, Reg, Reg);
    MulI8 = "mul.i8" (Reg, Reg, Reg);
    MulI16 = "mul.i16" (Reg, Reg, Reg);
    MulI32 = "mul.i32" (Reg, Reg, Reg);
    MulI64 = "mul.i64" (Reg, Reg, Reg);
    MulU8 = "mul.u8" (Reg, Reg, Reg);
    MulU16 = "mul.u16" (Reg, Reg, Reg);
    MulU32 = "mul.u32" (Reg, Reg, Reg);
    MulU64 = "mul.u64" (Reg, Reg, Reg);
    DivI8 = "div.i8" (Reg, Reg, Reg);
    DivI16 = "div.i16" (Reg, Reg, Reg);
    DivI32 = "div.i32" (Reg, Reg, Reg);
    DivI64 = "div.i64" (Reg, Reg, Reg);
    DivU8 = "div.u8" (Reg, Reg, Reg);
    DivU16 = "div.u16" (Reg, Reg, Reg);
    DivU32 = "div.u32" (Reg, Reg, Reg);
    DivU64 = "div.u64" (Reg, Reg, Reg);
    RemI8 = "rem.i8" (Reg, Reg, Reg);
    RemI16 = "rem.i16" (Reg, Reg, Reg);
    RemI32 = "rem.i32" (Reg, Reg, Reg);
    RemI64 = "rem.i64" (Reg, Reg, Reg);
    RemU8 = "rem.u8" (Reg, Reg, Reg);
    RemU16 = "rem.u16" (Reg, Reg, Reg);
    RemU32 = "rem.u32" (Reg, Reg, Reg);
    RemU64 = "rem.u64" (Reg, Reg, Reg);
    /// `dst = -src`, trapping on overflow.
    NegI8 = "neg.i8" (Reg, Reg);
    NegI16 = "neg.i16" (Reg, Reg);
    NegI32 = "neg.i32" (Reg, Reg);
    NegI64 = "neg.i64" (Reg, Reg);

    /// Bitwise operations on the 64 bits; for `bool`, the logical ones.
    And = "and" (Reg, Reg, Reg);
    Or = "or" (Reg, Reg, Reg);
    Xor = "xor" (Reg, Reg, Reg);
    /// `dst = !src` for a signed integer: sign-extended stays sign-extended.
    NotS = "not.s" (Reg, Reg);
    /// `dst = !src` for an unsigned integer, kept within its width.
    NotU8 = "not.u8" (Reg, Reg);
    NotU16 = "not.u16" (Reg, Reg);
    NotU32 = "not.u32" (Reg, Reg);
    NotU64 = "not.u64" (Reg, Reg);
    /// `dst = !src` for a `bool`.
    NotBool = "not.bool" (Reg, Reg);
    /// Shifts, trapping when the amount is not below the width.
    ShlI8 = "shl.i8" (Reg, Reg, Reg);
    ShlI16 = "shl.i16" (Reg, Reg, Reg);
    ShlI32 = "shl.i32" (Reg, Reg, Reg);
    ShlI64 = "shl.i64" (Reg, Reg, Reg);
    ShlU8 = "shl.u8" (Reg, Reg, Reg);
    ShlU16 = "shl.u16" (Reg, Reg, Reg);
    ShlU32 = "shl.u32" (Reg, Reg, Reg);
    ShlU64 = "shl.u64" (Reg, Reg, Reg);
    ShrI8 = "shr.i8" (Reg, Reg, Reg);
    ShrI16 = "shr.i16" (Reg, Reg, Reg);
    ShrI32 = "shr.i32" (Reg, Reg, Reg);
    ShrI64 = "shr.i64" (Reg, Reg, Reg);
    ShrU8 = "shr.u8" (Reg, Reg, Reg);
    ShrU16 = "shr.u16" (Reg, Reg, Reg);
    ShrU32 = "shr.u32" (Reg, Reg, Reg);
    ShrU64 = "shr.u64" (Reg, Reg, Reg);

    /// Comparisons, giving a `bool`. Equality of integers, `bool` and
    /// `char` compares the 64 bits; `>` and `>=` swap their operands.
    Eq = "eq" (Reg, Reg, Reg);
    Ne = "ne" (Reg, Reg, Reg);
    LtS = "lt.s" (Reg, Reg, Reg);
    LeS = "le.s" (Reg, Reg, Reg);
    LtU = "lt.u" (Reg, Reg, Reg);
    LeU = "le.u" (Reg, Reg, Reg);
    EqF32 = "eq.f32" (Reg, Reg, Reg);
    NeF32 = "ne.f32" (Reg, Reg, Reg);
    LtF32 = "lt.f32" (Reg, Reg, Reg);
    LeF32 = "le.f32" (Reg, Reg, Reg);
    EqF64 = "eq.f64" (Reg, Reg, Reg);
    NeF64 = "ne.f64" (Reg, Reg, Reg);
    LtF64 = "lt.f64" (Reg, Reg, Reg);
    LeF64 = "le.f64" (Reg, Reg, Reg);

    /// Floating-point arithmetic, IEEE 754.
    AddF32 = "add.f32" (Reg, Reg, Reg);
    SubF32 = "sub.f32" (Reg, Reg, Reg);
    MulF32 = "mul.f32" (Reg, Reg, Reg);
    DivF32 = "div.f32" (Reg, Reg, Reg);
    RemF32 = "rem.f32" (Reg, Reg, Reg);
    NegF32 = "neg.f32" (Reg, Reg);
    AddF64 = "add.f64" (Reg, Reg, Reg);
    SubF64 = "sub.f64" (Reg, Reg, Reg);
    MulF64 = "mul.f64" (Reg, Reg, Reg);
    DivF64 = "div.f64" (Reg, Reg, Reg);
    RemF64 = "rem.f64" (Reg, Reg, Reg);
    NegF64 = "neg.f64" (Reg, Reg);

    /// `x as T` to a narrower integer: cut to the width and kept
    /// sign- or zero-extended. A 64-bit target needs only `mov`.
    WrapI8 = "wrap.i8" (Reg, Reg);
    WrapI16 = "wrap.i16" (Reg, Reg);
    WrapI32 = "wrap.i32" (Reg, Reg);
    WrapU8 = "wrap.u8" (Reg, Reg);
    WrapU16 = "wrap.u16" (Reg, Reg);
    WrapU32 = "wrap.u32" (Reg, Reg);
    /// An integer as a float, from a signed or an unsigned one.
    SToF32 = "s.to.f32" (Reg, Reg);
    UToF32 = "u.to.f32" (Reg, Reg);
    SToF64 = "s.to.f64" (Reg, Reg);
    UToF64 = "u.to.f64" (Reg, Reg);
    /// Between the two float widths.
    F32ToF64 = "f32.to.f64" (Reg, Reg);
    F64ToF32 = "f64.to.f32" (Reg, Reg);
    /// An `f64` as an integer, saturating as Rust's `as` does, `NaN` as 0.
    F64ToI8 = "f64.to.i8" (Reg, Reg);
    F64ToI16 = "f64.to.i16" (Reg, Reg);
    F64ToI32 = "f64.to.i32" (Reg, Reg);
    F64ToI64 = "f64.to.i64" (Reg, Reg);
    F64ToU8 = "f64.to.u8" (Reg, Reg);
    F64ToU16 = "f64.to.u16" (Reg, Reg);
    F64ToU32 = "f64.to.u32" (Reg, Reg);
    F64ToU64 = "f64.to.u64" (Reg, Reg);

    /// Jumps forward, or backward without counting a loop.
    Br = "br" (Target);
    /// A loop's back edge: jumps back, and charges the loop's length to
    /// the function's budget, whose slow path is also the safepoint poll
    /// and the stack check (Q39.9).
    BrLoop = "br.loop" (Target);
    /// Jumps if the `bool` is true.
    BrTrue = "br.true" (Reg, Target);
    /// Jumps to the case whose value the register holds, or to the table's
    /// `otherwise`.
    BrCase = "br.case" (Reg, Table);
    /// Calls a function whose frame starts at the register given: its
    /// results land there, followed by its parameters.
    BrCall = "br.call" (Func, Reg);
    /// Returns to the caller; the results are in the first registers.
    BrRet = "br.ret" ();
    /// Stops with what the operand says went wrong.
    Trap = "trap" (Trap);
}

/// The byte before an instruction whose operands are 16 bits each.
pub const WIDE16: u8 = 0xFE;
/// The byte before an instruction whose operands are 32 bits each.
pub const WIDE32: u8 = 0xFF;
/// The byte before an opcode beyond the first 253, which takes a second
/// byte; none are defined yet (Q39.3).
pub const EXTENDED: u8 = 0xFD;

impl Op {
    /// The opcode a byte encodes, if any.
    pub fn from_byte(byte: u8) -> Option<Op> {
        Op::ALL.get(usize::from(byte)).copied()
    }

    /// True if the instruction never goes on to the next one.
    pub fn ends_block(self) -> bool {
        matches!(
            self,
            Op::Br | Op::BrLoop | Op::BrCase | Op::BrRet | Op::Trap
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opcodes_fit_below_the_prefixes() {
        assert!(Op::ALL.len() < usize::from(EXTENDED));
        for (index, op) in Op::ALL.iter().enumerate() {
            assert_eq!(*op as usize, index);
            assert_eq!(Op::from_byte(*op as u8), Some(*op));
            assert!(op.operands().len() <= crate::decode::MAX_OPERANDS, "{op:?}");
        }
    }
}
