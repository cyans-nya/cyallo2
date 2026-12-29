//! `Vec(T)` and `Box(T)`, `core`'s owned memory (Q43.16).
//!
//! A `Vec(T)` is three words, as Rust's: the items' address, the length
//! and the capacity, wherever it is held; an empty one allocates nothing,
//! and its address is [`NO_BLOCK`].
//! A `Box(T)` is the address of its heap block, and a length or a vtable's
//! index beside it where `T` is unsized, as a reference to `T` has. Their
//! blocks are on the heap, which never moves; where what they hold must be
//! traced they are `gc` blocks ([`super::trace`]), and freed as such.
//!
//! The native methods of `gc` pointers are lowered here too, as theirs:
//! `weak gc T::upgrade` (Q60.5), and `pin`, `indirect` and `get`, which
//! register and read roots (Q60.6). `string`'s are in [`super::string`].
//!
//! Their `#[cyallo::runtime]` methods are lowered per instance, as code lowering
//! writes itself for the instance's item layout: items move by the same
//! rules a body moves values by ([`transfer`]), and are dropped by their
//! drop glue. The interpreter has no code of its own per collection.

use cyallo_air::DefId;
use cyallo_hir::LangDecl;
use cyallo_hir::hir::PointerKind;
use cyallo_mir::MirAlloc;

use super::body::Failure;
use super::cty::{CArg, CTy, Types};
use super::gc::Block;
use super::layout::{FAT_REF, Scalar, is_run};
use super::ops::to_u32;
use super::place::{Dir, Slot, emit_barrier, imm, transfer};
use super::string::is_string;
use super::stub::native_signature;
use super::unlowered::CallKind;
use super::{Driver, Instance, Unlowered};
use crate::encode::{Arg, Assembler, Label};
use crate::module::{Function, StackMaps, Trace};
use crate::op::Op;

/// A `Vec`'s words: the items' address, the length, the capacity.
pub const VEC: [Scalar; 3] = [Scalar::Word, Scalar::U64, Scalar::U64];

/// How many registers a `Vec` takes.
pub const VEC_WORDS: u32 = VEC.len() as u32;

/// A `Box` of a sized value: its address.
const BOX: [Scalar; 1] = [Scalar::Word];

/// The bytes in a word.
const WORD: i64 = size_of::<u64>() as i64;

/// Where in a `Vec` its items' address, length and capacity are.
pub(super) const VEC_PTR: i64 = 0;
pub(super) const VEC_LEN: i64 = WORD;
pub(super) const VEC_CAP: i64 = 2 * WORD;

/// The items' address in a `Vec` with no block, as one that is empty or
/// whose items take no bytes: what a slice of it starts at. It is not 0,
/// which is no address (Q61.7), and is aligned for every item; nothing is
/// read or written there. A `Vec`'s capacity says whether it has a block.
pub const NO_BLOCK: u64 = 16;

/// How many items a `Vec`'s first block holds.
const FIRST_CAPACITY: u64 = 4;

/// How much a full `Vec`'s capacity grows by.
const GROWTH: u64 = 2;

/// `Option`'s variants, as `core/option.ya` writes them.
pub(super) const SOME: u32 = 0;
pub(super) const NONE: u32 = 1;

/// One of `core`'s owned types, and what it holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Owned {
    /// `Vec(T)`, and `T`.
    Vec(CTy),
    /// `Box(T)`, and `T`.
    Box(CTy),
}

impl Types<'_> {
    /// `ty` as `Vec(T)` or `Box(T)`, if it is one.
    pub fn owned(&self, ty: &CTy) -> Option<Owned> {
        let CTy::Apply(def, args) = ty else {
            return None;
        };
        let held = match &args[..] {
            [CArg::Ty(t)] => t.clone(),
            _ => return None,
        };
        let lang = |decl| self.analysis.lang.decl(decl);
        if Some(*def) == lang(LangDecl::Vec) {
            Some(Owned::Vec(held))
        } else if Some(*def) == lang(LangDecl::Box) {
            Some(Owned::Box(held))
        } else {
            None
        }
    }

    /// The words of a `Vec` or `Box` type, if `ty` is one.
    pub(super) fn owned_words(&self, ty: &CTy) -> Option<&'static [Scalar]> {
        match self.owned(ty)? {
            Owned::Vec(_) => Some(&VEC),
            Owned::Box(held) if unsized_held(&held) => Some(&FAT_REF),
            Owned::Box(_) => Some(&BOX),
        }
    }
}

