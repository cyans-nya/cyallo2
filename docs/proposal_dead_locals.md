# Proposal: dropping dead writes to locals in lowered bytecode

*Status: built. Decision 1 made (calls, loops and side effects); the rest taken as the defaults below.*

## Problem

The bytecode peephole (`crates/cyallo-bytecode/src/peephole.rs`) removed no
write to a register that holds a MIR local, only to temporaries. The reason
is the second map the design note requires of lowering ("register → MIR
local", `design_note.md`, "The Cranelift tiers compile from MIR + feedback"):
on-stack replacement and deoptimization read locals out of those registers,
and the bytecode had no way to say which locals the tier will read.

So the writes stayed even when nothing could read them: after inlining,
virtual references and known-switch folding, half the loop of
`for i in 0..n { t = t + i }` was copies into locals that MIR never reads
again.

## The contract

The optimizer may drop a write to a local's register only if no tier can
observe it. So we need to state exactly where state must be correct.

**Decided.** A *resume point* is an instruction in the root body that is a
call (`br.call`, `br.call.dyn`, `br.call.intr`, `br.call.rt`), a loop back
edge (`br.loop`), or a **side-effect boundary**: a write to memory, in the
frame area or on the heap (`mem.store.*`, `mem.copy`, `mem.fill`,
`heap.alloc`, `heap.free`, `heap.resize`), or a count change (`rc.*`,
`int.*`). At a resume point at MIR location `L`, the register of every local
live at the start of `L` holds that local's current value. A local not live
at `L` may hold anything. Between resume points, in straight-line pure code
(moves, arithmetic, comparisons, address calculation), nothing is promised.

Why this is enough, and why side effects belong in it:

- OSR enters optimized code at a `br.loop`.
- Deoptimization comes back to the interpreter when a call returns, at the
  next back edge, or at a side effect. It may not resume before a write that
  already happened and run it twice, so optimized code must be able to leave
  at any write and find the interpreter state as of that write. A guard in a
  loop body fails at one of these, never part way through pure code.
- A trap ends the task; it needs a location, not state.

Using the live set at the *start* of `L`, not after it, is deliberate: it
includes what the call reads, and keeps what is live after except the
call's destination, which the callee writes.

Code inlined from a callee has the location of its call, and the callee's
locals have no MIR local in the root body. It holds no loop, but it **can hold
resume points**: a callee may write memory or make a call that stays a call.
There, the root body's locals live at the call are kept as at any resume
point, but nothing records which callee is running, where in it, or what its
locals hold. **The contract therefore says nothing about inlined frames:** a
deoptimization inside inlined code cannot be rebuilt. Nothing needs that yet,
since no tier deoptimizes. Before one does, inlining must record frames (as
HotSpot's `JVMState` does), and this proposal does not do it.

## Mechanism

1. **Liveness in MIR** (`cyallo-mir/src/liveness.rs`): backward dataflow over
   locals, by point, stored as `Body.live_in`. A local whose address is taken
   is live everywhere, since a reference reads it later and the pass does not
   follow references. A point's set also has the local it sets, if that is
   read afterwards: a call's code may write its destination and then still
   write memory.
2. **The peephole** gets that as `Limits::needs`, a MIR location's live
   registers. A resume instruction reads them, so a write that reaches no
   read, real or at a resume point, is dropped.
3. **Copy propagation** must also stop at a resume point: past it, a register
   is not read in another's place unless its local is live there. Without
   this, later code reads a dead local, or a temporary for a local, which a
   tier could not rebuild.

Stack maps trace, at each call and `gc.alloc`, the registers live after it,
by the bytecode's own reads and by these needs, less the local a point sets:
what it held before is not needed. A tier may therefore count on a reference
in a local live at a resume point, and on no other. For the maps' sake the
peephole keeps an enum's tag while its payload is live, and reads no
reference from another register past a call or `gc.alloc`.

## Debuggability and tests

Dead locals vanish from the register file, as in an optimized build
elsewhere. Two environment variables, read at lowering:

- `CYALLO_KEEP_LOCALS` keeps every write to a local.
- `CYALLO_POISON_LOCALS` fills, before each resume point, the register of
  every local not live there with a pattern. A program that changes result
  read a local MIR says is dead. It found both the rules in steps 1 and 3
  about writes after the destination and copies across resume points.

The run tests pass plain, with locals kept, and poisoned
(`lowering_stays_compact` counts instructions, so it skips the last two).

## Result

On the loop above, 15 instructions an iteration became 8, and a debug build's
300,000 iterations went from 140 ms to 85 ms.

## Decisions

1. **Resume points:** calls, loops and side effects. *(Decided.)* Cheaper to
   honour than every statement; it removes the dead writes in pure runs.
2. **Inlined frames:** the limit above is accepted for now. *(Default.)*
3. **Debug builds:** locals are kept when `CYALLO_KEEP_LOCALS` is set.
   *(Default; tests run with the optimization on.)*
4. **Where liveness lives:** a new `cyallo-mir` pass. *(Default.)*

Items 2 to 4 are defaults taken to go on; each is a small change to reverse.

## Risks

- Liveness that is too small is a silent miscompile for a tier that does not
  exist yet. Poison mode is the answer, and it only covers programs the tests
  run.
- The address-taken rule is conservative; it keeps some writes a precise
  analysis would drop.
- A resume point in the middle of a statement's code may have temporaries in
  flight. The contract says nothing of them; a tier that leaves there must
  finish the statement or get a finer map.
- The contract binds the future Winch and Cranelift work. If their design
  needs state at more points, it must be added here before they are built.
