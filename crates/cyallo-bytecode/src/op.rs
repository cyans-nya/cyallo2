//! The instruction set: every opcode, its operands and its name.
//!
//! Instructions are typed and take three operands where they compute
//! (Q39.2): `math.add.i64 r3, r1, r2` writes `r1 + r2` to `r3`. Registers hold
//! scalars of at most 8 bytes (Q39.7). A signed integer is kept
//! sign-extended to 64 bits and an unsigned one zero-extended, so equality,
//! the bitwise operations and 64-bit moves need no type, and only
//! arithmetic that can overflow, shifts, ordering and conversions do.
//!
//! Every name is `domain.action`, then a variant when there is one: what
//! kind of thing it does, what it does, and to which type (Q39.15).
//! `addr` works out an address and touches no memory, `mem` reads and
//! writes bytes, `math` and `bits` compute, `cmp` compares, `conv`
//! changes type, `trap` traps unless something holds, `move` puts a
//! value in a register, `heap` allocates and frees, `gc` allocates what
//! the collector frees, and `rc` and `int`
//! count the owners of a value on the heap. Every instruction that moves
//! the program counter anywhere but to the next instruction is in `br`,
//! except `trap`, which stops and has no domain. There is no `nop`: bytecode is never patched
//! in place (Q39.4), so nothing needs filling.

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
    /// An index into the module's intrinsics, the routines the VM itself
    /// provides (Q43.2).
    Intrinsic,
    /// An index into the module's runtime routines, which the host
    /// provides (Q43.2).
    Runtime,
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
        /// encoding order: `callback! { MoveReg MoveImm .. }`. The interpreter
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
    /// `dst = src`.
    MoveReg = "move.reg" (Reg, Reg);
    /// `dst = imm`, sign-extended.
    MoveImm = "move.imm" (Reg, Imm);
    /// `dst = constants[index]`, the raw 64 bits.
    MoveConst = "move.const" (Reg, Const);
    /// `dst = the address of byte `offset` of the frame's area`, where
    /// values that live in memory are kept (Q39.7).
    AddrFrame = "addr.frame" (Reg, Imm);
    /// `dst = the address of byte `offset` of the module's read-only data`,
    /// where text literals are kept (Q43.14).
    AddrData = "addr.data" (Reg, Imm);
    /// `dst = ptr + offset`: an address further into what `ptr` points to.
    AddrOffset = "addr.offset" (Reg, Reg, Imm);
    /// `dst = memory[ptr + offset]`, as many bytes as the name says, sign-
    /// or zero-extended as a register holds them. An address in the task's
    /// frame block is checked to be in the area of this frame or one below
    /// it; any other only in a debug build (Q43.14).
    MemLoadI8 = "mem.load.i8" (Reg, Reg, Imm);
    MemLoadU8 = "mem.load.u8" (Reg, Reg, Imm);
    MemLoadI16 = "mem.load.i16" (Reg, Reg, Imm);
    MemLoadU16 = "mem.load.u16" (Reg, Reg, Imm);
    MemLoadI32 = "mem.load.i32" (Reg, Reg, Imm);
    MemLoadU32 = "mem.load.u32" (Reg, Reg, Imm);
    MemLoadI64 = "mem.load.i64" (Reg, Reg, Imm);
    /// `memory[ptr + offset] = src`, its low bytes as the name says.
    MemStoreI8 = "mem.store.i8" (Reg, Imm, Reg);
    MemStoreI16 = "mem.store.i16" (Reg, Imm, Reg);
    MemStoreI32 = "mem.store.i32" (Reg, Imm, Reg);
    MemStoreI64 = "mem.store.i64" (Reg, Imm, Reg);
    /// `memory[dst..dst + size] = memory[src..src + size]`; the two may
    /// overlap.
    MemCopy = "mem.copy" (Reg, Reg, Imm);
    /// `memory[dst..dst + len] = memory[src..src + len]`, as `mem.copy`
    /// with the length in a register.
    MemCopyN = "mem.copy.n" (Reg, Reg, Reg);
    /// `dst = the `len` bytes at `a` equal those at `b``.
    MemEq = "mem.eq" (Reg, Reg, Reg, Reg);
    /// Repeats the first `size` bytes at `ptr` until `count` copies of
    /// them lie in a row: `[x; count]` once `x` is written.
    MemFill = "mem.fill" (Reg, Imm, Imm);
    /// `dst = the address of `size` new bytes on the task's heap`, all
    /// zero and aligned as a frame area is (Q44.7).
    HeapAlloc = "heap.alloc" (Reg, Imm);
    /// Frees the heap block `ptr` points to the start of; a pointer to
    /// anything else traps.
    HeapFree = "heap.free" (Reg);
    /// `dst = the address of a block of `size` bytes holding what the block
    /// `ptr` holds, as much of it as fits`, the rest zero; that block is
    /// freed. A `ptr` of zero is no block: then it allocates (Q43.16).
    HeapResize = "heap.resize" (Reg, Reg, Reg);
    /// `dst = the address of the payload of a new `gc` object` of the
    /// module's `gc` type `type`, all zero, its header written (Q60.2).
    /// It may collect first, so it is a stack-map site as a call is: the
    /// running frame's registers and area hold what their maps say.
    GcAlloc = "gc.alloc" (Reg, Imm);
    /// `dst = the address of the first item of a new run of `count` items`
    /// of the module's `gc` type `type`, holding what the run `ptr` held,
    /// as many items as fit, the rest zero; that run is freed. A `ptr` of
    /// zero is no run: then it only allocates. It may collect first, as
    /// `gc.alloc` may (Q60.9).
    GcResize = "gc.resize" (Reg, Reg, Imm, Reg);
    /// Frees the `gc` block whose payload starts at `ptr`, once what it
    /// owned is dropped: a `Vec`'s, a `Box`'s or an `rc` value's, whose one
    /// owner is gone.
    GcFree = "gc.free" (Reg);
    /// The write barrier (Q60.7), before a write to memory of a value of
    /// the module's `gc` type `type` and again after it, `ptr` being
    /// where the value is: while the collector is marking, what each
    /// strong pointer in it points to is marked, what the write removes
    /// and then what it adds. Otherwise it does nothing.
    GcBarrier = "gc.barrier" (Reg, Imm);
    /// Registers the `gc` object `ptr` points to as a root, once more:
    /// `pinned gc` (Q60.6). Its pointer may then be kept anywhere.
    GcPin = "gc.pin" (Reg);
    /// Takes back one registration `gc.pin` made of the object `ptr`
    /// points to: dropping a `pinned gc`.
    GcUnpin = "gc.unpin" (Reg);
    /// `dst = the index of a new slot of the root table` holding the `gc`
    /// pointer `ptr`: `indirect gc` (Q60.6).
    GcRootNew = "gc.root.new" (Reg, Reg);
    /// `dst = the `gc` pointer root table slot `index` holds`.
    GcRootGet = "gc.root.get" (Reg, Reg);
    /// Frees root table slot `index`: dropping an `indirect gc`.
    GcRootFree = "gc.root.free" (Reg);
    /// Counts one more owner of the `rc` value `ptr` points to: its strong
    /// count is the word 16 bytes before it (Q44.7).
    RcRetain = "rc.retain" (Reg);
    /// Counts one owner fewer of the `rc` value `ptr` points to; `dst` is
    /// true if none is left, when its value is dropped and its block freed.
    RcRelease = "rc.release" (Reg, Reg);
    /// As `rc.retain`, for an `Int`: nothing for a small one, which is odd.
    IntRetain = "int.retain" (Reg);
    /// As `rc.release` for an `Int`, freeing a big one's block once no
    /// owner is left; nothing for a small one.
    IntRelease = "int.release" (Reg);
    /// `dst = ptr + index * stride`: the address of an array's element,
    /// trapping when `index` is not below `len`.
    AddrElemN = "addr.elem.n" (Reg, Reg, Reg, Imm, Imm);
    /// `dst = ptr + index * stride`, as `addr.elem.n` but with the length in a
    /// register: a slice's element.
    AddrElem = "addr.elem" (Reg, Reg, Reg, Reg, Imm);
    /// Traps unless `start <= end <= len`: a range of a slice, checked.
    TrapRange = "trap.range" (Reg, Reg, Reg);
    /// `dst = ptr + index * stride`, unchecked: where a range of a slice
    /// starts, once `trap.range` has checked it.
    AddrStep = "addr.step" (Reg, Reg, Reg, Imm);
    /// Traps unless `index` is `len` or the byte at `ptr + index` starts
    /// a character: where `&utf8` text is cut, once `trap.range` has checked
    /// it.
    TrapChar = "trap.char" (Reg, Reg, Reg);

    /// Signed and unsigned arithmetic, trapping on overflow (Q17.3) and on
    /// a zero divisor.
    MathAddI8 = "math.add.i8" (Reg, Reg, Reg);
    MathAddI16 = "math.add.i16" (Reg, Reg, Reg);
    MathAddI32 = "math.add.i32" (Reg, Reg, Reg);
    MathAddI64 = "math.add.i64" (Reg, Reg, Reg);
    MathAddU8 = "math.add.u8" (Reg, Reg, Reg);
    MathAddU16 = "math.add.u16" (Reg, Reg, Reg);
    MathAddU32 = "math.add.u32" (Reg, Reg, Reg);
    MathAddU64 = "math.add.u64" (Reg, Reg, Reg);
    MathSubI8 = "math.sub.i8" (Reg, Reg, Reg);
    MathSubI16 = "math.sub.i16" (Reg, Reg, Reg);
    MathSubI32 = "math.sub.i32" (Reg, Reg, Reg);
    MathSubI64 = "math.sub.i64" (Reg, Reg, Reg);
    MathSubU8 = "math.sub.u8" (Reg, Reg, Reg);
    MathSubU16 = "math.sub.u16" (Reg, Reg, Reg);
    MathSubU32 = "math.sub.u32" (Reg, Reg, Reg);
    MathSubU64 = "math.sub.u64" (Reg, Reg, Reg);
    MathMulI8 = "math.mul.i8" (Reg, Reg, Reg);
    MathMulI16 = "math.mul.i16" (Reg, Reg, Reg);
    MathMulI32 = "math.mul.i32" (Reg, Reg, Reg);
    MathMulI64 = "math.mul.i64" (Reg, Reg, Reg);
    MathMulU8 = "math.mul.u8" (Reg, Reg, Reg);
    MathMulU16 = "math.mul.u16" (Reg, Reg, Reg);
    MathMulU32 = "math.mul.u32" (Reg, Reg, Reg);
    MathMulU64 = "math.mul.u64" (Reg, Reg, Reg);
    MathDivI8 = "math.div.i8" (Reg, Reg, Reg);
    MathDivI16 = "math.div.i16" (Reg, Reg, Reg);
    MathDivI32 = "math.div.i32" (Reg, Reg, Reg);
    MathDivI64 = "math.div.i64" (Reg, Reg, Reg);
    MathDivU8 = "math.div.u8" (Reg, Reg, Reg);
    MathDivU16 = "math.div.u16" (Reg, Reg, Reg);
    MathDivU32 = "math.div.u32" (Reg, Reg, Reg);
    MathDivU64 = "math.div.u64" (Reg, Reg, Reg);
    MathRemI8 = "math.rem.i8" (Reg, Reg, Reg);
    MathRemI16 = "math.rem.i16" (Reg, Reg, Reg);
    MathRemI32 = "math.rem.i32" (Reg, Reg, Reg);
    MathRemI64 = "math.rem.i64" (Reg, Reg, Reg);
    MathRemU8 = "math.rem.u8" (Reg, Reg, Reg);
    MathRemU16 = "math.rem.u16" (Reg, Reg, Reg);
    MathRemU32 = "math.rem.u32" (Reg, Reg, Reg);
    MathRemU64 = "math.rem.u64" (Reg, Reg, Reg);
    /// `dst = -src`, trapping on overflow.
    MathNegI8 = "math.neg.i8" (Reg, Reg);
    MathNegI16 = "math.neg.i16" (Reg, Reg);
    MathNegI32 = "math.neg.i32" (Reg, Reg);
    MathNegI64 = "math.neg.i64" (Reg, Reg);
    /// The low 64 bits of the result, never trapping: arithmetic whose
    /// result a check after it finds or that can't overflow (Q61.5). One
    /// that fits an integer type is as a register holds that type.
    MathWrapAdd = "math.wrap.add" (Reg, Reg, Reg);
    MathWrapSub = "math.wrap.sub" (Reg, Reg, Reg);
    MathWrapMul = "math.wrap.mul" (Reg, Reg, Reg);
    /// Traps as an overflow unless `low <= src <= high`, all three as a
    /// register holds the integer type they are of: what follows
    /// arithmetic on a ranged integer (Q61.5).
    TrapOutside = "trap.outside" (Reg, Const, Const);

    /// Bitwise operations on the 64 bits; for `bool`, the logical ones.
    BitsAnd = "bits.and" (Reg, Reg, Reg);
    BitsOr = "bits.or" (Reg, Reg, Reg);
    BitsXor = "bits.xor" (Reg, Reg, Reg);
    /// `dst = !src` for a signed integer: sign-extended stays sign-extended.
    BitsNotI64 = "bits.not.i64" (Reg, Reg);
    /// `dst = !src` for an unsigned integer, kept within its width.
    BitsNotU8 = "bits.not.u8" (Reg, Reg);
    BitsNotU16 = "bits.not.u16" (Reg, Reg);
    BitsNotU32 = "bits.not.u32" (Reg, Reg);
    BitsNotU64 = "bits.not.u64" (Reg, Reg);
    /// `dst = !src` for a `bool`.
    BitsNotBool = "bits.not.bool" (Reg, Reg);
    /// Shifts, trapping when the amount is not below the width.
    BitsShlI8 = "bits.shl.i8" (Reg, Reg, Reg);
    BitsShlI16 = "bits.shl.i16" (Reg, Reg, Reg);
    BitsShlI32 = "bits.shl.i32" (Reg, Reg, Reg);
    BitsShlI64 = "bits.shl.i64" (Reg, Reg, Reg);
    BitsShlU8 = "bits.shl.u8" (Reg, Reg, Reg);
    BitsShlU16 = "bits.shl.u16" (Reg, Reg, Reg);
    BitsShlU32 = "bits.shl.u32" (Reg, Reg, Reg);
    BitsShlU64 = "bits.shl.u64" (Reg, Reg, Reg);
    BitsShrI8 = "bits.shr.i8" (Reg, Reg, Reg);
    BitsShrI16 = "bits.shr.i16" (Reg, Reg, Reg);
    BitsShrI32 = "bits.shr.i32" (Reg, Reg, Reg);
    BitsShrI64 = "bits.shr.i64" (Reg, Reg, Reg);
    BitsShrU8 = "bits.shr.u8" (Reg, Reg, Reg);
    BitsShrU16 = "bits.shr.u16" (Reg, Reg, Reg);
    BitsShrU32 = "bits.shr.u32" (Reg, Reg, Reg);
    BitsShrU64 = "bits.shr.u64" (Reg, Reg, Reg);

    /// Comparisons, giving a `bool`. Equality of integers, `bool` and
    /// `char` compares the 64 bits; `>` and `>=` swap their operands.
    CmpEq = "cmp.eq" (Reg, Reg, Reg);
    CmpNe = "cmp.ne" (Reg, Reg, Reg);
    CmpLtI64 = "cmp.lt.i64" (Reg, Reg, Reg);
    CmpLeI64 = "cmp.le.i64" (Reg, Reg, Reg);
    CmpLtU64 = "cmp.lt.u64" (Reg, Reg, Reg);
    CmpLeU64 = "cmp.le.u64" (Reg, Reg, Reg);
    CmpEqF32 = "cmp.eq.f32" (Reg, Reg, Reg);
    CmpNeF32 = "cmp.ne.f32" (Reg, Reg, Reg);
    CmpLtF32 = "cmp.lt.f32" (Reg, Reg, Reg);
    CmpLeF32 = "cmp.le.f32" (Reg, Reg, Reg);
    CmpEqF64 = "cmp.eq.f64" (Reg, Reg, Reg);
    CmpNeF64 = "cmp.ne.f64" (Reg, Reg, Reg);
    CmpLtF64 = "cmp.lt.f64" (Reg, Reg, Reg);
    CmpLeF64 = "cmp.le.f64" (Reg, Reg, Reg);

    /// Floating-point arithmetic, IEEE 754.
    MathAddF32 = "math.add.f32" (Reg, Reg, Reg);
    MathSubF32 = "math.sub.f32" (Reg, Reg, Reg);
    MathMulF32 = "math.mul.f32" (Reg, Reg, Reg);
    MathDivF32 = "math.div.f32" (Reg, Reg, Reg);
    MathRemF32 = "math.rem.f32" (Reg, Reg, Reg);
    MathNegF32 = "math.neg.f32" (Reg, Reg);
    MathAddF64 = "math.add.f64" (Reg, Reg, Reg);
    MathSubF64 = "math.sub.f64" (Reg, Reg, Reg);
    MathMulF64 = "math.mul.f64" (Reg, Reg, Reg);
    MathDivF64 = "math.div.f64" (Reg, Reg, Reg);
    MathRemF64 = "math.rem.f64" (Reg, Reg, Reg);
    MathNegF64 = "math.neg.f64" (Reg, Reg);

    /// `x as T` to a narrower integer: cut to the width and kept
    /// sign- or zero-extended. A 64-bit target needs only `move.reg`.
    ConvWrapI8 = "conv.wrap.i8" (Reg, Reg);
    ConvWrapI16 = "conv.wrap.i16" (Reg, Reg);
    ConvWrapI32 = "conv.wrap.i32" (Reg, Reg);
    ConvWrapU8 = "conv.wrap.u8" (Reg, Reg);
    ConvWrapU16 = "conv.wrap.u16" (Reg, Reg);
    ConvWrapU32 = "conv.wrap.u32" (Reg, Reg);
    /// An integer as a float, from a signed or an unsigned one.
    ConvI64F32 = "conv.i64.f32" (Reg, Reg);
    ConvU64F32 = "conv.u64.f32" (Reg, Reg);
    ConvI64F64 = "conv.i64.f64" (Reg, Reg);
    ConvU64F64 = "conv.u64.f64" (Reg, Reg);
    /// Between the two float widths.
    ConvF32F64 = "conv.f32.f64" (Reg, Reg);
    ConvF64F32 = "conv.f64.f32" (Reg, Reg);
    /// An `f64` as an integer, saturating as Rust's `as` does, `NaN` as 0.
    ConvF64I8 = "conv.f64.i8" (Reg, Reg);
    ConvF64I16 = "conv.f64.i16" (Reg, Reg);
    ConvF64I32 = "conv.f64.i32" (Reg, Reg);
    ConvF64I64 = "conv.f64.i64" (Reg, Reg);
    ConvF64U8 = "conv.f64.u8" (Reg, Reg);
    ConvF64U16 = "conv.f64.u16" (Reg, Reg);
    ConvF64U32 = "conv.f64.u32" (Reg, Reg);
    ConvF64U64 = "conv.f64.u64" (Reg, Reg);

    /// Jumps forward, or backward without counting a loop.
    Br = "br" (Target);
    /// A loop's back edge: jumps back, and charges the loop's length to
    /// the function's budget, whose slow path is also the safepoint poll
    /// and the stack check (Q39.9).
    BrLoop = "br.loop" (Target);
    /// Jumps if the `bool` is true.
    BrIf = "br.if" (Reg, Target);
    /// Jumps to the case whose value the register holds, or to the table's
    /// `otherwise`.
    BrCase = "br.case" (Reg, Table);
    /// Calls a function whose frame starts at the register given: its
    /// results land there, followed by its parameters.
    BrCall = "br.call" (Func, Reg);
    /// Calls the function at `slot` of the vtable whose index `vtable`
    /// holds, a method of a trait object, with its frame at `window`, as
    /// `br.call` does. `width` is how many registers its results and
    /// parameters take, which the callee must have; a bad index, slot or
    /// width traps.
    BrCallDyn = "br.call.dyn" (Reg, Imm, Reg, Imm);
    /// Returns to the caller; the results are in the first registers.
    BrRet = "br.ret" ();
    /// Runs intrinsic `k`, a routine the VM itself provides, on this
    /// frame's parameters, leaving its results in the frame's result
    /// registers; then goes on. A `#[cyallo::runtime]` routine of `core` is a
    /// function of just this and `br.ret` (Q43.2).
    BrCallIntr = "br.call.intr" (Intrinsic);
    /// Runs runtime routine `k`, which the host provides, as
    /// `br.call.intr` runs an intrinsic. A `#[cyallo::runtime]` routine of a
    /// built-in component other than `core`, such as `debug::write`, is a
    /// function of just this and `br.ret` (Q43.2).
    BrCallRt = "br.call.rt" (Runtime);
    /// Stops with what the operand says went wrong.
    Trap = "trap" (Trap);

    /// Shadow mode only, a no-op to the plain interpreter: register `ptr`
    /// now holds a new reference to the `size` bytes it points to, in the
    /// [`BorrowMode`] given. Its tag derives from the one `ptr` held.
    ShadowBorrow = "shadow.borrow" (Reg, Imm, Imm);
    /// As `shadow.borrow`, for a slice: `len` is a register, the items are
    /// `stride` bytes each.
    ShadowBorrowN = "shadow.borrow.n" (Reg, Reg, Imm, Imm);
    /// The `size` bytes at `ptr + offset` were moved out of.
    ShadowMove = "shadow.move" (Reg, Imm, Imm);
    /// The `count` registers from `first` were moved out of.
    ShadowMoveReg = "shadow.move.reg" (Reg, Imm);
    /// The storage of the `size` bytes at `ptr + offset` ended.
    ShadowDead = "shadow.dead" (Reg, Imm, Imm);
    /// The storage of the `count` registers from `first` ended.
    ShadowDeadReg = "shadow.dead.reg" (Reg, Imm);
    /// The register holds a copy of part of an enum's payload, read only
    /// to tell which variant the value is (Q61.7): no use of a payload
    /// that was moved out of.
    ShadowTag = "shadow.tag" (Reg);
}

/// How a `shadow.borrow` borrows. The immediate operand says which.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BorrowMode {
    /// `&`.
    Shared,
    /// `&mut`.
    Mutable,
    /// A two-phase `&mut`: shared until its first write (B2.6).
    TwoPhase,
}

impl BorrowMode {
    /// The operand that says it.
    pub fn value(self) -> i64 {
        self as i64
    }

    /// The mode an operand says, if it says one.
    pub fn from_value(value: i64) -> Option<Self> {
        [Self::Shared, Self::Mutable, Self::TwoPhase]
            .into_iter()
            .find(|mode| mode.value() == value)
    }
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
