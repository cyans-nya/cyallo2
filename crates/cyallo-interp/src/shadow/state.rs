//! What shadow mode knows of memory: for each byte whether it is live,
//! moved out of or dead, the tag of the reference stored in it, and its
//! stack of borrows (a simplified Stacked Borrows, after Miri).
//!
//! Direct naming of a local, or a raw address with no tag, is the *owner*,
//! at the bottom of every stack. A reference made by `shadow.borrow` has a
//! tag, and its item is pushed on the stack of each byte it covers.
//!
//! - A **write** through a tag needs its item to be mutable (or a
//!   two-phase one, which the write starts) and drops every item above it;
//!   a write by the owner drops them all.
//! - A **read** through a tag needs its item to be there, and drops the
//!   mutable items above it; the owner's read drops the mutable ones.
//!   Shared items, and two-phase ones not started, stay.
//! - A tag whose item is gone is *invalidated*: using it is a violation.

use std::collections::BTreeMap;
use std::num::NonZeroU32;

use super::{Unmodelled, Unsound};

/// A reference's identity: what its items on the stacks are called.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Tag(NonZeroU32);

/// Where the tags come from.
#[derive(Debug)]
pub(super) struct Tags {
    next: NonZeroU32,
}

impl Default for Tags {
    fn default() -> Self {
        Self {
            next: NonZeroU32::MIN,
        }
    }
}

impl Tags {
    /// A tag no other has; none is left after `u32::MAX` borrows in a run,
    /// which the shadow can't tell apart any more.
    pub(super) fn mint(&mut self) -> Result<Tag, Unsound> {
        let tag = Tag(self.next);
        self.next = self
            .next
            .checked_add(1)
            .ok_or(Unsound::Unmodelled(Unmodelled::Borrows))?;
        Ok(tag)
    }
}

/// Whether a register or a byte holds a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Liveness {
    /// It does, or was never touched.
    Live,
    /// Its value was moved out.
    Moved,
    /// Its storage ended, or was freed.
    Dead,
}

impl Liveness {
    /// What a value built from parts is: the worst of them.
    pub(super) fn worst(self, other: Self) -> Self {
        self.max(other)
    }
}

/// What an item on a stack allows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Perm {
    /// Reads.
    Shared,
    /// Reads and writes.
    Mutable,
    /// A two-phase borrow not yet written through: reads, until a write
    /// starts it.
    Reserved,
}

#[derive(Clone, Copy, Debug)]
struct Item {
    tag: Tag,
    perm: Perm,
}

/// What a reader or a writer does to a byte.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Read,
    Write,
}

/// Where memory is, for what a violation is called.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Region {
    /// A frame area: its storage ends with its locals.
    Frame,
    /// A heap block: it ends when freed.
    Heap,
}

/// One byte of memory.
#[derive(Clone, Debug)]
pub(super) struct Cell {
    pub(super) state: Liveness,
    /// The tag of the reference stored here, if a reference's first byte.
    pub(super) tag: Option<Tag>,
    stack: Vec<Item>,
}

impl Cell {
    fn new(state: Liveness) -> Self {
        Self {
            state,
            tag: None,
            stack: Vec::new(),
        }
    }

    /// Sets what it holds, with no borrow of it left.
    pub(super) fn reset(&mut self, state: Liveness) {
        self.state = state;
        self.tag = None;
        self.stack.clear();
    }

    fn find(&self, tag: Tag) -> Result<usize, Unsound> {
        self.stack
            .iter()
            .position(|item| item.tag == tag)
            .ok_or(Unsound::InvalidatedBorrow)
    }

    /// A read through `via`, or by the owner.
    fn read(&mut self, via: Option<Tag>) -> Result<(), Unsound> {
        let above = match via {
            Some(tag) => self.find(tag)? + 1,
            None => 0,
        };
        let mut index = 0;
        self.stack.retain(|item| {
            index += 1;
            index <= above || item.perm != Perm::Mutable
        });
        Ok(())
    }

