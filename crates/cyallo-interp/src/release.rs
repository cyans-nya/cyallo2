//! Freeing what dead `gc` objects own outside the `gc` heap (Q60.10).
//!
//! No destructor runs for a `gc` object, but a `Vec(i64)`'s buffer in one
//! belongs to nothing else, so it goes with the object. The module lists
//! what a value of each type owns, and this walks the lists: a buffer's or
//! a box's block once what it holds is gone through, one count of an `rc`
//! value or a big `Int`, the registration of a root. A user's `Drop` is not
//! run, not even for an `rc` value whose last owner this was: only its
//! memory is freed.
//!
//! It runs once marking is done and before anything dead is freed, so a
//! dead object can still be read. Blocks are freed last, as freeing one
//! writes to it.

use cyallo_bytecode::{GC_HEADER, Owned, SLOT_BYTES};

use crate::collect::{Payload, count, header};
use crate::cx::Cx;
use crate::slots::{Slots, Strength, walk};
use crate::{bigint, cx::RC_HEADER};

/// The bytes in a word.
const WORD: usize = SLOT_BYTES as usize;

impl Cx<'_> {
    /// Frees what the dead blocks own, noting each block freed in
    /// `swept`.
    pub(crate) fn release_dead(&mut self) {
        let module = self.module();
        let mut work = std::mem::take(&mut self.collector.owned);
        let mut freed = std::mem::take(&mut self.collector.swept);
        let first = freed.len();
        for i in 0..self.heap.dead().len() {
            let start = self.heap.dead()[i];
            let ty = &module.gc_types[header(start)];
            if module.owned[ty.owned as usize].is_empty() {
                continue;
            }
            for item in 0..count(start, ty) {
                let at = start + GC_HEADER as usize + item * ty.size as usize;
                work.push((at, ty.owned));
                while let Some((at, list)) = work.pop() {
                    let mut value = Payload {
                        start: at,
                        len: usize::MAX,
                    };
                    let list = &module.owned[list as usize];
                    walk(list, 0, &mut value, &mut |value, slot, held| {
                        let Strength::Owned(owned) = held else {
                            unreachable!("a list of owned memory names only that");
                        };
                        let word = |i: usize| value.get(slot + i * WORD).unwrap_or(0);
                        self.free_owned(owned, word, &mut work, &mut freed);
                    });
                }
            }
        }
        for &block in &freed[first..] {
            let done = self.heap.free(block as u64);
            debug_assert!(done.is_ok(), "a dead object owned a live block");
        }
        self.collector.owned = work;
        self.collector.swept = freed;
    }

    /// Frees what a dead value owns through a slot, whose words `word`
    /// reads: blocks go to `freed`, and what they hold to `work`.
    fn free_owned(
        &mut self,
        owned: Owned,
        word: impl Fn(usize) -> u64,
        work: &mut impl Extend<(usize, u32)>,
        freed: &mut impl Extend<usize>,
    ) {
        let module = self.module();
        let holds = |list: u32| !module.owned[list as usize].is_empty();
        let value = word(0);
        // Moved out of, or a routine value that captured nothing.
        if value == 0 {
            return;
        }
        let at = value as usize;
        let done = match owned {
            // It holds nothing else, so its block may go at once.
            Owned::Int => bigint::release(self, value),
            Owned::Box { held } => {
                work.extend(holds(held).then_some((at, held)));
                freed.extend([at]);
                Ok(())
            }
            Owned::Vec { stride, items } => {
                let (len, capacity) = (word(1) as usize, word(2));
                if capacity != 0 {
                    if holds(items) {
                        work.extend((0..len).map(|i| (at + i * stride as usize, items)));
                    }
                    freed.extend([at]);
                }
                Ok(())
            }
            Owned::Rc { held, traced } => {
                let start = at - (RC_HEADER as usize);
                // A dead one is freed by its own type's list.
                if traced
                    && self
                        .heap
                        .gc_block(value)
                        .is_none_or(|b| self.heap.is_dead(b))
                {
                    return;
                }
                self.release(value).map(|last| {
                    // One the collector kept though no owner is left was
                    // reached by a stale register: it dies in a later cycle.
                    if last && !traced {
                        work.extend(holds(held).then_some((at, held)));
                        freed.extend([start]);
                    }
                })
            }
            Owned::Pin => self.gc_unpin(value),
            Owned::Routine => {
                let captures = module.captures[word(1) as usize];
                work.extend(holds(captures).then_some((at, captures)));
                freed.extend([at]);
                Ok(())
            }
            Owned::Root => self.gc_root_free(value),
        };
        debug_assert!(done.is_ok(), "a dead object owned what was given back");
    }
}
