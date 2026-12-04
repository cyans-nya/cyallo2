//! The handlers: what each instruction does.
//!
//! [`exec`] holds every instruction's body once. Each dispatch backend
//! ([`crate::dispatch`]) calls it with the opcode it decoded, and it is
//! inlined there: into one `match` per operand width in the loop backend,
//! and into one function per opcode and width in the table backends, where
//! the opcode is a constant and only its arm is left (Q39.3, Q39.6).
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

/// Runs `op`, whose operands are `W` bytes each and start at `ip`, in the
/// frame at `fp`.
#[inline(always)]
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
        ($trap:expr) => {
            return Step::Done(Err($trap))
        };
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
        Op::Nop => {}
        Op::Mov => unary!(|x| x),
        Op::Imm => set(cx, fp, operand!(0), signed::<W>(cx, ip, 1) as u64),
        Op::Const => {
            let value = cx.function.constants[operand!(1)];
            set(cx, fp, operand!(0), value);
        }
        Op::Area => {
            let at = cx.area_base as u64;
            set(
                cx,
                fp,
                operand!(0),
                at.wrapping_add_signed(signed::<W>(cx, ip, 1)),
            );
        }
        Op::Offset => {
            let pointer = get(cx, fp, operand!(1));
            set(
                cx,
                fp,
                operand!(0),
                pointer.wrapping_add_signed(signed::<W>(cx, ip, 2)),
            );
        }
        Op::LoadI8 => load!(1, |b| i8::from_le_bytes(b).to_reg()),
        Op::LoadU8 => load!(1, |b| u8::from_le_bytes(b).to_reg()),
        Op::LoadI16 => load!(2, |b| i16::from_le_bytes(b).to_reg()),
        Op::LoadU16 => load!(2, |b| u16::from_le_bytes(b).to_reg()),
        Op::LoadI32 => load!(4, |b| i32::from_le_bytes(b).to_reg()),
        Op::LoadU32 => load!(4, |b| u32::from_le_bytes(b).to_reg()),
        Op::Load64 => load!(8, u64::from_le_bytes),
        Op::Store8 => store!(|x| (x as u8).to_le_bytes()),
        Op::Store16 => store!(|x| (x as u16).to_le_bytes()),
        Op::Store32 => store!(|x| (x as u32).to_le_bytes()),
        Op::Store64 => store!(|x| x.to_le_bytes()),
        Op::Copy => {
            let (dst, src) = (get(cx, fp, operand!(0)), get(cx, fp, operand!(1)));
            try_trap!(cx.copy(dst, src, operand!(2)));
        }
        Op::Splat => {
            let pointer = get(cx, fp, operand!(0));
            try_trap!(cx.splat(pointer, operand!(1), operand!(2)));
        }
        Op::Index => {
            let (pointer, index) = (get(cx, fp, operand!(1)), get(cx, fp, operand!(2)));
            if index >= operand!(4) as u64 {
                trap!(Trap::OutOfBounds);
            }
            let at = pointer.wrapping_add(index.wrapping_mul(operand!(3) as u64));
            set(cx, fp, operand!(0), at);
        }
        Op::Bounds => {
            let (start, end) = (get(cx, fp, operand!(0)), get(cx, fp, operand!(1)));
            if start > end || end > get(cx, fp, operand!(2)) {
                trap!(Trap::OutOfBounds);
            }
        }
        Op::Advance => {
            let (pointer, index) = (get(cx, fp, operand!(1)), get(cx, fp, operand!(2)));
            let at = pointer.wrapping_add(index.wrapping_mul(operand!(3) as u64));
            set(cx, fp, operand!(0), at);
        }
        Op::Boundary => {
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
        Op::IndexLen => {
            let (pointer, index) = (get(cx, fp, operand!(1)), get(cx, fp, operand!(2)));
            if index >= get(cx, fp, operand!(3)) {
                trap!(Trap::OutOfBounds);
            }
            let at = pointer.wrapping_add(index.wrapping_mul(operand!(4) as u64));
            set(cx, fp, operand!(0), at);
        }
        Op::AddI8 => int!(i8, add),
        Op::AddI16 => int!(i16, add),
        Op::AddI32 => int!(i32, add),
        Op::AddI64 => int!(i64, add),
        Op::AddU8 => int!(u8, add),
        Op::AddU16 => int!(u16, add),
        Op::AddU32 => int!(u32, add),
        Op::AddU64 => int!(u64, add),
        Op::SubI8 => int!(i8, sub),
        Op::SubI16 => int!(i16, sub),
        Op::SubI32 => int!(i32, sub),
        Op::SubI64 => int!(i64, sub),
        Op::SubU8 => int!(u8, sub),
        Op::SubU16 => int!(u16, sub),
        Op::SubU32 => int!(u32, sub),
        Op::SubU64 => int!(u64, sub),
        Op::MulI8 => int!(i8, mul),
        Op::MulI16 => int!(i16, mul),
        Op::MulI32 => int!(i32, mul),
        Op::MulI64 => int!(i64, mul),
        Op::MulU8 => int!(u8, mul),
        Op::MulU16 => int!(u16, mul),
        Op::MulU32 => int!(u32, mul),
        Op::MulU64 => int!(u64, mul),
        Op::DivI8 => div!(i8, div),
        Op::DivI16 => div!(i16, div),
        Op::DivI32 => div!(i32, div),
        Op::DivI64 => div!(i64, div),
        Op::DivU8 => div!(u8, div),
        Op::DivU16 => div!(u16, div),
        Op::DivU32 => div!(u32, div),
        Op::DivU64 => div!(u64, div),
        Op::RemI8 => div!(i8, rem),
        Op::RemI16 => div!(i16, rem),
        Op::RemI32 => div!(i32, rem),
        Op::RemI64 => div!(i64, rem),
        Op::RemU8 => div!(u8, rem),
        Op::RemU16 => div!(u16, rem),
        Op::RemU32 => div!(u32, rem),
        Op::RemU64 => div!(u64, rem),
        Op::NegI8 => neg!(i8),
        Op::NegI16 => neg!(i16),
        Op::NegI32 => neg!(i32),
        Op::NegI64 => neg!(i64),
        Op::And => binary!(|x, y| x & y),
        Op::Or => binary!(|x, y| x | y),
        Op::Xor => binary!(|x, y| x ^ y),
        Op::NotS | Op::NotU64 => unary!(|x| !x),
        Op::NotU8 => unary!(|x| u64::from(!(x as u8))),
        Op::NotU16 => unary!(|x| u64::from(!(x as u16))),
        Op::NotU32 => unary!(|x| u64::from(!(x as u32))),
        Op::NotBool => unary!(|x| u64::from(x == 0)),
        Op::ShlI8 => shift!(i8, shl),
        Op::ShlI16 => shift!(i16, shl),
        Op::ShlI32 => shift!(i32, shl),
        Op::ShlI64 => shift!(i64, shl),
        Op::ShlU8 => shift!(u8, shl),
        Op::ShlU16 => shift!(u16, shl),
        Op::ShlU32 => shift!(u32, shl),
        Op::ShlU64 => shift!(u64, shl),
        Op::ShrI8 => shift!(i8, shr),
        Op::ShrI16 => shift!(i16, shr),
        Op::ShrI32 => shift!(i32, shr),
        Op::ShrI64 => shift!(i64, shr),
        Op::ShrU8 => shift!(u8, shr),
        Op::ShrU16 => shift!(u16, shr),
        Op::ShrU32 => shift!(u32, shr),
        Op::ShrU64 => shift!(u64, shr),
        Op::Eq => binary!(|x, y| u64::from(x == y)),
        Op::Ne => binary!(|x, y| u64::from(x != y)),
        Op::LtS => binary!(|x, y| u64::from((x as i64) < (y as i64))),
        Op::LeS => binary!(|x, y| u64::from((x as i64) <= (y as i64))),
        Op::LtU => binary!(|x, y| u64::from(x < y)),
        Op::LeU => binary!(|x, y| u64::from(x <= y)),
        Op::EqF32 => binary!(|x, y| u64::from(f32_of(x) == f32_of(y))),
        Op::NeF32 => binary!(|x, y| u64::from(f32_of(x) != f32_of(y))),
        Op::LtF32 => binary!(|x, y| u64::from(f32_of(x) < f32_of(y))),
        Op::LeF32 => binary!(|x, y| u64::from(f32_of(x) <= f32_of(y))),
        Op::EqF64 => binary!(|x, y| u64::from(f64_of(x) == f64_of(y))),
        Op::NeF64 => binary!(|x, y| u64::from(f64_of(x) != f64_of(y))),
        Op::LtF64 => binary!(|x, y| u64::from(f64_of(x) < f64_of(y))),
        Op::LeF64 => binary!(|x, y| u64::from(f64_of(x) <= f64_of(y))),
        Op::AddF32 => binary!(|x, y| f32_reg(f32_of(x) + f32_of(y))),
        Op::SubF32 => binary!(|x, y| f32_reg(f32_of(x) - f32_of(y))),
        Op::MulF32 => binary!(|x, y| f32_reg(f32_of(x) * f32_of(y))),
        Op::DivF32 => binary!(|x, y| f32_reg(f32_of(x) / f32_of(y))),
        Op::RemF32 => binary!(|x, y| f32_reg(f32_of(x) % f32_of(y))),
        Op::NegF32 => unary!(|x| f32_reg(-f32_of(x))),
        Op::AddF64 => binary!(|x, y| (f64_of(x) + f64_of(y)).to_bits()),
        Op::SubF64 => binary!(|x, y| (f64_of(x) - f64_of(y)).to_bits()),
        Op::MulF64 => binary!(|x, y| (f64_of(x) * f64_of(y)).to_bits()),
        Op::DivF64 => binary!(|x, y| (f64_of(x) / f64_of(y)).to_bits()),
        Op::RemF64 => binary!(|x, y| (f64_of(x) % f64_of(y)).to_bits()),
        Op::NegF64 => unary!(|x| (-f64_of(x)).to_bits()),
        Op::WrapI8 => unary!(|x| (x as i8).to_reg()),
        Op::WrapI16 => unary!(|x| (x as i16).to_reg()),
        Op::WrapI32 => unary!(|x| (x as i32).to_reg()),
        Op::WrapU8 => unary!(|x| (x as u8).to_reg()),
        Op::WrapU16 => unary!(|x| (x as u16).to_reg()),
        Op::WrapU32 => unary!(|x| (x as u32).to_reg()),
        Op::SToF32 => unary!(|x| f32_reg(x as i64 as f32)),
        Op::UToF32 => unary!(|x| f32_reg(x as f32)),
        Op::SToF64 => unary!(|x| (x as i64 as f64).to_bits()),
        Op::UToF64 => unary!(|x| (x as f64).to_bits()),
        Op::F32ToF64 => unary!(|x| f64::from(f32_of(x)).to_bits()),
        Op::F64ToF32 => unary!(|x| f32_reg(f64_of(x) as f32)),
        Op::F64ToI8 => unary!(|x| (f64_of(x) as i8).to_reg()),
        Op::F64ToI16 => unary!(|x| (f64_of(x) as i16).to_reg()),
        Op::F64ToI32 => unary!(|x| (f64_of(x) as i32).to_reg()),
        Op::F64ToI64 => unary!(|x| (f64_of(x) as i64).to_reg()),
        Op::F64ToU8 => unary!(|x| (f64_of(x) as u8).to_reg()),
        Op::F64ToU16 => unary!(|x| (f64_of(x) as u16).to_reg()),
        Op::F64ToU32 => unary!(|x| (f64_of(x) as u32).to_reg()),
        Op::F64ToU64 => unary!(|x| (f64_of(x) as u64).to_reg()),
        Op::Br => jump!(signed::<W>(cx, ip, 0)),
        Op::BrLoop => {
            let back = signed::<W>(cx, ip, 0);
            try_trap!(cx.charge(back.unsigned_abs() as usize));
            jump!(back);
        }
        Op::BrTrue => {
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
        Op::BrCall => return cx.enter(operand!(0), operand!(1), next, fp),
        Op::BrRet => return cx.leave(),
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
