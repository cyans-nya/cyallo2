# Open questions

Design decisions the docs need but do not make yet. Each one is yours to decide. When one is settled, write the answer into the [Design note](./design_note.md) and move it to *Settled* here. Question numbers are kept stable, so a new question gets the next unused number (Q21).

The options listed are a starting point. Where one is marked *Suggestion*, it is Claude's, not a decision.

## Settled

**Language and front end**

- **Not a compiled language.** No ahead-of-time compile step: code is interpreted, and hot code is JIT-compiled.
- **Error reporting (was Q1).** Syntax errors are reported up front. Type errors are reported only for referenced declarations, as in Zig, where "referenced" means reachable from the entry point, decided before running. Types are enforced at runtime.
- **Front end (was Q2).** The module tree comes from explicit `mod` declarations. Lexing, parsing and HIR run up front, per file, in parallel. AIR and later stages run only for reachable declarations.
- **Identifiers are interned (was Q8).**
- **Lang items (was Q9).** Desugared code refers to fixed lang items, never to identifiers that are looked up. Tools may display them by name (`Range`).
- **HIR desugarings.** `for`, `while`, `while let`, range literals and `?` are desugared in HIR. `?` lowers through Rust's `Try::branch` and `FromResidual`. `if let` is not desugared: it stays an `if` with a `let` condition, as in rustc.
- **Range literals (was Q11)** follow Rust's new `core::range` types.
- **Literals are Zig-style.** `.{ .. }` takes its type from context, and `Type{ .. }` names it.
- **Nightly toolchain (was Q12)**, pinned by date.
- **Lexer.** Tokens are a `u8` kind plus a `u32` start offset. Identifiers follow Unicode XID: a fast SIMD scan, with non-ASCII runs checked on a slow path. Keywords are recognised through the interner, seeded at fixed symbol numbers. SIMD uses 16 lanes everywhere to start with. Source buffers are padded with at least one vector width of zero bytes. See the [lexer reference](./lexer_reference.md).

**Functions and procedures**

- **`fn` is pure, `proc` is general.** Both can return a value. A `fn` doesn't read through `gc`, `rc`, `dynamic` or `object`, doesn't allocate `gc` values (owned allocation is allowed), takes no `&mut` parameters, and doesn't call a `proc`. Integer overflow panics, in a `fn` too, and panics are catchable; checked forms return an `Option` or `Result`. Running out of fuel or memory isn't visible inside a `fn`: it stops the computation at its boundary. Being a `fn` or a `proc` is *probably* part of a routine's type.
- **Types built by functions.** A `fn` can return a type, as in Zig. Parameters needed during checking are marked `const` (`fn List(const T: type) -> type`), not `comptime`, since there is no compile step. Running code during checking is bounded by fuel, since termination can't be proven. Fuel is counted as in Zig: each call and each loop iteration costs one. A type alias is a `const` item (`const Meters = f64;`), not Rust's `type Meters = f64;`. `type` is a built-in type name like `i32`, not a keyword.

**IR and execution**

- **Pipeline order (was Q5).** HIR → AIR → MIR → bytecode. **The CFG IR is named MIR.**
- **Bytecode (was Q6).** Register-based, with an unbounded register count per function and plain three-operand instructions (no accumulator). The interpreter runs it directly.
- **The Cranelift tiers compile from MIR + feedback (was Q6)**, unlike V8 and JSC, which compile from bytecode, because Cyallo's MIR carries static types. The lowering records offset → MIR location and register → local maps, for on-stack replacement and deoptimization.
- **Property access (was Q10).** `.foo` on a statically typed value is a place at a fixed offset. On an `object { .. }` or `dynamic` value it is an explicit lookup operation that records inline-cache feedback.
- **Tiers (was Q7).** Interpreter → Winch (baseline) → Cranelift efficiency (`opt_level = none`) → Cranelift performance (`opt_level = speed`). Both Cranelift tiers use the `backtracking` register allocator; `single_pass` was measured and rejected.

**Memory**