    /// A write through `via`, or by the owner.
    fn write(&mut self, via: Option<Tag>) -> Result<(), Unsound> {
        let Some(tag) = via else {
            self.stack.clear();
            return Ok(());
        };
        let at = self.find(tag)?;
        match self.stack[at].perm {
            Perm::Shared => return Err(Unsound::WriteThroughShared),
            Perm::Reserved => self.stack[at].perm = Perm::Mutable,
            Perm::Mutable => {}
        }
        self.stack.truncate(at + 1);
        Ok(())
    }

    fn push(&mut self, tag: Tag, perm: Perm) {
        self.stack.push(Item { tag, perm });
    }
}

/// What a borrow is made as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Borrow {
    Shared,
    Mutable,
    TwoPhase,
}

/// An access to `cells` through `via`: what it needs of them, and what it
/// does to their stacks. A byte that is dead is a violation to a reference
/// and to anything in a heap block; the owner of a frame's byte may write
/// it again (its storage begins), and read it as a value to be moved on,
/// not used. Moving out of a byte is a write (`shadow.move`), so a
/// reference to what was moved is invalidated rather than read.
pub(super) fn access(
    cells: &mut [Cell],
    region: Region,
    kind: Kind,
    via: Option<Tag>,
) -> Result<(), Unsound> {
    check_alive(cells, region, via)?;
    for cell in cells {
        match kind {
            Kind::Read => cell.read(via)?,
            Kind::Write => cell.write(via)?,
        }
    }
    Ok(())
}

/// Fails if `cells` are storage that ended, to a reference or on the heap.
fn check_alive(cells: &[Cell], region: Region, via: Option<Tag>) -> Result<(), Unsound> {
    match (region, via) {
        (Region::Heap, _) if cells.iter().any(|c| c.state == Liveness::Dead) => {
            Err(Unsound::UseAfterFree)
        }
        // Part of a local may be dead from an earlier life, as an enum's
        // payload its tag doesn't use: it is the whole that matters.
        (Region::Frame, Some(_))
            if !cells.is_empty() && cells.iter().all(|c| c.state == Liveness::Dead) =>
        {
            Err(Unsound::UseAfterStorageEnd)
        }
        _ => Ok(()),
    }
}

/// A new borrow of `cells`, derived from `via`, with `tag`: an access by
/// its parent (a write for `&mut`, a read otherwise), then its item on top.
/// What is moved out of is no borrow's to take.
pub(super) fn borrow(
    cells: &mut [Cell],
    region: Region,
    via: Option<Tag>,
    tag: Tag,
    how: Borrow,
) -> Result<(), Unsound> {
    if !cells.is_empty() && cells.iter().all(|c| c.state == Liveness::Moved) {
        return Err(Unsound::UseAfterMove);
    }
    // A local not written yet is the owner's to borrow.
    check_alive(cells, region, via)?;
    let (kind, perm) = match how {
        Borrow::Shared => (Kind::Read, Perm::Shared),
        Borrow::Mutable => (Kind::Write, Perm::Mutable),
        Borrow::TwoPhase => (Kind::Read, Perm::Reserved),
    };
    for cell in cells {
        match kind {
            Kind::Read => cell.read(via)?,
            Kind::Write => cell.write(via)?,
        }
        cell.push(tag, perm);
    }
    Ok(())
}

/// A heap block: its bytes, and whether it is still allocated.
#[derive(Debug)]
struct Block {
    cells: Vec<Cell>,
    live: bool,
}

/// Every byte shadow mode follows: the frame block, by offset in it since
/// it moves when it grows, and each heap block, by its address.
#[derive(Debug, Default)]
pub(super) struct Memory {
    frame: Vec<Cell>,
    blocks: BTreeMap<u64, Block>,
}

impl Memory {
    /// The `len` bytes at offset `offset` of the frame block, or at
    /// `address` if that isn't in it, and where they are; `None` where
    /// shadow mode follows nothing (the module's data, a big `Int`'s
    /// digits).
    pub(super) fn span(
        &mut self,
        frame: Option<usize>,
        address: u64,
        len: usize,
    ) -> Option<(&mut [Cell], Region)> {
        if let Some(offset) = frame {
            let end = offset.checked_add(len)?;
            if self.frame.len() < end {
                self.frame.resize_with(end, || Cell::new(Liveness::Live));
            }
            return Some((&mut self.frame[offset..end], Region::Frame));
        }
        let (&base, block) = self.blocks.range_mut(..=address).next_back()?;
        let from = usize::try_from(address - base).ok()?;
        let end = from.checked_add(len)?;
        let cells = block.cells.get_mut(from..end)?;
        Some((cells, Region::Heap))
    }

