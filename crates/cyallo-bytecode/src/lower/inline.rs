//! Inlining a call: the callee's MIR body, lowered in the caller's frame
//! in place of a `br.call`.
//!
//! MIR is generic, so a call is only resolved to an instance here (Q39.13),
//! and what to inline is decided here, from the cost MIR worked out for
//! each body ([`cyallo_mir::inline`]). The callee's locals take registers
//! of their own above the caller's, its blocks are lowered with its own
//! types and `const` arguments, and a `return` jumps to just after them.
//!
//! What it takes, besides a cost that is low enough and no reason in
//! [`cyallo_mir::inline::Blocked`]: every local of the callee lives in
//! registers, so no frame area is needed for it; at most [`MAX_DEPTH`]
//! callees deep; and at most [`MAX_TOTAL`] of cost in all inlined into one
//! body. Code inlined keeps the location of its call, so a trap in it, or
//! a stack map, points at the call. It holds no loop, so no tier-up point
//! hides in it. The instance of an inlined callee is not asked for, so a
//! callee called only this way has no function of its own.

use cyallo_air::DefId;
use cyallo_mir::inline::THRESHOLD;
use cyallo_mir::mir::{Operand, Place, TerminatorKind};

use super::Unlowered;
use super::body::BodyLowerer;
use super::body::{local_types, operand_ty, place_ty, resolve};
use super::call::Pass;
use super::cty::Subst;
use super::frame::plan_frame;
use super::instance::Target;
use super::instance::const_positions;
use super::place::{Home, Loc, Regs};
use crate::encode::Label;
use crate::module::Trace;

/// How many callees deep inlining goes.
const MAX_DEPTH: u32 = 3;

/// The most cost, summed over what is inlined, one body takes.
const MAX_TOTAL: u32 = 120;