/// True if a `Box` of `held` carries a length or a vtable's index, as a
/// reference to it would.
fn unsized_held(held: &CTy) -> bool {
    is_run(held) || matches!(held, CTy::Dyn(_))
}

/// True if `def` is `core::convert`'s `truncate` or `exact`, which
/// lowering writes, as it does an owned type's methods, for each pair of
/// number types (Q47).
pub(super) fn is_conversion(types: Types<'_>, def: DefId) -> bool {
    let lang = &types.analysis.lang;
    [LangDecl::Truncate, LangDecl::Exact]
        .into_iter()
        .any(|decl| lang.decl(decl) == Some(def))
}

/// Lowers `instance`, `truncate` or `exact` for one pair of number types:
/// the value cut to the result's width, or `Some` of it converted where
/// the result equals it exactly (Q47).
pub(super) fn lower_conversion<A: MirAlloc>(
    driver: &mut Driver<'_, A>,
    instance: &Instance,
) -> Result<Function, Failure> {
    let types = driver.types;
    let span = types
        .program
        .file(instance.def.file)
        .hir
        .item(instance.def.item)
        .span;
    let fail = |what| (span, what);
    let mut native = Native::new(driver, instance).map_err(fail)?;
    let scalar = |ty: &CTy| match ty {
        CTy::Prim(p) => Scalar::of(*p),
        CTy::Ranged(range) => Scalar::of(range.base()),
        _ => None,
    };
    let not_number = || fail(Unlowered::Callee(CallKind::NativeMethodShape));
    // The type parameters: what is converted, and to what.
    let param = |index| instance.subst.params.get(&(instance.def, index));
    let (Some(from), Some(to)) = (param(0).and_then(scalar), param(1).and_then(scalar)) else {
        return Err(not_number());
    };
    let range = match param(1) {
        Some(CTy::Ranged(range)) => Some(**range),
        _ => None,
    };
    let value = native.param(0).map_err(fail)?;
    let exact = types.analysis.lang.decl(LangDecl::Exact) == Some(instance.def);
    if exact {
        // Whether it is `None`, in the `Option`'s tag if it has one of its
        // own, and what `Some` holds. The code is written apart while
        // `temp` takes registers from `native`.
        let (option, _) = native.sig[0].clone();
        let tag = types.tag(&option).map_err(|e| fail(Unlowered::Type(e)))?;
        let held = types.payload(&option, SOME);
        let held = to_u32(held.map_err(|e| fail(Unlowered::Type(e)))?.0);
        let none = match tag.full() {
            Some(_) => native.temp(),
            None => tag.own_register().map_err(fail)?,
        };
        let mut asm = std::mem::replace(&mut native.asm, Assembler::new());
        let done = {
            let mut temp = || native.temp();
            super::ops::emit_exact(&mut asm, (none, held), value, (from, to), &mut temp).and_then(
                |()| match range {
                    Some(range) => {
                        super::ops::emit_outside(&mut asm, (none, held), to, range, &mut temp)
                    }
                    None => Some(()),
                },
            )
        };
        native.asm = asm;
        done.ok_or_else(not_number)?;
        if tag.full().is_some() {
            let set = tag.set_registers_if(&mut native.asm, 0, NONE, none);
            set.map_err(fail)?;
        }
    } else {
        // The low bits of a number may be outside a range, and `core`
        // converts only to whole types so.
        if range.is_some() {
            return Err(not_number());
        }
        super::ops::emit_convert(&mut native.asm, 0, value, from, to).ok_or_else(not_number)?;
    }
    native.finish(&instance.name).map_err(fail)
}

/// True if `instance` is a `#[cyallo::runtime]` method of `Vec` or `Box`, or
/// `Vec`'s `from_list`, or a `gc` pointer's or `string`'s, which lowering
/// writes itself.
pub(super) fn is_owned_native(types: Types<'_>, def: DefId, self_ty: Option<&CTy>) -> bool {
    cyallo_air::native::is_native(types.program, def)
        && self_ty
            .is_some_and(|t| types.owned(t).is_some() || gc_pointer(t).is_some() || is_string(t))
}