    /// A frame area begins or ends: its bytes are `state`, fresh and
    /// untouched or dead, with no borrow left.
    pub(super) fn reset_area(&mut self, from: usize, len: usize, state: Liveness) {
        let end = from + len;
        if self.frame.len() < end {
            self.frame.resize_with(end, || Cell::new(Liveness::Live));
        }
        self.frame[from..end]
            .iter_mut()
            .for_each(|c| c.reset(state));
    }

    /// A new heap block at `address`, of `len` bytes, the first `kept`
    /// of them as `old` says and the rest live.
    pub(super) fn alloc(&mut self, address: u64, len: usize, old: &[(Liveness, Option<Tag>)]) {
        let cells = (0..len)
            .map(|i| match old.get(i) {
                Some(&(state, tag)) => Cell {
                    state,
                    tag,
                    stack: Vec::new(),
                },
                None => Cell::new(Liveness::Live),
            })
            .collect();
        self.blocks.insert(address, Block { cells, live: true });
    }

    /// The block at `address`, if it is one's start: whether it is still
    /// allocated, and its cells.
    pub(super) fn block(&mut self, address: u64) -> Option<(bool, &mut [Cell])> {
        let block = self.blocks.get_mut(&address)?;
        Some((block.live, &mut block.cells))
    }