- **Storage (was Q3).** `T` is owned and Rust-like, and its owner decides where it lives. `gc T` is a pointer to a garbage-collected `T`, like a smart pointer. `rc T` is reference-counted. `gc` and dynamic typing are independent.
- **Weak pointers** are identity wrappers (the same bits as the strong pointer). `gc` → `weak gc` is implicit, `rc` → `weak rc` is explicit, and upgrading is always explicit and returns an `Option`.
- **`gc` pointers in non-gc memory.** A plain `gc T` is not allowed there. Use `pinned gc T` (the object never moves) or `indirect gc T` (an index into the root table). Both are registered roots and move-only. Slot registration was rejected because a plain memory copy of the containing value leaves the registered address stale.
- **Handle names (was Q15).** Cyallo `pinned gc T` and `indirect gc T`, with Rust counterparts `Pinned<T>` and `Indirect<T>`, the same root-table entries. Scoped native handles are Rust-only `Local<'s, T>`, which borrows its `HandleScope`'s lifetime.
- **References into `gc` objects.** Frame-local and not transferable: they can't leave the frame they were created in (not stored in the heap, returned, passed as an argument, or handed to another task), since only that frame's stack map knows their base. They are tracked as derived pointers (base + offset).
- **Native runtime code** uses handles in a V8-style `HandleScope`. Nova's handles were considered and set aside.

**Shape types**

- **Traits, `dynamic`, `object`.** A trait used as a type is a nominal view, dispatched through a vtable. `dynamic { .. }` is a structural view (an interface) of any value. `object { .. }` is an extensible record. All three are unsized; only `gc` can own an `object` (no `rc object` yet).
- **Optional view fields.** A field that may be missing is written `a?: T`, and reading it gives an `Option<T>`. A field without `?` is allowed only when the source guarantees it: a record field, or an object's declared field. Otherwise it is rejected with a diagnostic explaining why. `dynamic { .. }` without `..` is closed (undeclared fields are a compile error); with `..` it is open.
- **An object's declared fields are fixed**, like Python's `__slots__`: they can't be deleted or retyped. Properties added at runtime can be. Through a less specific type, such a delete fails at runtime. Contracts that views add to objects were considered and rejected.
- **View conversions and access (was Q13).** A conversion that can't fail is implicit. One needing a runtime check uses `as?` and gives an `Option`: back to a concrete type, or to a guaranteed field the static type can't show. An undeclared read `v.foobar` is an `Option<&dynamic { .. }>`, with `v.foobar as? T` as the typed shorthand. `delete` returns `Result<Option<T>, Fixed>`. Any view may delete the `?` fields it can name, closed views included.
- **Nested view coercion (was Q20): rejected for now.** A nested field's type must match exactly. Reading through a nested view would be sound, but writing through a `&mut` view of a `gc` field isn't. It can be allowed later without breaking code.
- **Converting a record to a view.** A record's shape never changes. A required view field that the source doesn't guarantee is a compile error: `MissingField`, or `FieldTypeMismatch` carrying both types. Extra source fields are hidden. An optional field an exact record can never have is allowed, with a warning.

**Concurrency and native code (was Q16)**

- **M:N tasks** on carrier threads.
- **Task stacks move**: they are copied to grow, as in Go, so stack maps record every reference, not only `gc` pointers.
- **Stack references stay in their stack.** A reference to a stack value may be stored only in that same stack. The heap or another task is a compile error. Go-style escape analysis may relax this later.
- **Native code runs on the carrier's stack.** Rust runtime code refers into a task's stack with a `StackRef<T>`: a task handle plus an offset from the stack's top, resolved on each use. Foreign code gets raw pointers only to memory that never moves: `std::unsafe` unmanaged memory or `pinned gc` values. A task inside a native call is pinned to its OS thread.
- **Blocking native code.** Async-aware native APIs where the OS supports them (network, timers, io_uring). Go-style hand-off of the scheduling slot for everything else, including blocking inside a callback. Native functions declare whether they may block, and undeclared foreign functions count as possibly blocking.

**Resources and isolation**

- **Isolating untrusted code is a goal.** The host decides what a loaded component can reach. Hostile code (Spectre-style side channels) needs its own process, so tasks and processes talk through channels.
- **Resource limits apply per group**, a unit of isolation such as a loaded component and every task it starts. Running out pauses the group and reports to its parent.
- **Each group has its own spans** in the shared collector, so its live `gc` memory is known after each marking cycle.