/// The kind of `ty` if it is a `gc` pointer with native methods.
fn gc_pointer(ty: &CTy) -> Option<PointerKind> {
    match ty {
        CTy::Pointer { kind, .. } => match kind {
            PointerKind::Gc
            | PointerKind::WeakGc
            | PointerKind::PinnedGc
            | PointerKind::IndirectGc => Some(*kind),
            PointerKind::FrozenGc
            | PointerKind::Rc
            | PointerKind::WeakRc
            | PointerKind::GcRef
            | PointerKind::FrozenGcRef => None,
        },
        _ => None,
    }
}

/// How a result or parameter reaches a function.
#[derive(Clone, Copy)]
enum Pass {
    /// In registers, from this one.
    Regs(u32),
    /// By address, in this register.
    Addr(u32),
}

/// A native method being written: its signature's registers, the code,
/// and the registers past them to work in.
pub(super) struct Native<'d, 'a, A: MirAlloc> {
    pub(super) driver: &'d mut Driver<'a, A>,
    pub(super) asm: Assembler,
    /// The result's type and how it is passed, then each parameter's.
    sig: Vec<(CTy, Pass)>,
    /// The first register past the signature's.
    next: u32,
    /// How many registers the frame needs so far.
    registers: u32,
}

/// Lowers `instance`, a native method of `Vec(T)` or `Box(T)`.
pub(super) fn lower_native<A: MirAlloc>(
    driver: &mut Driver<'_, A>,
    instance: &Instance,
) -> Result<Function, Failure> {
    let types = driver.types;
    let span = types
        .program
        .file(instance.def.file)
        .hir
        .item(instance.def.item)
        .span;
    let fail = |what| (span, what);
    let self_ty = instance.subst.self_ty.as_ref();
    if self_ty.is_some_and(is_string) {
        let mut native = Native::new(driver, instance).map_err(fail)?;
        match types.name(instance.def).as_str() {
            "from_utf8" => native.string_from_utf8(),
            _ => Err(Unlowered::NoBody(instance.name.clone())),
        }
        .map_err(fail)?;
        return native.finish(&instance.name).map_err(fail);
    }
    if let Some(kind) = self_ty.and_then(gc_pointer) {
        let to_string = matches!(self_ty, Some(CTy::Pointer { inner, .. }) if is_string(inner));
        let mut native = Native::new(driver, instance).map_err(fail)?;
        match (kind, types.name(instance.def).as_str()) {
            (PointerKind::WeakGc, "upgrade") => native.weak_upgrade(),
            (PointerKind::Gc, "pin") => native.gc_pin(),
            (PointerKind::Gc, "indirect") => native.gc_indirect(),
            (PointerKind::PinnedGc, "get") => native.pinned_get(),
            (PointerKind::IndirectGc, "get") => native.indirect_get(),
            (PointerKind::Gc, "to_utf8") if to_string => native.string_to_utf8(),
            (PointerKind::Gc, "is_empty") if to_string => native.string_is_empty(),
            (PointerKind::Gc, "add") if to_string => native.string_add(),
            (PointerKind::Gc, "eq") if to_string => native.string_eq(),
            _ => Err(Unlowered::NoBody(instance.name.clone())),
        }
        .map_err(fail)?;
        return native.finish(&instance.name).map_err(fail);
    }
    let owned = instance
        .subst
        .self_ty
        .as_ref()
        .and_then(|t| types.owned(t))
        .ok_or_else(|| fail(Unlowered::NoBody(instance.name.clone())))?;
    let mut native = Native::new(driver, instance).map_err(fail)?;
    let name = types.name(instance.def);
    match (&owned, name.as_str()) {
        (Owned::Box(held), "new") => native.box_new(held),
        (Owned::Box(held), "get") => native.box_get(held),
        (Owned::Vec(_), "new") => native.vec_new(),
        (Owned::Vec(_), "len") => native.vec_len(),
        (Owned::Vec(item), "push") => native.vec_push(item),
        (Owned::Vec(item), "pop") => native.vec_pop(item),
        (Owned::Vec(item), "get") => native.vec_get(item),
        (Owned::Vec(item), "from_list") => native.vec_from_list(item),
        _ => Err(Unlowered::NoBody(instance.name.clone())),
    }
    .map_err(fail)?;
    native.finish(&instance.name).map_err(fail)
}

