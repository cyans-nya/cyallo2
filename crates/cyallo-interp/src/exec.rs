//! The handlers: what each instruction does.
//!
//! [`exec`] holds every instruction's body once. Each dispatch backend
//! ([`crate::dispatch`]) calls it with the opcode it decoded, and it is
//! inlined there: into one `match` per operand width in the loop backend,
//! and into one function per opcode and width in the table backends, where
//! the opcode is a constant and only its arm is left (Q39.3, Q39.6).
//! Unoptimized builds call it instead (see `build.rs`).
//!
//! A handler takes the run's state and the two values that change on every
//! instruction, the code pointer past the opcode and the frame pointer, and
//! says where to go next. Bytecode was verified when the VM was made, so
//! operands and registers are read without bounds checks unless the
//! `checked` feature asks for them (Q39.11).

use cyallo_bytecode::{Op, TrapCode};

use crate::Trap;
use crate::cx::{Cx, Fp, Ip, Step};
use crate::int::IntReg;
use crate::intrinsic::MAX_REGISTERS;
use cyallo_bytecode::encode::Width;
use cyallo_bytecode::op::{WIDE16, WIDE32};

/// The byte `at` bytes past `ip`.
#[cfg(not(feature = "checked"))]
#[inline(always)]
pub(crate) fn byte(_: &Cx<'_>, ip: Ip, at: usize) -> u8 {
    // SAFETY: the verifier decoded every instruction of the running
    // function, and the dispatch only reads an instruction's own bytes or
    // the first byte of the next one, so every read is inside the code.
    unsafe { *ip.add(at) }
}

/// The byte `at` bytes past `ip`, checked to be in the running function.
#[cfg(feature = "checked")]
pub(crate) fn byte(cx: &Cx<'_>, ip: Ip, at: usize) -> u8 {
    let code = &cx.function.code;
    code[ip.addr().wrapping_sub(code.as_ptr().addr()) + at]
}

/// The opcode a verified byte encodes.
#[inline(always)]
pub(crate) fn opcode(byte: u8) -> Op {
    #[cfg(feature = "checked")]
    {
        Op::from_byte(byte).unwrap_or(Op::Trap)
    }
    #[cfg(not(feature = "checked"))]
    {
        debug_assert!(Op::from_byte(byte).is_some());
        // SAFETY: `Op` is `repr(u8)` with variants numbered from 0 in
        // order, and the verifier accepted this byte as an opcode, so it
        // is below `Op::ALL.len()` and names a variant.
        unsafe { std::mem::transmute::<u8, Op>(byte) }
    }
}

/// Operand `slot` past `ip`, unsigned, `W` bytes wide.
#[inline(always)]
fn unsigned<const W: usize>(cx: &Cx<'_>, ip: Ip, slot: usize) -> usize {
    let at = slot * W;
    let b = |i| byte(cx, ip, at + i);
    match W {
        1 => usize::from(b(0)),
        2 => usize::from(u16::from_le_bytes([b(0), b(1)])),
        _ => u32::from_le_bytes([b(0), b(1), b(2), b(3)]) as usize,
    }
}

/// Operand `slot` past `ip`, sign-extended, `W` bytes wide.
#[inline(always)]
fn signed<const W: usize>(cx: &Cx<'_>, ip: Ip, slot: usize) -> i64 {
    let at = slot * W;
    let b = |i| byte(cx, ip, at + i);
    match W {
        1 => i64::from(b(0) as i8),
        2 => i64::from(i16::from_le_bytes([b(0), b(1)])),
        _ => i64::from(i32::from_le_bytes([b(0), b(1), b(2), b(3)])),
    }
}

/// Register `r` of the frame.
#[cfg(not(feature = "checked"))]
#[inline(always)]
fn get(_: &Cx<'_>, fp: Fp, r: usize) -> u64 {
    // SAFETY: the verifier checked that every register operand is below
    // the function's register count, and every frame has that many
    // registers reserved from its frame pointer.
    unsafe { *fp.add(r) }
}

/// Sets register `r` of the frame.
#[cfg(not(feature = "checked"))]
#[inline(always)]
fn set(_: &Cx<'_>, fp: Fp, r: usize, value: u64) {
    // SAFETY: as for `get`.
    unsafe { *fp.add(r) = value }
}

