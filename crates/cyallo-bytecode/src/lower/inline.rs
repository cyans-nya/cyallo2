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
use cyallo_mir::MirAlloc;
use cyallo_mir::inline::THRESHOLD;
use std::collections::HashSet;

use cyallo_mir::mir::{Body, Operand, Place, TerminatorKind};

use super::Unlowered;
use super::body::BodyLowerer;
use super::body::{local_types, operand_ty, place_ty, resolve};
use super::call::Pass;
use super::cty::{CTy, Subst};
use super::frame::{Frame, plan_frame};
use super::instance::Target;
use super::instance::const_positions;
use super::place::{Home, Loc, Regs};
use super::vref::Vref;
use crate::encode::Label;
use crate::module::Trace;

/// How many callees deep inlining goes.
const MAX_DEPTH: u32 = 3;

/// The most cost, summed over what is inlined, one body takes.
const MAX_TOTAL: u32 = 120;

impl<'a, A: MirAlloc> BodyLowerer<'_, 'a, A> {
    /// Inlines the call of `def` for `subst`, if its body qualifies and
    /// lowers; gives false, with nothing emitted, if not.
    pub(super) fn try_inline(
        &mut self,
        def: DefId,
        subst: &Subst,
        args: &[Operand<A>],
        dest: &Place<A>,
    ) -> Result<bool, Unlowered> {
        let types = self.types;
        if types.checking || self.driver.shadow || self.inline_depth >= MAX_DEPTH {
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
        let args: Vec<&Operand<A>> = args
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
                    generics,
                    ..
                } => Some((c, args, dest, generics)),
                _ => None,
            })
            .filter(|(c, args, dest, generics)| {
                let arg_tys: Vec<_> = args.iter().map(|a| operand_ty(types, &tys, a)).collect();
                let dest_ty = place_ty(types, &tys, dest).0;
                let types_of = (&arg_tys[..], &dest_ty, &generics[..]);
                resolve(self.driver, c, args, subst, types_of)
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
            object_next: self.object_next,
            object_traces: self.object_traces.len(),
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
        let callee = Inlined {
            index,
            subst,
            tys,
            homes,
            passes: &passes,
            frame: &frame,
        };
        let result = self.inline_body(callee, &args, dest);
        match result {
            Ok(()) => {
                self.inline_cost += cost;
                // The names are built only if someone listens. One inlined
                // within a callee that then fails to lower is traced too.
                #[cfg(feature = "tracing")]
                tracing::trace!(
                    target: "lower:inline",
                    function = %self.driver.instance_name(def, subst, true),
                    into = %self.driver.instance_name(self.def, &self.subst, true),
                    cost,
                );
                Ok(true)
            }
            Err(_) => {
                self.asm = saved.asm;
                self.inline_next = saved.next;
                self.region_size = saved.region_size;
                self.call_maps.truncate(saved.call_maps);
                self.call_area = saved.call_area;
                self.inline_traces.truncate(saved.traces);
                self.object_next = saved.object_next;
                self.object_traces.truncate(saved.object_traces);
                self.inline_cost = saved.cost;
                Ok(false)
            }
        }
    }

    fn inline_body(
        &mut self,
        inlined: Inlined<'_>,
        args: &[&Operand<A>],
        dest: &Place<A>,
    ) -> Result<(), Unlowered> {
        let Inlined {
            index,
            subst,
            tys,
            homes,
            passes,
            frame,
        } = inlined;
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
        let mut scope = Scope {
            stays: super::escape::staying(&self.types, callee, &tys),
            body: callee,
            subst: subst.clone(),
            tys,
            homes,
            labels,
            back_edges: super::body::back_edges(callee),
            inline_exit: Some(exit),
            base: None,
            vrefs: bound,
            defs: callee_defs,
        };
        // In: the callee's; `scope` holds the caller's until it comes back.
        self.swap_scope(&mut scope);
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
        self.swap_scope(&mut scope);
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
    object_next: u64,
    object_traces: usize,
    cost: u32,
}

/// `trace` with every register `by` further on.
fn shifted(trace: &Trace, by: u32) -> Trace {
    match trace {
        Trace::Addr(at) => Trace::Addr(at + by),
        Trace::Weak(at) => Trace::Weak(at + by),
        Trace::Owned(at, owned) => Trace::Owned(at + by, *owned),
        Trace::Case { tag, value, items } => Trace::Case {
            tag: tag + by,
            value: *value,
            items: items.iter().map(|t| shifted(t, by)).collect(),
        },
        Trace::Within {
            tag,
            bytes,
            low,
            span,
            items,
        } => Trace::Within {
            tag: tag + by,
            bytes: *bytes,
            low: *low,
            span: *span,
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

/// A callee to inline: its body, the types and homes its locals take in
/// the caller, and how its arguments and result pass.
struct Inlined<'c> {
    index: usize,
    subst: &'c Subst,
    tys: Vec<CTy>,
    homes: Vec<Home>,
    passes: &'c [Pass],
    frame: &'c Frame,
}

/// What lowering a body works in, which an inlined callee's blocks take
/// over while they are lowered.
struct Scope<'a, A: MirAlloc> {
    body: &'a Body<A>,
    subst: Subst,
    tys: Vec<CTy>,
    homes: Vec<Home>,
    labels: Vec<Label>,
    back_edges: HashSet<(u32, u32)>,
    inline_exit: Option<Label>,
    base: Option<u32>,
    vrefs: Vec<Option<Vref>>,
    defs: Vec<u32>,
    stays: Vec<bool>,
}

impl<'a, A: MirAlloc> BodyLowerer<'_, 'a, A> {
    /// Trades the scope being lowered for `scope`.
    fn swap_scope(&mut self, scope: &mut Scope<'a, A>) {
        use std::mem::swap;
        swap(&mut self.body, &mut scope.body);
        swap(&mut self.subst, &mut scope.subst);
        swap(&mut self.tys, &mut scope.tys);
        swap(&mut self.homes, &mut scope.homes);
        swap(&mut self.labels, &mut scope.labels);
        swap(&mut self.back_edges, &mut scope.back_edges);
        swap(&mut self.inline_exit, &mut scope.inline_exit);
        swap(&mut self.base, &mut scope.base);
        swap(&mut self.vrefs, &mut scope.vrefs);
        swap(&mut self.defs, &mut scope.defs);
        swap(&mut self.stays, &mut scope.stays);
    }
}