    /// The block at `address` is freed: its bytes are dead.
    pub(super) fn free(&mut self, address: u64) {
        if let Some(block) = self.blocks.get_mut(&address) {
            block.live = false;
            block.cells.iter_mut().for_each(|c| c.reset(Liveness::Dead));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cells(n: usize) -> Vec<Cell> {
        (0..n).map(|_| Cell::new(Liveness::Live)).collect()
    }

    #[test]
    fn a_write_by_the_owner_invalidates_every_borrow() {
        let mut tags = Tags::default();
        let mut x = cells(1);
        let (a, b) = (tags.mint().unwrap(), tags.mint().unwrap());
        borrow(&mut x, Region::Frame, None, a, Borrow::Shared).unwrap();
        borrow(&mut x, Region::Frame, None, b, Borrow::Mutable).unwrap();
        access(&mut x, Region::Frame, Kind::Write, None).unwrap();
        for tag in [a, b] {
            let read = access(&mut x, Region::Frame, Kind::Read, Some(tag));
            assert_eq!(read, Err(Unsound::InvalidatedBorrow));
        }
    }

    #[test]
    fn a_read_by_the_owner_drops_mutable_borrows_and_keeps_the_others() {
        let mut tags = Tags::default();
        let mut x = cells(1);
        let (shared, two_phase, unique) = (
            tags.mint().unwrap(),
            tags.mint().unwrap(),
            tags.mint().unwrap(),
        );
        borrow(&mut x, Region::Frame, None, shared, Borrow::Shared).unwrap();
        borrow(&mut x, Region::Frame, None, two_phase, Borrow::TwoPhase).unwrap();
        access(&mut x, Region::Frame, Kind::Read, None).unwrap();
        for tag in [shared, two_phase] {
            assert!(access(&mut x, Region::Frame, Kind::Read, Some(tag)).is_ok());
        }
        // A mutable borrow is a write by its parent: nothing above it stays.
        borrow(&mut x, Region::Frame, None, unique, Borrow::Mutable).unwrap();
        for tag in [shared, two_phase] {
            let read = access(&mut x, Region::Frame, Kind::Read, Some(tag));
            assert_eq!(read, Err(Unsound::InvalidatedBorrow));
        }
        access(&mut x, Region::Frame, Kind::Read, None).unwrap();
        let read = access(&mut x, Region::Frame, Kind::Read, Some(unique));
        assert_eq!(read, Err(Unsound::InvalidatedBorrow));
    }

    #[test]
    fn a_shared_borrow_survives_the_owner_s_read() {
        let mut tags = Tags::default();
        let mut x = cells(1);
        let shared = tags.mint().unwrap();
        borrow(&mut x, Region::Frame, None, shared, Borrow::Shared).unwrap();
        access(&mut x, Region::Frame, Kind::Read, None).unwrap();
        access(&mut x, Region::Frame, Kind::Read, Some(shared)).unwrap();
        assert_eq!(
            access(&mut x, Region::Frame, Kind::Write, Some(shared)),
            Err(Unsound::WriteThroughShared)
        );
    }

    #[test]
    fn a_two_phase_borrow_reads_until_its_first_write() {
        let mut tags = Tags::default();
        let mut x = cells(1);
        let (two_phase, shared) = (tags.mint().unwrap(), tags.mint().unwrap());
        borrow(&mut x, Region::Frame, None, two_phase, Borrow::TwoPhase).unwrap();
        // `v.push(v.len())`: a read of the owner in between.
        borrow(&mut x, Region::Frame, None, shared, Borrow::Shared).unwrap();
        access(&mut x, Region::Frame, Kind::Read, Some(shared)).unwrap();
        access(&mut x, Region::Frame, Kind::Write, Some(two_phase)).unwrap();
        // The write started it and dropped the shared borrow above it.
        assert_eq!(
            access(&mut x, Region::Frame, Kind::Read, Some(shared)),
            Err(Unsound::InvalidatedBorrow)
        );
        access(&mut x, Region::Frame, Kind::Write, Some(two_phase)).unwrap();
    }

    #[test]
    fn a_write_by_the_owner_ends_a_two_phase_borrow_not_started() {
        let mut tags = Tags::default();
        let mut x = cells(1);
        let two_phase = tags.mint().unwrap();
        borrow(&mut x, Region::Frame, None, two_phase, Borrow::TwoPhase).unwrap();
        access(&mut x, Region::Frame, Kind::Write, None).unwrap();
        assert_eq!(
            access(&mut x, Region::Frame, Kind::Write, Some(two_phase)),
            Err(Unsound::InvalidatedBorrow)
        );
    }

    #[test]
    fn dead_storage_is_for_the_owner_alone_in_a_frame_and_nobody_s_on_the_heap() {
        let mut tags = Tags::default();
        let tag = tags.mint().unwrap();
        let mut dead = vec![Cell::new(Liveness::Dead)];
        assert!(access(&mut dead, Region::Frame, Kind::Write, None).is_ok());
        assert_eq!(
            access(&mut dead, Region::Frame, Kind::Read, Some(tag)),
            Err(Unsound::UseAfterStorageEnd)
        );
        assert_eq!(
            access(&mut dead, Region::Heap, Kind::Read, None),
            Err(Unsound::UseAfterFree)
        );
    }

    #[test]
    fn a_borrow_of_what_was_moved_out_is_no_borrow() {
        let mut tags = Tags::default();
        let mut x = cells(2);
        x.iter_mut().for_each(|c| c.state = Liveness::Moved);
        assert_eq!(
            borrow(
                &mut x,
                Region::Frame,
                None,
                tags.mint().unwrap(),
                Borrow::Shared
            ),
            Err(Unsound::UseAfterMove)
        );
        // Part of it, as an enum's unused payload, may be.
        x[1].state = Liveness::Live;
        assert!(
            borrow(
                &mut x,
                Region::Frame,
                None,
                tags.mint().unwrap(),
                Borrow::Shared
            )
            .is_ok()
        );
    }

    #[test]
    fn heap_blocks_are_found_by_address_and_end_when_freed() {
        let mut memory = Memory::default();
        memory.alloc(0x1000, 16, &[]);
        assert!(memory.span(None, 0x1008, 8).is_some());
        assert!(memory.span(None, 0x1008, 9).is_none());
        assert!(memory.span(None, 0x2000, 1).is_none());
        memory.free(0x1000);
        let (cells, region) = memory.span(None, 0x1008, 8).unwrap();
        assert_eq!(
            access(cells, region, Kind::Read, None),
            Err(Unsound::UseAfterFree)
        );
    }
}
