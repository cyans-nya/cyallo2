# Interpreter reference: Ignition, LLInt and fast dispatch in Rust

Research notes for Cyallo's interpreter, the first execution tier (see [Bytecode](./design_note.md#bytecode) and [Execution tiers](./design_note.md#execution-tiers) in the design note). They prepare decisions that are still open, and make none. Gathered December 2026.

**Sources.** Primary sources only, each linked where it is used:

- **V8 Ignition:** the V8 source at commit [`5f752dc`](https://github.com/v8/v8/tree/5f752dc054625ffeb287972185efeac0f4d58243) (main, v16.1, 2026-12-03), cited as `v8:path:line`; the blog posts [Firing up the Ignition interpreter](https://v8.dev/blog/ignition-interpreter), [Sparkplug](https://v8.dev/blog/sparkplug), [V8 lite](https://v8.dev/blog/v8-lite), [Embedded builtins](https://v8.dev/blog/embedded-builtins), [Short builtin calls](https://v8.dev/blog/short-builtin-calls) and [Maglev](https://v8.dev/blog/maglev); the [Ignition design document](https://docs.google.com/document/d/11T2CRex9hXxoJwbYqVQ32yIPMh0uouUZLdyrtmMoL44/edit); Ross McIlroy's [Ignition talk](https://docs.google.com/presentation/d/1OqjVqRhtwlKeKfvMdX6HaCIu9wpZsrzqpIVIwQSuiXQ/edit); and the code review [2142273003](https://codereview.chromium.org/2142273003).
- **JavaScriptCore LLInt:** `Source/JavaScriptCore/` in [WebKit](https://github.com/WebKit/WebKit/tree/main/Source/JavaScriptCore) (main), cited as `jsc:path`; the blog posts [A New Bytecode Format for JavaScriptCore](https://webkit.org/blog/9329/a-new-bytecode-format-for-javascriptcore/), [Speculation in JavaScriptCore](https://webkit.org/blog/10308/speculation-in-javascriptcore/) and [Introducing the WebKit FTL JIT](https://webkit.org/blog/3362/introducing-the-webkit-ftl-jit/); and Trac changesets [r108444](https://trac.webkit.org/changeset/108444/webkit), [r240255](https://trac.webkit.org/r240255), [r245906](https://trac.webkit.org/r245906) and [r283083](https://trac.webkit.org/r283083).
- **Rust interpreters:** Wasmtime's [Pulley](https://github.com/bytecodealliance/wasmtime/tree/main/pulley) and the [Zulip discussion of its dispatch](https://bytecodealliance.github.io/zulip-archive/stream/225357-git-wasmtime/topic/wasmtime.20.2F.20issue.20.239995.20pulley.3A.20Is.20the.20best.20interpreter.20lo.2E.2E.2E.html); [wasmi 0.32](https://wasmi-labs.github.io/blog/posts/wasmi-v0.32/) and [wasmi 2.0](https://wasmi-labs.github.io/blog/posts/wasmi-v2.0/); [Stitch](https://github.com/makepad/stitch); wasm3's [interpreter notes](https://github.com/wasm3/wasm3/blob/main/docs/Interpreter.md); and, for tail calls, [RFC 3407](https://github.com/rust-lang/rfcs/pull/3407), the [tracking issue #112788](https://github.com/rust-lang/rust/issues/112788) and the [2026 project goal](https://goals.rust-lang.org/2026/tail-call-loop-match.html).

*Inference* marks a conclusion drawn here rather than stated by a source.

## 1. V8 Ignition

### An accumulator machine

- **What.** Bytecodes name registers explicitly, and an implicit *accumulator* is the input and output of most of them: `Add r1, [fb]` is `acc = r1 + acc` (`v8:src/interpreter/bytecodes.h:217`). Leaving one operand out shrinks the stream, and the design document gives that as the reason. The accumulator lives in a machine register, `rax` on x64 (`v8:src/codegen/x64/register-x64.h:412`).
- **Registers are frame slots.** Locals come first, then temporaries; parameters sit above the frame pointer and get negative indices, so one signed byte reaches locals, parameters and frame-header slots (`v8:src/interpreter/bytecode-register.h:32,74-79,201-211`). The frame holds the return address, saved fp, context, function, argument count, bytecode array, offset, feedback vector, then `r0…rN` (`v8:src/execution/frame-constants.h:744-813`).
- **For the GC,** the entry trampoline fills every register with `undefined`, so a scan only ever sees tagged values (`v8:src/builtins/x64/builtins-x64.cc:1314-1325`).
- **Numbers.** Bytecode is 25–50% of the size of the baseline machine code it replaced, and early field tests saved about 5% memory per tab ([blog](https://v8.dev/blog/ignition-interpreter)). At launch on low-end devices, the V8 heap was 16% smaller, at a cost of about 25% on Octane with the optimizing compilers off and 14% more startup time in V8 ([talk](https://docs.google.com/presentation/d/1OqjVqRhtwlKeKfvMdX6HaCIu9wpZsrzqpIVIwQSuiXQ/edit)).

### Encoding

- **Operand widths.** A one-byte opcode; registers, immediates, constant-pool indices and feedback slots take one byte by default. A `Wide` prefix makes them 16-bit, `ExtraWide` 32-bit (`v8:src/interpreter/bytecode-operands.h:18-37`; `bytecodes.h:62-63,680-725`). The design document measured the prefixes' cost at under 1% of size on Octane-2.1.
- **Short `Star`.** Sixteen operand-less opcodes, `Star0`…`Star15`, store the accumulator into `r0`–`r15`. They are numbered last, so "is this one?" is one unsigned compare, and all share one handler (`bytecodes.h:24-40,643-644`; `interpreter.cc:78-83`).
- **Constants and jumps.** One deduplicated constant pool per function. A forward jump reserves a pool entry and uses it only if the distance doesn't fit the operand (`JumpConstant`). A `switch` on small integers is a jump table kept in the pool (`v8:src/interpreter/interpreter-generator.cc:2546-2553`).
- **New in main:** binary, compare and unary bytecodes carry a one-byte feedback operand written by the handler itself, instead of a feedback-vector slot (`bytecodes.h:217-264`; `interpreter-generator.cc:990-1048`). No published rationale; that it saves a load and vector memory is an inference, and it makes the bytecode mutable.

### Handlers and dispatch

- **Generated, not hand-written.** Handlers are written in a portable macro-assembler (`InterpreterAssembler`, now migrating to Turboshaft) and compiled by V8's own backend. V8 rejected a C++ interpreter because it "would not interact efficiently with generated code", and hand-written assembly because of nine CPU ports, about 35,000 lines each ([blog](https://v8.dev/blog/ignition-interpreter), [talk](https://docs.google.com/presentation/d/1OqjVqRhtwlKeKfvMdX6HaCIu9wpZsrzqpIVIwQSuiXQ/edit)).
- **Tail-call dispatch.** Each handler ends with `Dispatch()`: advance, load the next opcode, load `dispatch_table[opcode]`, tail-call it. The accumulator, bytecode offset, bytecode array and dispatch table stay pinned in machine registers across handlers (`v8:src/interpreter/interpreter-assembler.cc:1398-1427`).
- **Handlers per width.** The table has 3 × 256 entries; `Wide` re-dispatches to `256 + next`, so each handler is specialized for its operand width (`interpreter-assembler.cc:1429-1457`). Unused entries point to `IllegalHandler`.
- **`Star` lookahead.** About 35 hot handlers check whether the next byte is a short `Star` and, if so, do the store inline, saving an indirect jump and giving the pair its own branch-prediction site (`bytecodes.cc:261-306`; `interpreter-assembler.cc:1340-1366`). Enabling it for more bytecodes made Octane worse ([CL 2142273003](https://codereview.chromium.org/2142273003)), so the set is kept small.
- **Embedded builtins.** Handlers are embedded in the binary and shared by all isolates; median V8 heap per site fell 19% ([blog](https://v8.dev/blog/embedded-builtins)). Calls from JIT code to far-away builtins were indirect and mispredicted, especially on Apple M1, so V8 copies builtins next to JIT code where memory allows, at 1.2–1.4 MiB per instance ([blog](https://v8.dev/blog/short-builtin-calls)).

### The generator's cleanups

- **Register optimizer.** The generator "uses temporary registers liberally" (`v8:src/interpreter/bytecode-register-optimizer.h:20-23`); this pass tracks which registers and the accumulator hold the same value and emits a move only when a value is consumed, so `Ldar r0; Star t; Add r1,[t]` becomes `Add r1,[r0]`. Its state is flushed at jumps and other control points (`bytecode-register-optimizer.h:75-91`).
- **Peephole.** The writer drops an accumulator load the next bytecode overwrites unread, and dead code after `Return`, `Jump` or `Throw` (`bytecode-array-writer.cc:139,278-296`).

### Feedback and inline caches

- **Slots.** Stateful bytecodes carry a feedback-slot operand; a named-property load calls the load IC with the vector and slot (`interpreter-generator.cc:610-640`). The IC's fast path builds no stack frame for a monomorphic hit (`v8:src/ic/accessor-assembler.cc:3330-3390`).
- **Megamorphic.** A global stub cache maps (map, name) to a handler, 4096 primary and 1024 secondary entries, needing no invalidation because handlers check the prototype chain themselves (`v8:src/ic/stub-cache.h:17-20,93-96`).
- **Lazy feedback vectors.** A function starts without one; it is allocated once the function has run enough bytecode (now 8 × its bytecode length) (`v8:src/flags/flag-definitions.h:1135`; `v8:src/execution/tiering-manager.cc:200-203,281-291`). There was no desktop regression and fewer GCs on low-end phones; turning feedback off entirely cost 12% in page load ([blog](https://v8.dev/blog/v8-lite)).

### Tier-up, OSR and deoptimization

- **One budget.** An `int32` budget on the function's feedback cell. Entering a function subtracts its bytecode length; a loop's back jump subtracts the loop's byte length (`interpreter-assembler.cc:1175-1215,1248-1252`; `builtins-x64.cc:1343-1352`). When it goes negative, the runtime interrupt also does the stack check, so loops need no separate one (`interpreter-generator.cc:2521-2523`). Thresholds are N × bytecode length, so they scale with size: 8 for the feedback vector and Sparkplug, 400 for Maglev on desktop (1000 on Android), 3000 for TurboFan, 500 for OSR (`tiering-manager.cc:200-203`; `flag-definitions.h:1135-1162`).
- **OSR.** `JumpLoop` compares the loop's depth with an "OSR urgency" in the feedback vector and takes the slow path only when it must (`interpreter-generator.cc:2473-2544`).
- **Sparkplug keeps the interpreter's frame.** It compiles bytecode in one pass and keeps interpreter-compatible frames, so OSR and deoptimization need almost no translation; it gained 5–10% on Speedometer ([blog](https://v8.dev/blog/sparkplug)).
- **Deopt at bytecode boundaries only:** optimized code records frame states that map its values to interpreter registers, and re-enters just before or after a bytecode (`builtins-x64.cc:1978-2036`; [Maglev](https://v8.dev/blog/maglev)).
- **Bytecode flushing.** Bytecode was about 15% of the heap; a function's bytecode is dropped after 180 seconds unused and recompiled lazily (`flag-definitions.h:2845-2847`; [V8 lite](https://v8.dev/blog/v8-lite)).

## 2. JavaScriptCore LLInt

### offlineasm

- **What.** LLInt is about 5000 lines of a macro assembly language, compiled by an offline assembler that can see C++ field offsets and struct sizes ([r108444](https://trac.webkit.org/changeset/108444/webkit)). Backends exist for x86-64, ARM64, ARM64E, RISC-V 64 and `C_LOOP`, which emits portable C++ with computed goto or a `switch` (`jsc:offlineasm/backends.rb`, `cloop.rb`; `jsc:llint/LowLevelInterpreter.cpp`).
- **Why.** The interpreter uses the JIT's calling convention and stack, so calls between tiers and OSR are cheap, and its registers stay pinned across opcodes ([r108444](https://trac.webkit.org/changeset/108444/webkit)). The original LLInt was 2–2.5× faster than JSC's old interpreter, and tiering through it gained "double-digit" improvements on real sites by compiling far less.

### Bytecode format

- **Three operands.** `add dst, lhs, rhs, profileIndex, operandTypes` (`jsc:bytecode/BytecodeList.rb`).
- **The 2019 redesign** ([blog](https://webkit.org/blog/9329/a-new-bytecode-format-for-javascriptcore/)). Before it, bytecode was linked into pointer-sized slots, 40 bytes for `add`, with the handler's address in the opcode slot (direct threading). Now:
  - **Narrow by default.** One byte per opcode and operand; if any operand overflows, the whole instruction takes an `op_wide16` or `op_wide32` prefix ([r245906](https://trac.webkit.org/r245906), added because Gmail had many 32-bit bytecodes; it saved at least 7 MB there). Each handler is emitted three times, once per width (`jsc:llint/LowLevelInterpreter.asm`).
  - **Mutable state apart.** Caches and profiles moved into a per-function *metadata table*, indexed by opcode and then by a metadata ID in the instruction (`jsc:bytecode/UnlinkedMetadataTable.h`).
  - **Result.** About 50% less bytecode memory, about 10% less memory overall on JS-heavy sites, and bytecode that is immutable and position-independent, which made a disk cache possible ([r240255](https://trac.webkit.org/r240255)).
  - **Cost.** Losing direct threading, and three loads to reach metadata: "a 10% interpreter slowdown, but … neutral when running with all JIT tiers enabled". Moving from direct to indirect threading by itself was neutral even without JITs.

### Dispatch

- `nextInstruction` loads the opcode byte and jumps through `opcodeMap`; the wide prefixes jump through `opcodeMapWide16`/`Wide32` (`jsc:llint/LowLevelInterpreter.asm`). The PC, bytecode base, metadata table and two NaN-boxing tag constants stay in callee-saved registers, so a type check is one register compare (`jsc:llint/LowLevelInterpreter64.asm`).

### Inline caches without generating code

- **Property access.** A `get_by_id` fast path loads the object's 32-bit structure ID, compares it with the one cached in metadata, and loads at the cached offset. The C++ slow path fills the cache by writing two fields; prototype caching waits for a hit count to reach zero (`jsc:llint/LLIntSlowPaths.cpp`). A `put_by_id` cache can also record a structure transition.
- **Calls.** `op_call` metadata holds the last callee and its code; the fast path jumps straight to it when the callee matches.
- **What it buys** (inference): patching a cache is two stores to data, with no executable-memory writes or instruction-cache flush. The 2021 "unlinked" Baseline JIT uses the same data-only ICs so its code is shared by every function from one source, +1% on Speedometer 2 ([r283083](https://trac.webkit.org/r283083)).

### Fast and slow paths

- Handlers branch to a C++ slow path on any miss. A slow path returns two words, the next PC and a call frame, an exception signal or a jump target (`jsc:llint/LLIntSlowPaths.cpp`).

### Tier-up, OSR and checkpoints

- **Counters.** The prologue adds 5, the epilogue 10 and each loop header (`loop_hint`) 1; crossing zero enqueues a Baseline compile on a background worklist. LLInt tiers up after about 500 points, Baseline to DFG after 1000 and DFG to FTL after 100,000, each scaled by bytecode size and other factors ([blog](https://webkit.org/blog/10308/speculation-in-javascriptcore/)).
- **OSR entry** happens at loop headers; **OSR exit** lands at bytecode boundaries, in Baseline or LLInt. Each exit site records flags so a failed speculation isn't repeated, and code is recompiled after 100 × 2^R exits.
- **Speed per tier** on JetStream 2, in ns per bytecode: LLInt 3.97, Baseline 1.71, DFG 0.349, FTL 0.225.
- **Checkpoints.** A bytecode may declare several steps, such as a varargs call's argument count and then the call. Optimized code can exit between them, and LLInt finishes the remaining steps (`jsc:bytecode/BytecodeList.rb`; `LLIntSlowPaths.cpp`).
- **One frame layout for all tiers:** caller frame, return PC, code block, callee, argument count, `this`, arguments above the frame pointer, locals below (`jsc:interpreter/CallFrame.h`). Baseline's variables sit where LLInt's do at every instruction boundary, so OSR between them is trivial ([FTL blog](https://webkit.org/blog/3362/introducing-the-webkit-ftl-jit/)).

## 3. Dispatch in a Rust interpreter

### Tail calls aren't stable

- RFC 3407 (explicit tail calls, `become`) is still open, last updated 2026-11-24; the feature is an experiment behind `#![feature(explicit_tail_calls)]` ([RFC](https://github.com/rust-lang/rfcs/pull/3407), [#112788](https://github.com/rust-lang/rust/issues/112788)). The 2026 project goal pairs it with `loop_match` (computed-goto codegen for a `match` loop, [RFC 3720](https://github.com/rust-lang/rfcs/pull/3720)) and names open problems on wasm and PowerPC ([goal](https://goals.rust-lang.org/2026/tail-call-loop-match.html)); its owners hope to stabilize in 2027. Neither is stable as of Rust 1.100.1. A `rust-preserve-none` calling convention is also unstable ([#151401](https://github.com/rust-lang/rust/issues/151401)).

### What the Rust interpreters do

- **Pulley** (Wasmtime). Typed register files, binops with destination and source registers, a one-byte opcode with an escape to a 16-bit extended opcode, and "macro ops" that fuse common sequences (`pulley/src/lib.rs`, `opcode.rs`). Two dispatch loops chosen by `cfg`: a `match` loop by default, and a tail-call loop through a function-pointer table, whose handlers take the interpreter state as separate arguments "to help get them all into registers" (`pulley/src/interp/tail_loop.rs`). Measured results were mixed: the `match` loop was 1.13–1.19× faster on two benchmarks and the tail loop 1.03–1.07× faster on others. The Pulley authors judge that "the biggest lever is probably reducing opcode count with macro-ops".
- **wasmi.** Version 0.32 moved from stack-based to register-based bytecode, up to 5× faster, CoreMark 657 → 1457 ([blog](https://wasmi-labs.github.io/blog/posts/wasmi-v0.32/)). Version 2.0 is about 2.2× faster again and offers three dispatch modes: direct-threaded (function pointers in the bytecode, fastest), indirect-threaded (an opcode and a table, "roughly 10–15% slower") and a portable `match` loop ([blog](https://wasmi-labs.github.io/blog/posts/wasmi-v2.0/)). On one code base, CoreMark measured 2820 for direct tail calls, 2357 for indirect tail calls (−17%), 1764 for a `match` loop (−38%) and 1133 for a call per instruction (−60%) ([#112788](https://github.com/rust-lang/rust/issues/112788)).
- **Stitch** relies on LLVM's sibling-call optimization on 64-bit targets, without a guarantee; its CoreMark is close to wasm3's ([README](https://github.com/makepad/stitch)).
- **wasm3** (C) ends each operation with a call to the next, with a fixed signature so the hot state maps onto argument registers ([notes](https://github.com/wasm3/wasm3/blob/main/docs/Interpreter.md)).

### Hazards and habits

- **A `match` loop** compiles to one shared indirect jump unless LLVM's tail duplicator copies the dispatch into each handler, which depends on size heuristics ([`TailDuplicator.cpp`](https://github.com/llvm/llvm-project/blob/main/llvm/lib/CodeGen/TailDuplicator.cpp)). Rust 1.92's MIR destination propagation merged both arms of a branch into one indirect jump in Stitch and wasmi, costing Stitch about 25% on CoreMark until worked around ([wasmi 2.0](https://wasmi-labs.github.io/blog/posts/wasmi-v2.0/)). Codegen of hot handlers needs watching across compiler updates.
- **Six arguments or fewer** in a handler's signature, so the state stays in registers (wasmi moves one into a float register to make it fit).
- **Validate once, then read unchecked.** wasmi's checked mode costs up to 20%.
- **Closure compilation** (boxed closures per node) gained about 10–15% over tree walking for Cloudflare's wirefilter ([blog](https://blog.cloudflare.com/building-fast-interpreters-in-rust/)), far less than register bytecode gives.

## 4. What this means for Cyallo

Inference throughout.

- **The three-operand form holds.** An accumulator saves bytes, but in a Rust interpreter it lives in memory like any register unless it is a handler argument, so it saves no loads or stores; three-operand instructions mean fewer dispatches, and each dispatch is where Rust pays most. This matches the design note's choice and LLInt, Pulley and wasmi 0.32.
- **What JavaScript needs and Cyallo doesn't.** Feedback on every arithmetic operation, value profiles on every load, NaN-boxing tag checks and the register optimizer for an AST-walking generator all exist because JavaScript has no static types. Typed MIR can emit `math.add.i64` with no feedback; only dynamic operations (objects, `dynamic` views, dynamic calls) and call sites worth devirtualizing need feedback.
- **What transfers.** Immutable bytecode with mutable state apart (LLInt's metadata table, which also keeps Rust's aliasing rules simple and lets tasks on several threads share bytecode); narrow operands with width prefixes and handlers specialized per width (V8 and LLInt; in Rust, monomorphized over a const generic); data-only inline caches; lazy feedback vectors; one budget for tier-up, safepoint polls and the stack check; deoptimization only at bytecode boundaries; and the baseline JIT keeping the interpreter's frame exactly (Sparkplug, LLInt/Baseline).
- **What needs machine code.** Pinned registers across handlers, sharing the native stack and calling convention with JIT code, and per-handler indirect jumps all need handlers that rustc doesn't produce reliably. The Rust interpreters get close by passing hot state as handler arguments and tail-calling through a table, which stable Rust only gets as an optimization, not a guarantee.
- **Cyallo's own risk.** Every V8 and JSC tier compiles from bytecode, so deopt and OSR maps come for free. Cyallo's Cranelift tiers compile from MIR, so MIR lowering must emit the maps from MIR locations to bytecode offsets and from MIR locals to bytecode registers at every point that can deopt or enter by OSR.
