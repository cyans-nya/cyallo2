//! Where an enum's value says which variant it is, and the only code that
//! reads or writes it (Q61.7).
//!
//! Most enums have a tag: their variant's position, in their first
//! register, and first in memory, with the payload after it. One where a
//! single variant holds something, with enough values it can't be, has
//! none: it is that payload, and each other variant is one of those
//! values. So nothing else may assume where a tag is, or that there is
//! one.

use super::cty::{CTy, Types};
use super::layout::{Scalar, TAG, Unlaid};
use super::place::{Loc, imm, load_scalar, store_scalar};
use super::unused::{Unused, Used};
use super::{CallKind, Unlowered};
use crate::encode::{Arg, Assembler};
use crate::module::Trace;
use crate::op::Op;

/// Where an enum says which variant it is, and how.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tag {
    /// Its register, from the value's first; `None` for a value that holds
    /// an array, which is only ever in memory.
    pub(super) register: Option<u32>,
    /// Its byte, from the value's start in memory.
    pub offset: u64,
    /// How it is held.
    pub scalar: Scalar,
    held: Held,
}

/// How an enum says which variant it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Held {
    /// By a tag of its own: the variant's position.
    Own,
    /// By a part of variant `full`'s payload: a value used there is that
    /// variant, and an unused one another.
    InPayload {
        full: u32,
        /// How many other variants there are.
        others: u32,
        /// The values the payload has there.
        used: Used,
        /// What the enum itself leaves unused, for one around it.
        left: Unused,
    },
}

/// The tags worked out so far, by enum type; `None` for one being worked
/// out, which a type that holds itself asks for again.
pub(super) type Tags = std::cell::RefCell<std::collections::HashMap<CTy, Option<Tag>>>;

impl Types<'_> {
    /// Where a value of the enum type `ty` says which variant it is.
    pub fn tag(&self, ty: &CTy) -> Result<Tag, Unlaid> {
        self.tag_at(ty, 0)
    }

    pub(super) fn tag_at(&self, ty: &CTy, depth: u32) -> Result<Tag, Unlaid> {
        if let Some(known) = self.layouts.tags.borrow().get(ty) {
            return known.ok_or_else(|| self.unlaid(ty));
        }
        // Once per distinct enum type.
        self.layouts.tags.borrow_mut().insert(ty.clone(), None);
        let found = self.find_tag(ty, depth);
        let mut tags = self.layouts.tags.borrow_mut();
        match &found {
            Ok(tag) => tags.insert(ty.clone(), Some(*tag)),
            // Asked again once what it needs is known.
            Err(_) => tags.remove(ty),
        };
        found
    }

    fn find_tag(&self, ty: &CTy, depth: u32) -> Result<Tag, Unlaid> {
        let own = Tag {
            register: Some(0),
            offset: 0,
            scalar: TAG,
            held: Held::Own,
        };
        let Some(CTy::Enum(variants)) = self.expand(ty) else {
            return Err(self.unlaid(ty));
        };
        let mut full = None;
        for (index, (_, payload)) in (0u32..).zip(variants.iter()) {
            let Some(payload) = payload else { continue };
            if self.mem_at(payload, depth + 1)?.size == 0 {
                continue;
            }
            if full.replace((index, payload)).is_some() {
                return Ok(own);
            }
        }
        let Some((full, payload)) = full else {
            return Ok(own);
        };
        let others = u32::try_from(variants.len() - 1).map_err(|_| self.unlaid(ty))?;
        let Some(unused) = self.unused_at(payload, depth + 1)? else {
            return Ok(own);
        };
        let Some(left) = unused.with(others) else {
            return Ok(own);
        };
        Ok(Tag {
            register: unused.register,
            offset: unused.offset,
            scalar: unused.used.scalar,
            held: Held::InPayload {
                full,
                others,
                used: unused.used,
                left,
            },
        })
    }
}

impl Tag {
    /// The variant whose payload the whole value is, if the enum has no
    /// tag of its own.
    pub fn full(self) -> Option<u32> {
        match self.held {
            Held::Own => None,
            Held::InPayload { full, .. } => Some(full),
        }
    }

    /// The part of the enum with values it can't be, for one around it. A
    /// tag of its own is left alone (Q61.7).
    pub(super) fn left(self) -> Option<Unused> {
        match self.held {
            Held::Own => None,
            Held::InPayload { left, .. } => Some(left),
        }
    }

    /// Its register, from the value's first.
    pub fn in_register(self) -> Result<u32, Unlowered> {
        self.register.ok_or(Unlowered::Place)
    }

    /// The register of a tag of its own, for code that computes a
    /// variant's position there.
    pub(super) fn own_register(self) -> Result<u32, Unlowered> {
        match self.held {
            Held::Own => self.in_register(),
            Held::InPayload { .. } => Err(Unlowered::Callee(CallKind::NativeMethodShape)),
        }
    }

    /// What it holds for variant `index`; `None` for the one whose own
    /// payload says so.
    pub(super) fn value(self, index: u32) -> Option<u64> {
        match self.held {
            Held::Own => Some(u64::from(index)),
            Held::InPayload { full, used, .. } => match index.cmp(&full) {
                std::cmp::Ordering::Less => Some(used.unused(index)),
                std::cmp::Ordering::Equal => None,
                std::cmp::Ordering::Greater => Some(used.unused(index - 1)),
            },
        }
    }

