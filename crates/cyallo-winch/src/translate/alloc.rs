//! `gc.alloc` for a small object, as the interpreter's heap does it (Q60),
//! and `gc.barrier`.
//!
//! Native code takes a block from its size class's free list, or the next
//! one of the class's open page, and leaves the heap as the interpreter
//! would have. Whatever takes more is the interpreter's: a collection that
//! is due, a new page, a large object. All of that is known before
//! anything changes, so native code then leaves before the instruction.

use std::mem::offset_of;

use cyallo_bytecode::GC_HEADER;

use super::emit::Translator;
use super::{CompileError, Context, Exit};
use crate::isa::reg::Reg;
use crate::masm::{Imm, IntCmpKind, MacroAssembler, OperandSize, ShiftKind};

use IntCmpKind::{Eq, GtU, LeU, Ne};
use OperandSize::{S8, S64};

/// The bytes of a word, which free blocks are linked by and cleared in.
const WORD: u32 = 8;

/// The most words cleared one by one rather than in a loop.
const UNROLLED: u32 = 16;

/// How the interpreter's heap lays out pages of small blocks. A page
/// starts at a multiple of its length, a power of two. Past its blocks is
/// a word saying how many of its bytes were handed out at least once, and
/// from [`Self::states`] past them a byte for each chunk, holding the
/// state of the block that starts there.
#[derive(Clone, Copy, Debug)]
pub struct GcHeap {
    /// The bytes of blocks a page has.
    pub page: u32,
    /// The bytes of a chunk, a power of two.
    pub chunk: u32,
    /// Where the state bytes start, past the blocks.
    pub states: u32,
    /// The size of each class's blocks, ascending.
    pub classes: &'static [usize],
}

impl<M: MacroAssembler> Translator<'_, '_, M> {
    /// `gc.alloc`: a new object of the module's `gc` type `ty`, its
    /// payload's address in the frame's register `dst`.
    pub(super) fn gc_alloc(&mut self, dst: u32, ty: u32) -> Result<(), CompileError> {
        let payload = self.source.module.gc_types[ty as usize].size;
        let size = u64::from(GC_HEADER) + u64::from(payload);
        let small = self.options.gc.and_then(|heap| {
            let fits = |&(_, &block): &(usize, &usize)| block as u64 >= size;
            let (class, &block) = heap.classes.iter().enumerate().find(fits)?;
            Some((heap, class as u32 * WORD, block as u32))
        });
        let Some((heap, class, block)) = small else {
            return self.leave(Exit::Unsupported);
        };
        let out = self.exit(Exit::Unsupported)?;

        let after = self.field(offset_of!(Context, gc_since))?;
        let size = self.constant(size)?;
        self.add(after, size)?;
        let threshold = self.field(offset_of!(Context, gc_threshold))?;
        self.jump_if(GtU, after, threshold, out)?;
        for reg in [after, size, threshold] {
            self.free(reg);
        }

        let fresh = self.masm.get_label()?;
        let taken = self.masm.get_label()?;
        let zero = self.constant(0)?;
        let free = self.field(offset_of!(Context, gc_free))?;
        let at = self.load_at(free, class, S64)?;
        self.jump_if(Eq, at, zero, fresh)?;
        let next = self.load_at(at, 0, S64)?;
        self.store_at(free, class, next, S64)?;
        self.free(next);
        self.free(free);
        self.clear(at, block, zero)?;
        self.masm.jmp(taken)?;

        // A block never handed out is zero already.
        self.masm.bind(fresh)?;
        let open = self.field(offset_of!(Context, gc_open))?;
        self.mov_from(at, open, class)?;
        self.jump_if(Eq, at, zero, out)?;
        let used = self.load_at(at, heap.page, S64)?;
        let start = self.reg()?;
        self.mov(start, at)?;
        self.add(at, used)?;
        let by = self.constant(u64::from(block))?;
        self.add(used, by)?;
        self.store_at(start, heap.page, used, S64)?;
        self.free(start);
        // Closed if it has no room for another.
        self.add(used, by)?;
        self.free(by);
        let page = self.constant(u64::from(heap.page))?;
        self.jump_if(LeU, used, page, taken)?;
        self.store_at(open, class, zero, S64)?;
        for reg in [open, used, page, zero] {
            self.free(reg);
        }

        self.masm.bind(taken)?;
        self.set_state(at, heap)?;
        let header = self.constant(u64::from(ty))?;
        self.store_at(at, 0, header, S64)?;
        self.free(header);
        let since = self.field(offset_of!(Context, gc_since))?;
        let by = self.constant(u64::from(block))?;
        self.add(since, by)?;
        self.set_field(offset_of!(Context, gc_since), since)?;
        let header = self.constant(u64::from(GC_HEADER))?;
        self.add(at, header)?;
        self.write(dst, at)
    }

    /// `gc.barrier`: nothing unless a cycle is marking, when the
    /// interpreter runs it (Q60.7).
    pub(super) fn gc_barrier(&mut self) -> Result<(), CompileError> {
        let out = self.exit(Exit::Unsupported)?;
        let marking = self.field(offset_of!(Context, gc_marking))?;
        let zero = self.constant(0)?;
        self.jump_if(Ne, marking, zero, out)?;
        self.free(marking);
        self.free(zero);
        Ok(())
    }

    /// Marks the block at `at` as a new `gc` one.
    fn set_state(&mut self, at: Reg, heap: GcHeap) -> Result<(), CompileError> {
        let chunk = self.reg()?;
        self.mov(chunk, at)?;
        let within = self.constant(u64::from(heap.page) - 1)?;
        self.and(chunk, within)?;
        self.free(within);
        let state = self.reg()?;
        self.mov(state, at)?;
        self.sub(state, chunk)?;
        let shift = Imm::i64(i64::from(heap.chunk.trailing_zeros()));
        self.masm
            .shift_ir(Self::to(chunk), shift, chunk, ShiftKind::ShrU, S64)?;
        self.add(state, chunk)?;
        self.free(chunk);
        let born = self.field(offset_of!(Context, gc_born))?;
        self.store_at(state, heap.page + heap.states, born, S8)?;
        self.free(born);
        self.free(state);
        Ok(())
    }

    /// Clears the `bytes` bytes at `at`, whole words, `zero` holding 0.
    fn clear(&mut self, at: Reg, bytes: u32, zero: Reg) -> Result<(), CompileError> {
        if bytes / WORD <= UNROLLED {
            for word in 0..bytes / WORD {
                self.store_at(at, word * WORD, zero, S64)?;
            }
            return Ok(());
        }
        let to = self.reg()?;
        self.mov(to, at)?;
        let end = self.constant(u64::from(bytes))?;
        self.add(end, at)?;
        let by = self.constant(u64::from(WORD))?;
        let top = self.masm.get_label()?;
        self.masm.bind(top)?;
        self.store_at(to, 0, zero, S64)?;
        self.add(to, by)?;
        self.jump_if(Ne, to, end, top)?;
        for reg in [to, end, by] {
            self.free(reg);
        }
        Ok(())
    }

    /// `dst` = the word at `base + offset`.
    fn mov_from(&mut self, dst: Reg, base: Reg, offset: u32) -> Result<(), CompileError> {
        let from = self.masm.address_at_reg(base, offset)?;
        self.masm.load(from, Self::to(dst), S64)?;
        Ok(())
    }
}
