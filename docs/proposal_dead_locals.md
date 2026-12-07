# Proposal: dropping dead writes to locals in lowered bytecode

*Status: draft, for a decision. Nothing here is built.*

## Problem

The bytecode peephole (`crates/cyallo-bytecode/src/peephole.rs`) never removes
a write to a register that holds a MIR local, only to temporaries. The reason
is the second map the design note requires of lowering ("register → MIR
local", `design_note.md`, "The Cranelift tiers compile from MIR + feedback"):
on-stack replacement and deoptimization read locals out of those registers,
and the bytecode has no way to say which locals the tier will read.

So the writes stay even when nothing can read them. After inlining, virtual
references and known-switch folding, the loop of `for i in 0..n { t = t + i }`
is 15 instructions, and about half are copies into locals (`r9`, `r10`, `r11`,
`r13`, `r14`) that MIR never reads again:

```
move.reg  r26, r3        ; the item
move.imm  r28, 1
math.add.i64  r3, r3, r28
move.imm  r20, 0         ; Option tag, dead
move.reg  r21, r26
move.reg  r10, r20       ; dead local
move.reg  r11, r26       ; dead local
move.reg  r14, r20       ; dead local
move.reg  r13, r26       ; dead local
move.reg  r9,  r26
math.add.i64  r15, r2, r26
move.reg  r2,  r15
br.loop   -> ...
```

My estimate, not measured, is 6 to 7 instructions per iteration once those go.
That is a further 1.5 to 2 times on this loop; code with fewer inlined calls
gains less.

## The contract to settle

The optimizer may drop a write to a local's register only if no tier can
observe it. So we need to state exactly where state must be correct.

**Proposal.** A *resume point* is the first bytecode instruction of a root MIR
statement or terminator, the offsets already in `Function.locations`. At a
resume point with MIR location `L`, the register of every local live at the
start of `L` holds that local's current value. A local not live at `L` may
hold anything.

Why this and not less:

- OSR enters optimized code at a `br.loop`, which is a resume point.
- Deoptimization goes back to the interpreter at a bytecode offset (Q39.10:
  at most one deoptimization point per bytecode) and resumes by re-running a
  statement, which needs what that statement reads.
- A trap ends the task; it needs a location, not state.

Why this and not more: it asks nothing of the middle of a statement, so
lowering may still use any scratch register layout it likes there.

Code inlined from a callee has the location of its call, and its locals have
no MIR local in the root body. Today it holds no loop, no resume point and no
call that stays in it. **The contract therefore says nothing about inlined
frames, and that is a limit to write down:** a deoptimization inside inlined
code cannot be rebuilt from it. If a later tier needs that, inlining must
record frames (like HotSpot's `JVMState` for scalar-replaced objects), and this
proposal does not do it.

## Mechanism

1. **Liveness in MIR.** Add a plain liveness pass to `cyallo-mir`
   (`liveness.rs`), by backward dataflow over locals, by point. The borrow
   checker already has one (`borrows/liveness.rs`, B1.3) but it is tied to
   regions; reuse its shape (`point_uses`), not the type. One rule to keep it
   sound with promoted locals and virtual references: **a local whose
   address is taken is live from its first `&` to the end of its scope**. A
   reference reads it later, and the pass does not track references.
2. **Keep it with the body.** Store `live_in` per location as a bitset in
   `Body` (as `inline` is today), computed after drop elaboration.
3. **Tell the assembler.** `Assembler::at(location)` already tags every
   instruction. Give `peephole::Limits` a `needed: impl Fn(MirLocation) ->
   registers`, built by lowering from the liveness and `Function.locals`. The
   first instruction of each location gets those registers as extra *uses*
   in the liveness the peephole already runs.
4. **Relax the rule.** `drop_dead` stops testing `d >= temps_from`. A write is
   dropped if the register is dead in the peephole's own liveness, which now
   counts resume points as reads. `temps_from` goes away.
5. **Merged statements.** If a statement emits no instruction, its location is
   the next instruction's offset, so that offset takes the union of both
   statements' sets. Deleting an instruction moves its location with it, as
   labels and marks move today.
6. **Stack maps stay as they are.** A traced register that is never written is
   the zero it started as; the tracing treats that as no reference.

Copy propagation needs no change: it only redirects reads, and every write it
leaves is judged by step 4.

## Debuggability

Dead locals vanish from the register file, as in an optimized build elsewhere.
Keep an escape hatch: `Limits::keep_locals`, on in debug builds and with a
`--keep-locals` option, which restores today's rule. The playground's
bytecode tab would show the difference.

## How to know it is right

A liveness bug here is silent: the interpreter does not read dead locals, so
it would pass its own tests while a future tier would read garbage. So test the
contract itself:

- **Poison mode** (test builds only): at each resume point, write a fixed
  pattern into every local's register that is *not* live there. Run the whole
  suite. A program that changes result read a local MIR says is dead.
- **Differential:** every run test with `keep_locals` on and off must agree.
- **Unit tests** in `peephole.rs` for the merged-statement case and a local
  live across a back edge.
- Liveness unit tests in `cyallo-mir`, including a promoted local reached
  through a virtual reference, and a local moved then reassigned.

## Cost and order

About 400 lines: the MIR pass (~150), the plumbing through lowering (~100),
the peephole change (~50), poison mode and tests (~100). Steps in order: the
pass and its tests; poison mode with `keep_locals` still on (proves the
liveness before it is trusted); then step 4 behind `keep_locals`.

## Decisions I need

1. **Is the resume-point contract right?** In particular whether deoptimization
   may resume at *any* statement, as above, or only at calls and back edges.
   The second is cheaper to honour and removes fewer writes; the first leaves
   room for guards inside a loop body.
2. **Inlined frames:** accept the limit above for now, or require frame
   records before this lands?
3. **Debug builds:** keep locals there by default?
4. **Where liveness lives:** a new `cyallo-mir` pass (proposed), or reuse the
   borrow checker's liveness and accept its region dependency?

## Risks

- Liveness that is too small is a silent miscompile for a tier that does not
  exist yet. Poison mode is the answer, and it only covers programs the tests
  run.
- The address-taken rule is conservative; it keeps some writes a precise
  analysis would drop.
- The contract binds the future Winch and Cranelift work. If their design
  needs state at more points, it must be added here before they are built.