    /// The variant it says a value is, where it holds `bits`.
    pub fn variant(self, bits: u64) -> Option<u32> {
        match self.held {
            Held::Own => u32::try_from(bits).ok(),
            Held::InPayload { full, .. } => Some(
                self.others()
                    .find(|&(_, value)| value == bits)
                    .map_or(full, |(index, _)| index),
            ),
        }
    }

    /// Each variant an unused value of the payload stands for, and that
    /// value; none for a tag of its own.
    pub(super) fn others(self) -> impl Iterator<Item = (u32, u64)> {
        let count = match self.held {
            Held::Own => 0,
            Held::InPayload { others, .. } => others + 1,
        };
        (0..count).filter_map(move |index| Some((index, self.value(index)?)))
    }

    /// `dst = the position of the variant the value at `at` is`, with
    /// `temp` a free register. In shadow mode, a payload that was moved out
    /// of may still be asked, if `shadow` says so.
    pub(super) fn load(
        self,
        asm: &mut Assembler,
        dst: u32,
        at: &Loc,
        temp: u32,
        shadow: bool,
    ) -> Result<(), Unlowered> {
        let raw = match *at {
            Loc::Regs(first) => first + self.in_register()?,
            Loc::Mem { ptr, offset } => {
                load_scalar(asm, dst, ptr, offset + imm(self.offset), self.scalar);
                dst
            }
        };
        let move_to = |asm: &mut Assembler, from: u32| {
            if from != dst {
                asm.emit(Op::MoveReg, &[Arg::Reg(dst), Arg::Reg(from)]);
            }
        };
        let Held::InPayload { full, others, .. } = self.held else {
            move_to(asm, raw);
            return Ok(());
        };
        let raw = if shadow {
            move_to(asm, raw);
            asm.emit(Op::ShadowTag, &[Arg::Reg(dst)]);
            dst
        } else {
            raw
        };
        let mut rest = self.others();
        match (rest.next(), others) {
            (None, _) => asm.load(dst, u64::from(full)),
            // Of two variants, whether it is the second.
            (Some((_, value)), 1) => {
                asm.load(temp, value);
                let op = if full == 0 { Op::CmpEq } else { Op::CmpNe };
                asm.emit(op, &[Arg::Reg(dst), Arg::Reg(raw), Arg::Reg(temp)]);
            }
            _ => {
                let (end, otherwise) = (asm.label(), asm.label());
                let table = asm.table(Vec::new(), otherwise);
                asm.emit(Op::BrCase, &[Arg::Reg(raw), Arg::Table(table)]);
                for (index, value) in self.others() {
                    let label = asm.case(table, value);
                    asm.bind(label);
                    asm.load(dst, u64::from(index));
                    asm.emit(Op::Br, &[Arg::Target(end)]);
                }
                asm.bind(otherwise);
                asm.load(dst, u64::from(full));
                asm.bind(end);
            }
        }
        Ok(())
    }

    /// Makes the value in registers from `first` variant `index`. Its
    /// payload is written apart, and is all there is to the variant an
    /// enum without a tag of its own is.
    pub(super) fn set_registers(
        self,
        asm: &mut Assembler,
        first: u32,
        index: u32,
    ) -> Result<(), Unlowered> {
        if let Some(value) = self.value(index) {
            asm.load(first + self.in_register()?, value);
        }
        Ok(())
    }

    /// Makes the value in registers from `first` variant `index` if `cond`
    /// is true, and leaves it as it is if not: another variant, whose
    /// payload is written.
    pub(super) fn set_registers_if(
        self,
        asm: &mut Assembler,
        first: u32,
        index: u32,
        cond: u32,
    ) -> Result<(), Unlowered> {
        let (set, end) = (asm.label(), asm.label());
        asm.emit(Op::BrIf, &[Arg::Reg(cond), Arg::Target(set)]);
        asm.emit(Op::Br, &[Arg::Target(end)]);
        asm.bind(set);
        self.set_registers(asm, first, index)?;
        asm.bind(end);
        Ok(())
    }

    /// Makes the value in memory at `ptr + offset` variant `index`, with
    /// `temp` a free register. Its payload is written apart, as for
    /// [`Self::set_registers`].
    pub(super) fn set_memory(
        self,
        asm: &mut Assembler,
        ptr: u32,
        offset: i64,
        index: u32,
        temp: u32,
    ) {
        if let Some(value) = self.value(index) {
            asm.load(temp, value);
            store_scalar(asm, temp, ptr, offset + imm(self.offset), self.scalar);
        }
    }

    /// `items`, what variant `index`'s payload traces, where the value is
    /// that variant, its tag in slot `tag`.
    pub(super) fn trace(self, tag: u32, index: u32, items: Box<[Trace]>) -> Trace {
        match self.held {
            Held::Own => Trace::Case {
                tag,
                value: u64::from(index),
                items,
            },
            // An address of 0 points to nothing, so one that says which
            // variant it is needs no case.
            Held::InPayload { .. }
                if let [Trace::Addr(at)] = items[..]
                    && at == tag =>
            {
                Trace::Addr(at)
            }
            // Only variant `full` has a payload to trace.
            Held::InPayload { used, .. } => {
                let (low, span) = used.span();
                Trace::Within {
                    tag,
                    bytes: self.scalar.bytes() as u32,
                    low,
                    span,
                    items,
                }
            }
        }
    }
}