**Collector**

- **Plan.** Concurrent, and designed for moving from day one, but the first collector is a non-moving mark-sweep. Moving is added later by evacuating fragmented spans during a pause (V8-style), which needs no read barrier. See [the collector comparison](./gc_comparison.md).
- **Heap layout.** Go-style size-segregated spans with per-span mark bits, ready for Green Tea-style marking later.
- **Safepoints (was Q4).** The HotSpot scheme: poll at loop back edges and returns, and every call is a stack-map site. Native code is at a safepoint already. Each carrier has its own poll word. Placement rules are written in MIR/bytecode, and each tier chooses its mechanism. The optimizing tier may strip-mine counted loops.
- **Barriers (was Q14).** Go's hybrid write barrier, which records both the old and the new value, active only while marking. MIR has distinct operations for `gc` stores (with the barrier) and `gc` loads (a no-op hook for later read barriers). Upgrading a `weak gc` or registering a root during marking marks the target.

## Open

Syntax questions are numbered separately (S1–S27, all settled) in [Syntax](./syntax.md). Smaller undecided points are marked *Suggestion, not decided* in the design note, or listed under "Not yet designed" at its end.

### Q17. `fn` and `proc` details

See [Functions and procedures](./design_note.md#functions-and-procedures).

1. **Owned allocation in a `fn`.** Decided: allowed. Running out of memory is the boundary's problem.
2. **Shared `&T` parameters.** A `fn` reading through `&T` gets the same answer every time only if the value can't change while borrowed. *Suggestion:* allow `&T` to *plain data*, values that contain, at any depth, no `gc`, `rc`, `weak`, `dynamic` or `object`, no cells that allow mutation through a shared reference, and no raw pointers: numbers, `bool`, `char`, and records, tuples, arrays and enums built only from them. This depends on the borrow rules, which aren't designed yet.
3. **Checked operations.** Decided: integer overflow panics, inside a `fn` too, and a panic can be caught. Left: how panics are caught (see "Not yet designed" in the design note).
4. **`fn` in types.** Confirm that being a `fn` or a `proc` is part of a routine's type, with `fn` usable where `proc` is expected.
5. **Fuel during checking.** Counting is decided: one unit per call and per loop iteration, as in Zig. Left: the default limit (Zig's is 1,000); whether code can raise it, as with Zig's `@setEvalBranchQuota`, and if so the ceiling that stops untrusted code raising it without bound; and whether memory needs its own limit.
6. **Keywords.** Decided: the set in [Syntax](./syntax.md#keywords). `type` is a built-in type name, not a keyword.

### Q18. Resource groups

See [Resource groups](./design_note.md#resource-groups).

1. **Nesting.** Can a group create child groups with smaller limits, as Linux cgroups do? *Suggestion:* yes.
2. **What is limited.** CPU (fuel), owned memory, `gc` memory, and perhaps the number of tasks, channels or handles.
3. **How CPU fuel is checked.** *Suggestion:* at the existing safepoint polls.
4. **Owned memory.** How allocations through mimalloc are charged to a group.

### Q19. Isolation and channels

See [Isolation and channels](./design_note.md#isolation-and-channels).

1. **Threat model.** Which kinds of untrusted code share a process, and which need their own.
2. **What a message may carry.** *Suggestion:* owned values move between tasks of the same group; across a group or process boundary, data is copied and capabilities cross as handles, so no `gc` pointer ever crosses. *Plain data* (Q17.2) could be the set that may be copied.
3. **Revocation.** Cutting off a component's access to host objects it holds, for example with wrappers that can be revoked ("membranes", as in E and Hardened JavaScript).
4. **What carries over from old cyallo:** component worlds, `std::module::load` with explicit bindings, loaders, and scopes.
5. **How channels are implemented.** *Suggestion:* Go's design (direct hand-off into a parked receiver's slot, and running the woken task next), with the receiver's slot named by a `StackRef`, lock-free buffered channels as in crossbeam-channel, and a fast path the JIT can inline. See [Making channels fast](./design_note.md#isolation-and-channels).