impl<'a> BodyLowerer<'_, 'a> {
    /// Inlines the call of `def` for `subst`, if its body qualifies and
    /// lowers; gives false, with nothing emitted, if not.
    pub(super) fn try_inline(
        &mut self,
        def: DefId,
        subst: &Subst,
        args: &[Operand],
        dest: &Place,
    ) -> Result<bool, Unlowered> {
        let types = self.types;
        if types.checking || self.inline_depth >= MAX_DEPTH {
            return Ok(false);
        }
        let Some(&index) = self.driver.index.body_of.get(&def) else {
            return Ok(false);
        };
        let mir = self.driver.mir;
        let callee = &mir.bodies[index];
        let info = callee.inline;
        if info.blocked.is_some() || info.best_case() > THRESHOLD {
            return Ok(false);
        }
        // A `const` argument made the instance; it isn't passed.
        let consts = const_positions(types, def);
        let args: Vec<&Operand> = args
            .iter()
            .enumerate()
            .filter(|(i, _)| consts.iter().all(|&(arg, _)| arg != *i))
            .map(|(_, a)| a)
            .collect();
        if args.len() != callee.arg_count as usize {
            return Ok(false);
        }
        let tys = local_types(self.driver, callee, def, subst);
        // A call that resolves to an instruction costs as one.
        let cheap = callee
            .blocks
            .iter()
            .filter_map(|b| match &b.terminator.kind {
                TerminatorKind::Call {
                    callee: c,
                    args,
                    dest,
                    ..
                } => Some((c, args, dest)),
                _ => None,
            })
            .filter(|(c, args, dest)| {
                let arg_tys: Vec<_> = args.iter().map(|a| operand_ty(types, &tys, a)).collect();
                let dest_ty = place_ty(types, &tys, dest).0;
                resolve(self.driver, c, args, subst, &arg_tys, &dest_ty)
                    .is_ok_and(|r| !matches!(r.target, Target::Body { .. }))
            })
            .count() as u32;
        let cost = info.cost_with(cheap);
        if cost > THRESHOLD || self.inline_cost + cost > MAX_TOTAL {
            return Ok(false);
        }
        let Ok(frame) = plan_frame(types, callee, &tys, &Default::default()) else {
            return Ok(false);
        };
        // Everything in registers, passed and given in them.
        if frame.area != 0
            || frame.base.is_some()
            || frame.indirect_result != 0
            || !frame.homes.iter().all(|h| matches!(h, Home::Regs(_)))
        {
            return Ok(false);
        }
        let mut passes = Vec::with_capacity(args.len() + 1);
        for ty in &tys[..=args.len()] {
            match types.layout(ty) {
                Ok(scalars) => passes.push(Pass::Regs(scalars)),
                Err(_) => return Ok(false),
            }
        }

        // What to go back to if the callee doesn't lower.
        let saved = Saved {
            asm: self.asm.clone(),
            next: self.inline_next,
            region_size: self.region_size,
            call_maps: self.call_maps.len(),
            call_area: self.call_area.clone(),
            traces: self.inline_traces.len(),
            cost: self.inline_cost,
        };
        let first = self.inline_next;
        self.inline_next += frame.registers;
        let shift = |h: &Home| match *h {
            Home::Regs(r) => Home::Regs(r + first),
            other => other,
        };
        let homes: Vec<Home> = frame.homes.iter().map(shift).collect();
        for trace in &frame.traces.registers {
            self.inline_traces.push(shifted(trace, first));
        }
        let result = self.inline_body(index, def, subst, tys, homes, &passes, &frame, &args, dest);
        match result {
            Ok(()) => {
                self.inline_cost += cost;
                Ok(true)
            }
            Err(_) => {
                self.asm = saved.asm;
                self.inline_next = saved.next;
                self.region_size = saved.region_size;
                self.call_maps.truncate(saved.call_maps);
                self.call_area = saved.call_area;
                self.inline_traces.truncate(saved.traces);
                self.inline_cost = saved.cost;
                Ok(false)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn inline_body(
        &mut self,
        index: usize,
        def: DefId,
        subst: &Subst,
        tys: Vec<super::cty::CTy>,
        homes: Vec<Home>,
        passes: &[Pass],
        frame: &super::frame::Frame,
        args: &[&Operand],
        dest: &Place,
    ) -> Result<(), Unlowered> {
        let _ = def;
        let mir = self.driver.mir;
        let callee = &mir.bodies[index];
        let first = match homes[0] {
            Home::Regs(r) => r,
            _ => return Err(Unlowered::Place),
        };
        let offset = first - frame.incoming[0].0;
        // The arguments, in the caller's terms, into the callee's
        // parameters.
        self.scratch = 0;
        let callee_defs = super::vref::def_counts(callee);
        let mut bound: Vec<Option<super::vref::Vref>> = vec![None; callee.locals.len()];
        for (i, arg) in args.iter().enumerate() {
            // A virtual reference is passed on as it is, to a parameter
            // nothing assigns.
            if callee_defs[i + 1] == 0
                && let Some(v) = self.vref_arg(arg)
            {
                bound[i + 1] = Some(v);
                continue;
            }
            let Pass::Regs(scalars) = &passes[i + 1] else {
                return Err(Unlowered::Place);
            };
            let regs = Regs {
                first: frame.incoming[i + 1].0 + offset,
                scalars: scalars.clone(),
            };
            self.assign(&regs, arg)?;
            self.scratch = 0;
        }

        // The callee's own context while its blocks are lowered.
        let labels: Vec<Label> = callee.block_ids().map(|_| self.asm.label()).collect();
        let exit = self.asm.label();
        let outer = (
            std::mem::replace(&mut self.body, callee),
            std::mem::replace(&mut self.subst, subst.clone()),
            std::mem::replace(&mut self.tys, tys),
            std::mem::replace(&mut self.homes, homes),
            std::mem::replace(&mut self.labels, labels),
            std::mem::replace(&mut self.back_edges, super::body::back_edges(callee)),
            self.inline_exit.replace(exit),
            self.base.take(),
            std::mem::replace(&mut self.vrefs, bound),
            std::mem::replace(&mut self.defs, callee_defs),
        );
        self.inline_depth += 1;
        self.resolve_vrefs();
        let mut lowered = Ok(());
        for block in callee.block_ids() {
            if let Err((_, what)) = self.block(block) {
                lowered = Err(what);
                break;
            }
        }
        self.inline_depth -= 1;
        self.body = outer.0;
        self.subst = outer.1;
        self.tys = outer.2;
        self.homes = outer.3;
        self.labels = outer.4;
        self.back_edges = outer.5;
        self.inline_exit = outer.6;
        self.base = outer.7;
        self.vrefs = outer.8;
        self.defs = outer.9;
        lowered?;
        self.asm.bind(exit);

        // Its result, from where it ended up to where it goes.
        self.scratch = 0;
        let Pass::Regs(scalars) = &passes[0] else {
            return Ok(());
        };
        let at = self.place(dest)?;
        let result = Regs {
            first,
            scalars: scalars.clone(),
        };
        match at.loc {
            Loc::Regs(to) => self.copy(to, first, scalars.len()),
            Loc::Mem { .. } => self.commit(&at, &result)?,
        }
        Ok(())
    }
}

/// What [`BodyLowerer::try_inline`] puts back if the callee doesn't lower.
struct Saved {
    asm: crate::encode::Assembler,
    next: u32,
    region_size: u32,
    call_maps: usize,
    call_area: Vec<Trace>,
    traces: usize,
    cost: u32,
}

/// `trace` with every register `by` further on.
fn shifted(trace: &Trace, by: u32) -> Trace {
    match trace {
        Trace::Addr(at) => Trace::Addr(at + by),
        Trace::Case { tag, value, items } => Trace::Case {
            tag: tag + by,
            value: *value,
            items: items.iter().map(|t| shifted(t, by)).collect(),
        },
        Trace::Repeat {
            count,
            stride,
            items,
        } => Trace::Repeat {
            count: *count,
            stride: *stride,
            items: items.clone(),
        },
    }
}