/// Register `r` of the frame, checked to be one of the frame's.
#[cfg(feature = "checked")]
fn get(cx: &Cx<'_>, fp: Fp, r: usize) -> u64 {
    assert!(r < cx.function.registers as usize, "register r{r}");
    // SAFETY: `r` is below the frame's register count, all reserved.
    unsafe { *fp.add(r) }
}

/// Sets register `r` of the frame, checked to be one of the frame's.
#[cfg(feature = "checked")]
fn set(cx: &Cx<'_>, fp: Fp, r: usize, value: u64) {
    assert!(r < cx.function.registers as usize, "register r{r}");
    // SAFETY: as for `get`.
    unsafe { *fp.add(r) = value }
}

#[inline(always)]
fn int_bin<T: IntReg>(
    cx: &Cx<'_>,
    fp: Fp,
    (d, a, b): (usize, usize, usize),
    f: fn(T, T) -> Option<T>,
) -> Result<(), Trap> {
    let (x, y) = (T::from_reg(get(cx, fp, a)), T::from_reg(get(cx, fp, b)));
    set(cx, fp, d, f(x, y).ok_or(Trap::Overflow)?.to_reg());
    Ok(())
}

#[inline(always)]
fn int_div<T: IntReg>(
    cx: &Cx<'_>,
    fp: Fp,
    regs: (usize, usize, usize),
    f: fn(T, T) -> Option<T>,
) -> Result<(), Trap> {
    // Zero is all bits clear in every integer type's register.
    if get(cx, fp, regs.2) == 0 {
        return Err(Trap::DivideByZero);
    }
    int_bin(cx, fp, regs, f)
}

#[inline(always)]
fn int_shift<T: IntReg>(
    cx: &Cx<'_>,
    fp: Fp,
    (d, a, b): (usize, usize, usize),
    f: fn(T, u64) -> Option<T>,
) -> Result<(), Trap> {
    let value = f(T::from_reg(get(cx, fp, a)), get(cx, fp, b)).ok_or(Trap::ShiftOverflow)?;
    set(cx, fp, d, value.to_reg());
    Ok(())
}

#[inline(always)]
fn f32_of(bits: u64) -> f32 {
    f32::from_bits(bits as u32)
}

#[inline(always)]
fn f32_reg(value: f32) -> u64 {
    u64::from(value.to_bits())
}

#[inline(always)]
fn f64_of(bits: u64) -> f64 {
    f64::from_bits(bits)
}

/// Runs the instruction at `at` alone, if it is one native code leaves to
/// the interpreter and that enters no function: a `br.ret`, or an
/// instruction that isn't translated. Native code goes on after it. `None`,
/// with nothing done, for any other: running a call from here would nest a
/// run of native code in this one.
#[inline(never)]
pub(crate) fn step(cx: &mut Cx<'_>, at: Ip, fp: Fp) -> Option<Step> {
    let (width, ip) = match byte(cx, at, 0) {
        WIDE16 => (Width::Wide16, at.wrapping_add(1)),
        WIDE32 => (Width::Wide32, at.wrapping_add(1)),
        _ => (Width::Narrow, at),
    };
    let op = opcode(byte(cx, ip, 0));
    let ip = ip.wrapping_add(1);
    match op {
        Op::BrRet => return Some(cx.pop_frame()),
        Op::MemCopy
        | Op::MemFill
        | Op::HeapAlloc
        | Op::HeapFree
        | Op::HeapResize
        | Op::GcAlloc
        | Op::GcResize
        | Op::GcFree
        | Op::MemCopyN
        | Op::MemEq
        | Op::GcBarrier
        | Op::GcPin
        | Op::GcUnpin
        | Op::GcRootNew
        | Op::GcRootGet
        | Op::GcRootFree
        | Op::RcRetain
        | Op::RcRelease
        | Op::IntRetain
        | Op::IntRelease
        | Op::TrapChar
        | Op::MathRemF32
        | Op::MathRemF64
        | Op::BrCallIntr
        | Op::BrCallRt => {}
        _ => return None,
    }
    Some(match width {
        Width::Narrow => exec::<{ Width::Narrow as usize }>(op, cx, ip, fp),
        Width::Wide16 => exec::<{ Width::Wide16 as usize }>(op, cx, ip, fp),
        Width::Wide32 => exec::<{ Width::Wide32 as usize }>(op, cx, ip, fp),
    })
}