impl<'d, 'a, A: MirAlloc> Native<'d, 'a, A> {
    /// Lays out `instance`'s signature, as a body's frame lays it out.
    fn new(driver: &'d mut Driver<'a, A>, instance: &Instance) -> Result<Self, Unlowered> {
        let types = driver.types;
        let mut sig = Vec::new();
        let mut next = 0;
        for ty in native_signature(types, instance.def, &instance.subst) {
            match types.layout(&ty) {
                Ok(scalars) => {
                    sig.push((ty, Pass::Regs(next)));
                    next += to_u32(scalars.len());
                }
                Err(_) => {
                    types.mem(&ty).map_err(Unlowered::Type)?;
                    sig.push((ty, Pass::Addr(next)));
                    next += 1;
                }
            }
        }
        Ok(Self {
            driver,
            asm: Assembler::new(),
            sig,
            next,
            registers: next,
        })
    }

    pub(super) fn types(&self) -> Types<'a> {
        self.driver.types
    }

    /// A register past the signature's to work in, fresh for this method.
    pub(super) fn temp(&mut self) -> u32 {
        let r = self.next;
        self.next += 1;
        self.registers = self.registers.max(self.next);
        r
    }

    /// The register the parameter `index` arrives in (its first).
    pub(super) fn param(&self, index: usize) -> Result<u32, Unlowered> {
        match self.sig.get(index + 1) {
            Some((_, Pass::Regs(r) | Pass::Addr(r))) => Ok(*r),
            None => Err(Unlowered::Callee(CallKind::NativeMethodShape)),
        }
    }

    /// The bytes a value of `ty` takes in memory, as an immediate.
    fn size(&self, ty: &CTy) -> Result<i64, Unlowered> {
        let mem = self.types().mem(ty).map_err(Unlowered::Type)?;
        i64::try_from(mem.size).map_err(|_| Unlowered::TooLarge)
    }

    /// Stores the value parameter `value`, of type `ty`, at `ptr + 0`:
    /// from its registers, or copied from where its address points.
    fn store_value(&mut self, value: usize, ty: &CTy, ptr: u32) -> Result<(), Unlowered> {
        let (_, pass) = self.sig[value + 1];
        match pass {
            Pass::Regs(reg) => {
                let at = Slot {
                    reg,
                    ptr,
                    offset: 0,
                };
                let types = self.types();
                transfer(&mut self.asm, types, at, Dir::Store, ty)
            }
            Pass::Addr(src) => {
                let size = self.size(ty)?;
                self.asm
                    .emit(Op::MemCopy, &[Arg::Reg(ptr), Arg::Reg(src), Arg::Imm(size)]);
                Ok(())
            }
        }
    }

    /// `dst = memory[ptr + offset]`, a word.
    pub(super) fn load_word(&mut self, dst: u32, ptr: u32, offset: i64) {
        self.asm.emit(
            Op::MemLoadI64,
            &[Arg::Reg(dst), Arg::Reg(ptr), Arg::Imm(offset)],
        );
    }

    /// `memory[ptr + offset] = src`, a word.
    fn store_word(&mut self, src: u32, ptr: u32, offset: i64) {
        self.asm.emit(
            Op::MemStoreI64,
            &[Arg::Reg(ptr), Arg::Imm(offset), Arg::Reg(src)],
        );
    }

    /// Emits the write barrier that comes before a write of a value of type
    /// `ty` to `ptr`, and gives what [`Self::barrier_after`] takes once it
    /// is written; none where the value holds nothing the collector
    /// follows.
    fn barrier(&mut self, ptr: u32, ty: &CTy) -> Result<Option<(u32, u32)>, Unlowered> {
        let types = self.types();
        if !types.traced(ty) {
            return Ok(None);
        }
        let index = self.driver.gc_types.index(types, Block::One, ty)?;
        emit_barrier(&mut self.asm, ptr, index);
        Ok(Some((ptr, index)))
    }

    /// Emits the write barrier that follows the write [`Self::barrier`]
    /// came before.
    fn barrier_after(&mut self, barrier: Option<(u32, u32)>) {
        if let Some((at, index)) = barrier {
            emit_barrier(&mut self.asm, at, index);
        }
    }

    /// Jumps to `to` if `cond` is true.
    fn branch_if(&mut self, cond: u32, to: Label) {
        self.asm.emit(Op::BrIf, &[Arg::Reg(cond), Arg::Target(to)]);
    }

    /// `Box::new(value)`: a block of the value's size, the value moved in.
    fn box_new(&mut self, held: &CTy) -> Result<(), Unlowered> {
        let block = self.temp();
        let types = self.types();
        let (op, what) = if types.traced(held) {
            let ty = self.driver.gc_types.index(types, Block::One, held)?;
            (Op::GcAlloc, i64::from(ty))
        } else {
            (Op::HeapAlloc, self.size(held)?)
        };
        self.asm.emit(op, &[Arg::Reg(block), Arg::Imm(what)]);
        self.store_value(0, held, block)?;
        self.asm.emit(Op::MoveReg, &[Arg::Reg(0), Arg::Reg(block)]);
        Ok(())
    }

    /// `b.get()`: the reference a `Box`'s words already are.
    fn box_get(&mut self, held: &CTy) -> Result<(), Unlowered> {
        let boxed = self.param(0)?;
        let words = if unsized_held(held) {
            &FAT_REF[..]
        } else {
            &BOX[..]
        };
        for (i, _) in (0u32..).zip(words) {
            self.load_word(i, boxed, i64::from(i) * WORD);
        }
        Ok(())
    }

    /// `Vec::new()`: no block, nothing held, no room.
    fn vec_new(&mut self) -> Result<(), Unlowered> {
        for (r, word) in (0u32..).zip([NO_BLOCK, 0, 0]) {
            self.asm.load(r, word);
        }
        Ok(())
    }

    /// `v.len()`.
    fn vec_len(&mut self) -> Result<(), Unlowered> {
        let vec = self.param(0)?;
        self.load_word(0, vec, VEC_LEN);
        Ok(())
    }

    /// `v.push(value)`: grows the block when it is full, by
    /// [`GROWTH`] times, then moves the value in after the last item.
    fn vec_push(&mut self, item: &CTy) -> Result<(), Unlowered> {
        let vec = self.param(0)?;
        let stride = self.size(item)?;
        let (len, scratch, at) = (self.temp(), self.temp(), self.temp());
        self.load_word(len, vec, VEC_LEN);
        if stride > 0 {
            let room = self.asm.label();
            let cap = self.temp();
            self.load_word(cap, vec, VEC_CAP);
            self.asm.emit(
                Op::CmpNe,
                &[Arg::Reg(scratch), Arg::Reg(len), Arg::Reg(cap)],
            );
            self.branch_if(scratch, room);
            self.grow(vec, cap, item)?;
            self.asm.bind(room);
            self.load_word(at, vec, VEC_PTR);
            self.asm.emit(
                Op::AddrStep,
                &[Arg::Reg(at), Arg::Reg(at), Arg::Reg(len), Arg::Imm(stride)],
            );
            let barrier = self.barrier(at, item)?;
            self.store_value(1, item, at)?;
            self.barrier_after(barrier);
        }
        self.asm.load(scratch, 1);
        self.asm.emit(
            Op::MathAddU64,
            &[Arg::Reg(len), Arg::Reg(len), Arg::Reg(scratch)],
        );
        self.store_word(len, vec, VEC_LEN);
        Ok(())
    }

    /// Makes room in the full `Vec` at `vec`, whose capacity `cap` holds:
    /// [`FIRST_CAPACITY`] items, or [`GROWTH`] times as many, moving the
    /// items to a block that size.
    fn grow(&mut self, vec: u32, cap: u32, item: &CTy) -> Result<(), Unlowered> {
        let (first, done) = (self.asm.label(), self.asm.label());
        let (factor, ptr) = (self.temp(), self.temp());
        self.branch_if_zero(cap, first);
        self.load_word(ptr, vec, VEC_PTR);
        self.asm.load(factor, GROWTH);
        self.asm.emit(
            Op::MathMulU64,
            &[Arg::Reg(cap), Arg::Reg(cap), Arg::Reg(factor)],
        );
        self.asm.emit(Op::Br, &[Arg::Target(done)]);
        self.asm.bind(first);
        // Zero is no block to resize, which then only allocates.
        self.asm.load(ptr, 0);
        self.asm.load(cap, FIRST_CAPACITY);
        self.asm.bind(done);
        self.resize(ptr, ptr, cap, item)?;
        self.store_word(ptr, vec, VEC_PTR);
        self.store_word(cap, vec, VEC_CAP);
        Ok(())
    }

    /// `dst` = a block for `count` items holding what the block at `ptr`
    /// held, which is freed; a `ptr` of zero is none. Where items are
    /// traced it may collect, so `ptr` must be reached from a parameter.
    fn resize(&mut self, dst: u32, ptr: u32, count: u32, item: &CTy) -> Result<(), Unlowered> {
        let types = self.types();
        if types.traced(item) {
            let ty = self.driver.gc_types.index(types, Block::Run, item)?;
            self.asm.emit(
                Op::GcResize,
                &[
                    Arg::Reg(dst),
                    Arg::Reg(ptr),
                    Arg::Imm(i64::from(ty)),
                    Arg::Reg(count),
                ],
            );
            return Ok(());
        }
        let stride = u64::try_from(self.size(item)?).map_err(|_| Unlowered::TooLarge)?;
        let bytes = self.temp();
        self.asm.load(bytes, stride);
        self.asm.emit(
            Op::MathMulU64,
            &[Arg::Reg(bytes), Arg::Reg(count), Arg::Reg(bytes)],
        );
        self.asm.emit(
            Op::HeapResize,
            &[Arg::Reg(dst), Arg::Reg(ptr), Arg::Reg(bytes)],
        );
        Ok(())
    }

    /// Clears the item at `at` of a traced block, once it is moved out:
    /// the collector reads the whole block, and would keep what the item
    /// holds alive, or free what it owned.
    fn clear(&mut self, at: u32, item: &CTy) -> Result<(), Unlowered> {
        let size = self.size(item)?;
        let zero = self.temp();
        self.asm.load(zero, 0);
        self.store_word(zero, at, 0);
        self.asm.emit(
            Op::MemFill,
            &[Arg::Reg(at), Arg::Imm(WORD), Arg::Imm(size / WORD)],
        );
        Ok(())
    }

    /// Jumps to `to` if `value` is zero.
    pub(super) fn branch_if_zero(&mut self, value: u32, to: Label) {
        let (zero, cond) = (self.temp(), self.temp());
        self.asm.load(zero, 0);
        self.asm.emit(
            Op::CmpEq,
            &[Arg::Reg(cond), Arg::Reg(value), Arg::Reg(zero)],
        );
        self.branch_if(cond, to);
    }

    /// `v.pop()`: `None` when empty, else the last item moved out.
    fn vec_pop(&mut self, item: &CTy) -> Result<(), Unlowered> {
        let vec = self.param(0)?;
        let stride = self.size(item)?;
        let (some, end) = (self.asm.label(), self.asm.label());
        let (len, one, at, tag) = (self.temp(), self.temp(), self.temp(), self.temp());
        let (option, result) = self.sig[0].clone();
        let empty = self.asm.label();
        self.load_word(len, vec, VEC_LEN);
        self.branch_if_zero(len, empty);
        self.asm.emit(Op::Br, &[Arg::Target(some)]);
        self.asm.bind(empty);
        self.set_variant(NONE, tag)?;
        self.asm.emit(Op::Br, &[Arg::Target(end)]);
        self.asm.bind(some);
        self.asm.load(one, 1);
        self.asm.emit(
            Op::MathSubU64,
            &[Arg::Reg(len), Arg::Reg(len), Arg::Reg(one)],
        );
        self.store_word(len, vec, VEC_LEN);
        self.load_word(at, vec, VEC_PTR);
        self.asm.emit(
            Op::AddrStep,
            &[Arg::Reg(at), Arg::Reg(at), Arg::Reg(len), Arg::Imm(stride)],
        );
        // A result in memory may be a place in a `gc` object.
        let moved_to = match result {
            Pass::Addr(dst) => self.barrier(dst, &option)?,
            Pass::Regs(_) => None,
        };
        self.set_variant(SOME, tag)?;
        let types = self.types();
        match result {
            Pass::Regs(first) => {
                let (r, _) = types.payload(&option, SOME).map_err(Unlowered::Type)?;
                let slot = Slot {
                    reg: first + to_u32(r),
                    ptr: at,
                    offset: 0,
                };
                transfer(&mut self.asm, types, slot, Dir::Load, item)?;
            }
            Pass::Addr(dst) => {
                let (offset, _) = types.mem_payload(&option, SOME).map_err(Unlowered::Type)?;
                let offset = imm(offset);
                let to = self.temp();
                self.asm.emit(
                    Op::AddrOffset,
                    &[Arg::Reg(to), Arg::Reg(dst), Arg::Imm(offset)],
                );
                self.asm
                    .emit(Op::MemCopy, &[Arg::Reg(to), Arg::Reg(at), Arg::Imm(stride)]);
            }
        }
        self.barrier_after(moved_to);
        if types.traced(item) {
            // The item leaves the block: after the write nothing is left.
            self.barrier(at, item)?;
            self.clear(at, item)?;
        }
        self.asm.bind(end);
        Ok(())
    }

    /// `w.upgrade()`: `Some` of the `gc` pointer the weak one holds, or
    /// `None` once the collector cleared it (Q60.5). Nothing between the
    /// read and the return collects.
    fn weak_upgrade(&mut self) -> Result<(), Unlowered> {
        let weak = self.param(0)?;
        let end = self.asm.label();
        let held = self.some_register()?;
        let (pointer, temp) = (self.temp(), self.temp());
        self.load_word(pointer, weak, 0);
        self.set_variant(NONE, temp)?;
        self.branch_if_zero(pointer, end);
        // The object may have been about to die: the barrier on the weak
        // word, read as a `gc` pointer, marks it.
        let (option, _) = &self.sig[0];
        let (_, strong) = self
            .types()
            .payload(option, SOME)
            .map_err(Unlowered::Type)?;
        self.barrier(weak, &strong)?;
        self.asm
            .emit(Op::MoveReg, &[Arg::Reg(held), Arg::Reg(pointer)]);
        self.set_variant(SOME, temp)?;
        self.asm.bind(end);
        Ok(())
    }

    /// `x.pin()`: registers the object, and gives the same address.
    fn gc_pin(&mut self) -> Result<(), Unlowered> {
        let ptr = self.param(0)?;
        self.asm.emit(Op::GcPin, &[Arg::Reg(ptr)]);
        self.asm.emit(Op::MoveReg, &[Arg::Reg(0), Arg::Reg(ptr)]);
        Ok(())
    }

    /// `x.indirect()`: a slot of the root table holding the object.
    fn gc_indirect(&mut self) -> Result<(), Unlowered> {
        let ptr = self.param(0)?;
        self.asm.emit(Op::GcRootNew, &[Arg::Reg(0), Arg::Reg(ptr)]);
        Ok(())
    }

    /// `p.get()` on a `pinned gc`: the address it holds.
    fn pinned_get(&mut self) -> Result<(), Unlowered> {
        let pinned = self.param(0)?;
        self.load_word(0, pinned, 0);
        Ok(())
    }

    /// `i.get()` on an `indirect gc`: what its slot of the root table holds.
    fn indirect_get(&mut self) -> Result<(), Unlowered> {
        let indirect = self.param(0)?;
        let index = self.temp();
        self.load_word(index, indirect, 0);
        self.asm
            .emit(Op::GcRootGet, &[Arg::Reg(0), Arg::Reg(index)]);
        Ok(())
    }

    /// Makes the result, an `Option`, its variant `index`, with `temp` a
    /// free register.
    fn set_variant(&mut self, index: u32, temp: u32) -> Result<(), Unlowered> {
        let types = self.types();
        let (option, result) = &self.sig[0];
        let tag = types.tag(option).map_err(Unlowered::Type)?;
        match *result {
            Pass::Regs(first) => tag.set_registers(&mut self.asm, first, index)?,
            Pass::Addr(dst) => tag.set_memory(&mut self.asm, dst, 0, index, temp),
        }
        Ok(())
    }

    /// The first register of what `Some` holds, in a result that is an
    /// `Option` in registers.
    fn some_register(&self) -> Result<u32, Unlowered> {
        let (option, result) = &self.sig[0];
        let Pass::Regs(first) = *result else {
            return Err(Unlowered::Callee(CallKind::NativeMethodShape));
        };
        let (at, _) = self
            .types()
            .payload(option, SOME)
            .map_err(Unlowered::Type)?;
        Ok(first + to_u32(at))
    }

    /// `v.get(index)`: `Some` of a reference to the item, or `None` past
    /// the last.
    fn vec_get(&mut self, item: &CTy) -> Result<(), Unlowered> {
        let (vec, index) = (self.param(0)?, self.param(1)?);
        let stride = self.size(item)?;
        let (inside, end) = (self.asm.label(), self.asm.label());
        let (len, cond) = (self.temp(), self.temp());
        let item = self.some_register()?;
        self.load_word(len, vec, VEC_LEN);
        self.asm.emit(
            Op::CmpLtU64,
            &[Arg::Reg(cond), Arg::Reg(index), Arg::Reg(len)],
        );
        self.branch_if(cond, inside);
        self.set_variant(NONE, cond)?;
        self.asm.emit(Op::Br, &[Arg::Target(end)]);
        self.asm.bind(inside);
        self.load_word(item, vec, VEC_PTR);
        self.asm.emit(
            Op::AddrStep,
            &[
                Arg::Reg(item),
                Arg::Reg(item),
                Arg::Reg(index),
                Arg::Imm(stride),
            ],
        );
        self.set_variant(SOME, cond)?;
        self.asm.bind(end);
        Ok(())
    }

    /// `Vec::[a, b, c]`: the array's items moved into a block that holds
    /// exactly them.
    fn vec_from_list(&mut self, item: &CTy) -> Result<(), Unlowered> {
        let array = self.param(0)?;
        let len = match self.sig.get(1) {
            Some((CTy::Array { len: Some(n), .. }, _)) => *n,
            _ => return Err(Unlowered::Callee(CallKind::NativeMethodShape)),
        };
        let stride = u64::try_from(self.size(item)?).map_err(|_| Unlowered::TooLarge)?;
        let bytes = len.checked_mul(stride).ok_or(Unlowered::TooLarge)?;
        let [ptr, length, cap] = [0, 1, 2];
        if bytes == 0 {
            self.asm.load(ptr, NO_BLOCK);
        } else {
            let bytes = i64::try_from(bytes).map_err(|_| Unlowered::TooLarge)?;
            self.asm.load(length, 0);
            self.asm.load(cap, len);
            self.resize(ptr, length, cap, item)?;
            self.asm.emit(
                Op::MemCopy,
                &[Arg::Reg(ptr), Arg::Reg(array), Arg::Imm(bytes)],
            );
        }
        self.asm.load(length, len);
        // A block of zero bytes is none: nothing to free.
        self.asm.load(cap, if bytes == 0 { 0 } else { len });
        Ok(())
    }

    /// The function written.
    fn finish(mut self, name: &str) -> Result<Function, Unlowered> {
        self.asm.emit(Op::BrRet, &[]);
        let types = self.types();
        let mut registers = Vec::new();
        let mut indirect_result = 0;
        for (i, (ty, pass)) in self.sig.iter().enumerate() {
            match *pass {
                Pass::Regs(first) => types
                    .trace_regs(ty, first, &mut registers)
                    .map_err(Unlowered::Type)?,
                Pass::Addr(r) => {
                    registers.push(Trace::Addr(r));
                    if i == 0 {
                        indirect_result =
                            u32::try_from(self.size(ty)?).map_err(|_| Unlowered::TooLarge)?;
                    }
                }
            }
        }
        let width = |pass: &Pass, ty: &CTy| match pass {
            Pass::Regs(_) => types.layout(ty).map(|s| to_u32(s.len())),
            Pass::Addr(_) => Ok(1),
        };
        let mut widths = Vec::with_capacity(self.sig.len());
        for (ty, pass) in &self.sig {
            widths.push(width(pass, ty).map_err(Unlowered::Type)?);
        }
        let returns = widths.first().copied().unwrap_or(0);
        let params = widths.iter().skip(1).sum();
        let code = self.asm.finish().map_err(Unlowered::Encode)?;
        Ok(Function {
            name: name.to_owned(),
            code: code.bytes.into_boxed_slice(),
            registers: self.registers,
            returns,
            params,
            area: 0,
            indirect_result,
            constants: code.constants.into_boxed_slice(),
            tables: code.tables.into_boxed_slice(),
            feedback_slots: 0,
            locations: code.locations.into_boxed_slice(),
            locals: Box::new([]),
            area_locals: Box::new([]),
            // It makes no call, so only what arrives needs tracing.
            stack_maps: StackMaps {
                registers: registers.into_boxed_slice(),
                ..StackMaps::default()
            },
        })
    }
}