/// Runs `op`, whose operands are `W` bytes each and start at `ip`, in the
/// frame at `fp`.
#[cfg_attr(inline_handlers, inline(always))]
pub(crate) fn exec<const W: usize>(op: Op, cx: &mut Cx<'_>, ip: Ip, fp: Fp) -> Step {
    let next = ip.wrapping_add(op.operands().len() * W);
    // A jump's distance counts from the instruction's first byte, its
    // prefix if it has one.
    let start = ip.wrapping_sub(1 + usize::from(W > 1));
    macro_rules! operand {
        ($slot:expr) => {
            unsigned::<W>(cx, ip, $slot)
        };
    }
    macro_rules! trap {
        ($trap:expr) => {{
            cx.note_trap(start);
            return Step::Done(Err($trap));
        }};
    }
    macro_rules! try_trap {
        ($e:expr) => {
            if let Err(trap) = $e {
                trap!(trap);
            }
        };
    }
    macro_rules! r3 {
        () => {
            (operand!(0), operand!(1), operand!(2))
        };
    }
    macro_rules! int {
        ($t:ty, $f:ident) => {
            try_trap!(int_bin::<$t>(cx, fp, r3!(), <$t as IntReg>::$f))
        };
    }
    macro_rules! div {
        ($t:ty, $f:ident) => {
            try_trap!(int_div::<$t>(cx, fp, r3!(), <$t as IntReg>::$f))
        };
    }
    macro_rules! shift {
        ($t:ty, $f:ident) => {
            try_trap!(int_shift::<$t>(cx, fp, r3!(), <$t as IntReg>::$f))
        };
    }
    macro_rules! neg {
        ($t:ty) => {{
            let x = <$t>::from_reg(get(cx, fp, operand!(1)));
            match x.checked_neg() {
                Some(v) => set(cx, fp, operand!(0), v.to_reg()),
                None => trap!(Trap::Overflow),
            }
        }};
    }
    macro_rules! unary {
        (|$x:ident| $body:expr) => {{
            let $x = get(cx, fp, operand!(1));
            set(cx, fp, operand!(0), $body);
        }};
    }
    macro_rules! binary {
        (|$x:ident, $y:ident| $body:expr) => {{
            let (d, a, b) = r3!();
            let ($x, $y) = (get(cx, fp, a), get(cx, fp, b));
            set(cx, fp, d, $body);
        }};
    }
    macro_rules! load {
        ($n:literal, $f:expr) => {{
            let pointer = get(cx, fp, operand!(1));
            match cx.address(pointer, signed::<W>(cx, ip, 2), $n) {
                Some(at) => set(cx, fp, operand!(0), $f(cx.read::<$n>(at))),
                None => trap!(Trap::BadAddress),
            }
        }};
    }
    macro_rules! store {
        (|$x:ident| $bytes:expr) => {{
            let (pointer, $x) = (get(cx, fp, operand!(0)), get(cx, fp, operand!(2)));
            let bytes = $bytes;
            match cx.address_mut(pointer, signed::<W>(cx, ip, 1), bytes.len()) {
                Some(at) => cx.write(at, bytes),
                None => trap!(Trap::BadAddress),
            }
        }};
    }
    macro_rules! jump {
        ($distance:expr) => {
            return Step::Go(start.wrapping_offset($distance as isize), fp)
        };
    }
    match op {
        Op::MoveReg => unary!(|x| x),
        Op::MoveImm => set(cx, fp, operand!(0), signed::<W>(cx, ip, 1) as u64),
        Op::MoveConst => {
            let value = cx.function.constants[operand!(1)];
            set(cx, fp, operand!(0), value);
        }
        Op::AddrFrame => {
            let at = cx.frame_address(signed::<W>(cx, ip, 1));
            set(cx, fp, operand!(0), at);
        }
        Op::AddrData => {
            let at = cx.data_address(signed::<W>(cx, ip, 1));
            set(cx, fp, operand!(0), at);
        }
        Op::AddrOffset => {
            let pointer = get(cx, fp, operand!(1));
            set(
                cx,
                fp,
                operand!(0),
                pointer.wrapping_add_signed(signed::<W>(cx, ip, 2)),
            );
        }
        Op::MemLoadI8 => load!(1, |b| i8::from_le_bytes(b).to_reg()),
        Op::MemLoadU8 => load!(1, |b| u8::from_le_bytes(b).to_reg()),
        Op::MemLoadI16 => load!(2, |b| i16::from_le_bytes(b).to_reg()),
        Op::MemLoadU16 => load!(2, |b| u16::from_le_bytes(b).to_reg()),
        Op::MemLoadI32 => load!(4, |b| i32::from_le_bytes(b).to_reg()),
        Op::MemLoadU32 => load!(4, |b| u32::from_le_bytes(b).to_reg()),
        Op::MemLoadI64 => load!(8, u64::from_le_bytes),
        Op::MemStoreI8 => store!(|x| (x as u8).to_le_bytes()),
        Op::MemStoreI16 => store!(|x| (x as u16).to_le_bytes()),
        Op::MemStoreI32 => store!(|x| (x as u32).to_le_bytes()),
        Op::MemStoreI64 => store!(|x| x.to_le_bytes()),
        Op::MemCopy => {
            let (dst, src) = (get(cx, fp, operand!(0)), get(cx, fp, operand!(1)));
            try_trap!(cx.copy(dst, src, operand!(2)));
        }
        Op::MemCopyN => {
            let (dst, src) = (get(cx, fp, operand!(0)), get(cx, fp, operand!(1)));
            let len = usize::try_from(get(cx, fp, operand!(2))).map_err(|_| Trap::BadAddress);
            try_trap!(len.and_then(|len| cx.copy(dst, src, len)));
        }
        Op::MemEq => {
            let (a, b) = (get(cx, fp, operand!(1)), get(cx, fp, operand!(2)));
            let len = get(cx, fp, operand!(3));
            match (cx.bytes(a, len), cx.bytes(b, len)) {
                (Ok(a), Ok(b)) => {
                    let same = a == b;
                    set(cx, fp, operand!(0), u64::from(same));
                }
                (Err(trap), _) | (_, Err(trap)) => trap!(trap),
            }
        }
        Op::MemFill => {
            let pointer = get(cx, fp, operand!(0));
            try_trap!(cx.splat(pointer, operand!(1), operand!(2)));
        }
        Op::AddrElemN => {
            let (pointer, index) = (get(cx, fp, operand!(1)), get(cx, fp, operand!(2)));
            if index >= operand!(4) as u64 {
                trap!(Trap::OutOfBounds);
            }
            let at = pointer.wrapping_add(index.wrapping_mul(operand!(3) as u64));
            set(cx, fp, operand!(0), at);
        }
        Op::TrapRange => {
            let (start, end) = (get(cx, fp, operand!(0)), get(cx, fp, operand!(1)));
            if start > end || end > get(cx, fp, operand!(2)) {
                trap!(Trap::OutOfBounds);
            }
        }
        Op::AddrStep => {
            let (pointer, index) = (get(cx, fp, operand!(1)), get(cx, fp, operand!(2)));
            let at = pointer.wrapping_add(index.wrapping_mul(operand!(3) as u64));
            set(cx, fp, operand!(0), at);
        }
        Op::TrapChar => {
            let (pointer, index) = (get(cx, fp, operand!(0)), get(cx, fp, operand!(1)));
            if index != get(cx, fp, operand!(2)) {
                match cx.address(pointer.wrapping_add(index), 0, 1) {
                    Some(at) if is_continuation(cx.read::<1>(at)[0]) => {
                        trap!(Trap::CharBoundary)
                    }
                    Some(_) => {}
                    None => trap!(Trap::BadAddress),
                }
            }
        }
        Op::AddrElem => {
            let (pointer, index) = (get(cx, fp, operand!(1)), get(cx, fp, operand!(2)));
            if index >= get(cx, fp, operand!(3)) {
                trap!(Trap::OutOfBounds);
            }
            let at = pointer.wrapping_add(index.wrapping_mul(operand!(4) as u64));
            set(cx, fp, operand!(0), at);
        }
        Op::MathAddI8 => int!(i8, add),
        Op::MathAddI16 => int!(i16, add),
        Op::MathAddI32 => int!(i32, add),
        Op::MathAddI64 => int!(i64, add),
        Op::MathAddU8 => int!(u8, add),
        Op::MathAddU16 => int!(u16, add),
        Op::MathAddU32 => int!(u32, add),
        Op::MathAddU64 => int!(u64, add),
        Op::MathSubI8 => int!(i8, sub),
        Op::MathSubI16 => int!(i16, sub),
        Op::MathSubI32 => int!(i32, sub),
        Op::MathSubI64 => int!(i64, sub),
        Op::MathSubU8 => int!(u8, sub),
        Op::MathSubU16 => int!(u16, sub),
        Op::MathSubU32 => int!(u32, sub),
        Op::MathSubU64 => int!(u64, sub),
        Op::MathMulI8 => int!(i8, mul),
        Op::MathMulI16 => int!(i16, mul),
        Op::MathMulI32 => int!(i32, mul),
        Op::MathMulI64 => int!(i64, mul),
        Op::MathMulU8 => int!(u8, mul),
        Op::MathMulU16 => int!(u16, mul),
        Op::MathMulU32 => int!(u32, mul),
        Op::MathMulU64 => int!(u64, mul),
        Op::MathDivI8 => div!(i8, div),
        Op::MathDivI16 => div!(i16, div),
        Op::MathDivI32 => div!(i32, div),
        Op::MathDivI64 => div!(i64, div),
        Op::MathDivU8 => div!(u8, div),
        Op::MathDivU16 => div!(u16, div),
        Op::MathDivU32 => div!(u32, div),
        Op::MathDivU64 => div!(u64, div),
        Op::MathRemI8 => div!(i8, rem),
        Op::MathRemI16 => div!(i16, rem),
        Op::MathRemI32 => div!(i32, rem),
        Op::MathRemI64 => div!(i64, rem),
        Op::MathRemU8 => div!(u8, rem),
        Op::MathRemU16 => div!(u16, rem),
        Op::MathRemU32 => div!(u32, rem),
        Op::MathRemU64 => div!(u64, rem),
        Op::MathNegI8 => neg!(i8),
        Op::MathNegI16 => neg!(i16),
        Op::MathNegI32 => neg!(i32),
        Op::MathNegI64 => neg!(i64),
        Op::MathWrapAdd => binary!(|x, y| x.wrapping_add(y)),
        Op::MathWrapSub => binary!(|x, y| x.wrapping_sub(y)),
        Op::MathWrapMul => binary!(|x, y| x.wrapping_mul(y)),
        Op::TrapOutside => {
            let low = cx.function.constants[operand!(1)];
            let high = cx.function.constants[operand!(2)];
            // From `low` up, below it wraps to past every span: right for
            // a signed type and an unsigned one.
            if get(cx, fp, operand!(0)).wrapping_sub(low) > high.wrapping_sub(low) {
                trap!(Trap::Overflow);
            }
        }
        Op::BitsAnd => binary!(|x, y| x & y),
        Op::BitsOr => binary!(|x, y| x | y),
        Op::BitsXor => binary!(|x, y| x ^ y),
        Op::BitsNotI64 | Op::BitsNotU64 => unary!(|x| !x),
        Op::BitsNotU8 => unary!(|x| u64::from(!(x as u8))),
        Op::BitsNotU16 => unary!(|x| u64::from(!(x as u16))),
        Op::BitsNotU32 => unary!(|x| u64::from(!(x as u32))),
        Op::BitsNotBool => unary!(|x| u64::from(x == 0)),
        Op::BitsShlI8 => shift!(i8, shl),
        Op::BitsShlI16 => shift!(i16, shl),
        Op::BitsShlI32 => shift!(i32, shl),
        Op::BitsShlI64 => shift!(i64, shl),
        Op::BitsShlU8 => shift!(u8, shl),
        Op::BitsShlU16 => shift!(u16, shl),
        Op::BitsShlU32 => shift!(u32, shl),
        Op::BitsShlU64 => shift!(u64, shl),
        Op::BitsShrI8 => shift!(i8, shr),
        Op::BitsShrI16 => shift!(i16, shr),
        Op::BitsShrI32 => shift!(i32, shr),
        Op::BitsShrI64 => shift!(i64, shr),
        Op::BitsShrU8 => shift!(u8, shr),
        Op::BitsShrU16 => shift!(u16, shr),
        Op::BitsShrU32 => shift!(u32, shr),
        Op::BitsShrU64 => shift!(u64, shr),
        Op::CmpEq => binary!(|x, y| u64::from(x == y)),
        Op::CmpNe => binary!(|x, y| u64::from(x != y)),
        Op::CmpLtI64 => binary!(|x, y| u64::from((x as i64) < (y as i64))),
        Op::CmpLeI64 => binary!(|x, y| u64::from((x as i64) <= (y as i64))),
        Op::CmpLtU64 => binary!(|x, y| u64::from(x < y)),
        Op::CmpLeU64 => binary!(|x, y| u64::from(x <= y)),
        Op::CmpEqF32 => binary!(|x, y| u64::from(f32_of(x) == f32_of(y))),
        Op::CmpNeF32 => binary!(|x, y| u64::from(f32_of(x) != f32_of(y))),
        Op::CmpLtF32 => binary!(|x, y| u64::from(f32_of(x) < f32_of(y))),
        Op::CmpLeF32 => binary!(|x, y| u64::from(f32_of(x) <= f32_of(y))),
        Op::CmpEqF64 => binary!(|x, y| u64::from(f64_of(x) == f64_of(y))),
        Op::CmpNeF64 => binary!(|x, y| u64::from(f64_of(x) != f64_of(y))),
        Op::CmpLtF64 => binary!(|x, y| u64::from(f64_of(x) < f64_of(y))),
        Op::CmpLeF64 => binary!(|x, y| u64::from(f64_of(x) <= f64_of(y))),
        Op::MathAddF32 => binary!(|x, y| f32_reg(f32_of(x) + f32_of(y))),
        Op::MathSubF32 => binary!(|x, y| f32_reg(f32_of(x) - f32_of(y))),
        Op::MathMulF32 => binary!(|x, y| f32_reg(f32_of(x) * f32_of(y))),
        Op::MathDivF32 => binary!(|x, y| f32_reg(f32_of(x) / f32_of(y))),
        Op::MathRemF32 => binary!(|x, y| f32_reg(f32_of(x) % f32_of(y))),
        Op::MathNegF32 => unary!(|x| f32_reg(-f32_of(x))),
        Op::MathAddF64 => binary!(|x, y| (f64_of(x) + f64_of(y)).to_bits()),
        Op::MathSubF64 => binary!(|x, y| (f64_of(x) - f64_of(y)).to_bits()),
        Op::MathMulF64 => binary!(|x, y| (f64_of(x) * f64_of(y)).to_bits()),
        Op::MathDivF64 => binary!(|x, y| (f64_of(x) / f64_of(y)).to_bits()),
        Op::MathRemF64 => binary!(|x, y| (f64_of(x) % f64_of(y)).to_bits()),
        Op::MathNegF64 => unary!(|x| (-f64_of(x)).to_bits()),
        Op::ConvWrapI8 => unary!(|x| (x as i8).to_reg()),
        Op::ConvWrapI16 => unary!(|x| (x as i16).to_reg()),
        Op::ConvWrapI32 => unary!(|x| (x as i32).to_reg()),
        Op::ConvWrapU8 => unary!(|x| (x as u8).to_reg()),
        Op::ConvWrapU16 => unary!(|x| (x as u16).to_reg()),
        Op::ConvWrapU32 => unary!(|x| (x as u32).to_reg()),
        Op::ConvI64F32 => unary!(|x| f32_reg(x as i64 as f32)),
        Op::ConvU64F32 => unary!(|x| f32_reg(x as f32)),
        Op::ConvI64F64 => unary!(|x| (x as i64 as f64).to_bits()),
        Op::ConvU64F64 => unary!(|x| (x as f64).to_bits()),
        Op::ConvF32F64 => unary!(|x| f64::from(f32_of(x)).to_bits()),
        Op::ConvF64F32 => unary!(|x| f32_reg(f64_of(x) as f32)),
        Op::ConvF64I8 => unary!(|x| (f64_of(x) as i8).to_reg()),
        Op::ConvF64I16 => unary!(|x| (f64_of(x) as i16).to_reg()),
        Op::ConvF64I32 => unary!(|x| (f64_of(x) as i32).to_reg()),
        Op::ConvF64I64 => unary!(|x| (f64_of(x) as i64).to_reg()),
        Op::ConvF64U8 => unary!(|x| (f64_of(x) as u8).to_reg()),
        Op::ConvF64U16 => unary!(|x| (f64_of(x) as u16).to_reg()),
        Op::ConvF64U32 => unary!(|x| (f64_of(x) as u32).to_reg()),
        Op::ConvF64U64 => unary!(|x| (f64_of(x) as u64).to_reg()),
        Op::Br => jump!(signed::<W>(cx, ip, 0)),
        Op::BrLoop => {
            let back = signed::<W>(cx, ip, 0);
            // The loop runs from its target to the end of this jump: the
            // distance back, then the jump itself, an opcode and one
            // operand. Without the jump, `loop {}`, a jump to itself
            // (`back == 0`), would charge nothing, and its budget would
            // never run out to check the work limit.
            let cost = back.unsigned_abs() as usize + 1 + W;
            let target = start.wrapping_offset(back as isize);
            match cx.back_edge(cost, target, fp) {
                Ok(step) => return step,
                Err(trap) => trap!(trap),
            }
        }
        Op::BrIf => {
            if get(cx, fp, operand!(0)) != 0 {
                jump!(signed::<W>(cx, ip, 1));
            }
        }
        Op::BrCase => {
            let value = get(cx, fp, operand!(0));
            let table = &cx.function.tables[operand!(1)];
            let to = match table.cases.binary_search_by_key(&value, |&(v, _)| v) {
                Ok(i) => table.cases[i].1,
                Err(_) => table.otherwise,
            };
            return Step::Go(cx.function.code.as_ptr().wrapping_add(to as usize), fp);
        }
        Op::HeapAlloc => match cx.heap_resize(0, operand!(1)) {
            Ok(at) => set(cx, fp, operand!(0), at),
            Err(trap) => trap!(trap),
        },
        Op::GcAlloc => {
            let base = cx.index_of(fp);
            match cx.gc_alloc(operand!(1), base, cx.offset_of(next)) {
                Ok(at) => set(cx, fp, operand!(0), at),
                Err(trap) => trap!(trap),
            }
        }
        Op::GcResize => {
            let base = cx.index_of(fp);
            let (pointer, count) = (get(cx, fp, operand!(1)), get(cx, fp, operand!(3)));
            match cx.gc_resize(pointer, operand!(2), count, base, cx.offset_of(next)) {
                Ok(at) => set(cx, fp, operand!(0), at),
                Err(trap) => trap!(trap),
            }
        }
        Op::GcFree => {
            let pointer = get(cx, fp, operand!(0));
            try_trap!(cx.gc_free(pointer));
        }
        Op::GcBarrier => {
            let pointer = get(cx, fp, operand!(0));
            try_trap!(cx.gc_barrier(pointer, operand!(1)));
        }
        Op::GcPin => {
            let pointer = get(cx, fp, operand!(0));
            try_trap!(cx.gc_pin(pointer));
        }
        Op::GcUnpin => {
            let pointer = get(cx, fp, operand!(0));
            try_trap!(cx.gc_unpin(pointer));
        }
        Op::GcRootNew => {
            let pointer = get(cx, fp, operand!(1));
            match cx.gc_root_new(pointer) {
                Ok(index) => set(cx, fp, operand!(0), index),
                Err(trap) => trap!(trap),
            }
        }
        Op::GcRootGet => {
            let index = get(cx, fp, operand!(1));
            match cx.gc_root_get(index) {
                Ok(pointer) => set(cx, fp, operand!(0), pointer),
                Err(trap) => trap!(trap),
            }
        }
        Op::GcRootFree => {
            let index = get(cx, fp, operand!(0));
            try_trap!(cx.gc_root_free(index));
        }
        Op::HeapFree => {
            let pointer = get(cx, fp, operand!(0));
            try_trap!(cx.heap_free(pointer));
        }
        Op::HeapResize => {
            let (pointer, size) = (get(cx, fp, operand!(1)), get(cx, fp, operand!(2)));
            let size = usize::try_from(size).map_err(|_| Trap::OutOfMemory);
            match size.and_then(|size| cx.heap_resize(pointer, size)) {
                Ok(at) => set(cx, fp, operand!(0), at),
                Err(trap) => trap!(trap),
            }
        }
        Op::RcRetain => {
            let pointer = get(cx, fp, operand!(0));
            try_trap!(cx.retain(pointer));
        }
        Op::RcRelease => {
            let pointer = get(cx, fp, operand!(1));
            match cx.release(pointer) {
                Ok(last) => set(cx, fp, operand!(0), u64::from(last)),
                Err(trap) => trap!(trap),
            }
        }
        Op::IntRetain => {
            let value = get(cx, fp, operand!(0));
            try_trap!(crate::bigint::retain(cx, value));
        }
        Op::IntRelease => {
            let value = get(cx, fp, operand!(0));
            try_trap!(crate::bigint::release(cx, value));
        }
        Op::BrCall => return cx.enter(operand!(0), operand!(1), next, fp),
        Op::BrCallDyn => {
            // Verifying checked the window; the vtable, slot and callee's
            // frame are known only now.
            let vtable = get(cx, fp, operand!(0));
            let func = usize::try_from(vtable)
                .ok()
                .and_then(|v| cx.module().vtables.get(v))
                .and_then(|v| v.get(operand!(1)))
                .map(|&f| f as usize)
                .filter(|&f| {
                    let callee = &cx.module().functions[f];
                    (callee.returns + callee.params) as usize == operand!(3)
                });
            match func {
                Some(f) => return cx.enter(f, operand!(2), next, fp),
                None => trap!(Trap::BadVtable),
            }
        }
        Op::BrRet => return cx.leave(),
        Op::BrCallIntr => {
            // Loading checked that the frame is the intrinsic's: its
            // results, then its parameters.
            let intrinsic = cx.intrinsics[operand!(0)];
            let (params, returns) = (intrinsic.params as usize, intrinsic.returns as usize);
            let mut args = [0; MAX_REGISTERS];
            for (i, arg) in args[..params].iter_mut().enumerate() {
                *arg = get(cx, fp, returns + i);
            }
            let mut out = [0; MAX_REGISTERS];
            try_trap!((intrinsic.run)(cx, &args[..params], &mut out[..returns]));
            for (i, &value) in out[..returns].iter().enumerate() {
                set(cx, fp, i, value);
            }
        }
        Op::BrCallRt => {
            // Loading checked that the frame is the routine's, and that the
            // host gave a runtime that has it.
            let routine = cx.runtime_routines[operand!(0)];
            let (params, returns) = (routine.params as usize, routine.returns as usize);
            let mut args = [0; MAX_REGISTERS];
            for (i, arg) in args[..params].iter_mut().enumerate() {
                *arg = get(cx, fp, returns + i);
            }
            let mut out = [0; MAX_REGISTERS];
            let mut runtime = cx.runtime.take();
            let result = match runtime.as_deref_mut() {
                Some(runtime) => runtime.call(
                    routine.id,
                    &cx.memory(),
                    &args[..params],
                    &mut out[..returns],
                ),
                None => Err(Trap::Host),
            };
            cx.runtime = runtime;
            try_trap!(result);
            for (i, &value) in out[..returns].iter().enumerate() {
                set(cx, fp, i, value);
            }
        }
        // Only the shadow interpreter reads these ([`crate::shadow`]).
        Op::ShadowBorrow
        | Op::ShadowBorrowN
        | Op::ShadowMove
        | Op::ShadowMoveReg
        | Op::ShadowDead
        | Op::ShadowDeadReg
        | Op::ShadowTag => {}
        Op::Trap => trap!(match TrapCode::from_value(operand!(0) as u32) {
            Some(TrapCode::NoReturn) => Trap::NoReturn,
            _ => Trap::Unreachable,
        }),
    }
    Step::Go(next, fp)
}

/// The bits that tell a UTF-8 continuation byte from one that starts a
/// character.
const CONTINUATION_MASK: u8 = 0b1100_0000;

/// What those bits are in a continuation byte, `10xxxxxx`.
const CONTINUATION: u8 = 0b1000_0000;

/// True if `byte` continues a UTF-8 character rather than starting one.
fn is_continuation(byte: u8) -> bool {
    byte & CONTINUATION_MASK == CONTINUATION
}
