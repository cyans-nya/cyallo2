# Open questions

Design decisions the docs need but do not make yet. Each one is yours to decide. When one is settled, write the answer into the [Design note](./design_note.md) and move it to *Settled* here. Question numbers are kept stable, so a new question gets the next unused number (Q27).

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

**Traits and generics**

- **Generic bodies are checked once, against their bounds**, as in Rust, so a type error is reported in the component that wrote the body. Type-building `fn` calls are cached by their arguments, which must be comparable and hashable.
- **Bounds are written as the parameter's type:** `const T: Ord`, `const T: Eq + Hash`; `type` is the empty bound. No `where` clause.
- **Inferred parameters go in brackets** (`fn max[T: Ord](a: T, b: T)`), explicit ones in the parentheses. **Explicit instantiation is `::[..]`** (`max::[i64](1, 2)`), and a plain `e[..]` is always indexing. **`e.[..]` is dynamic specialization** through a `Specialize` trait (details in Q21).
- **Associated `const` items** for types the implementation decides (`Iterator`'s `Item`), **traits built by `fn`s** for types the trait's user decides (`From(T)`), as Rust splits them.
- **Monomorphization first**; Swift-style witness tables possibly later.
- **Rust's orphan rule, per component.** Default method bodies and Rust's rules for calling through `dyn` are accepted. Supertraits are wanted; their syntax is open.
- **Type identity.** A record bound to a `const` item, or built by a type-building `fn`, is nominal (declaring instance, declaration, `const` arguments). A record written inline is structural. `impl`s go on nominal types only.

**Components and `core`**

- **A component is one module tree** from an entry file, through explicit `mod` declarations. Old cyallo's file-tree probing is not taken.
- **`core` is given to every component**, as Rust's `core` is: old cyallo's pure std modules, with no authority. **`std` holds the authority** (fs, net, io, time, task, module, ..), reached only through bindings and worlds.
- **Unchecked operations are a dedicated `unsafe` component**, given to the init guest only. It replaces `std::unsafe` and old cyallo's `mem::manual`.
- **Lang items are bound by `#[lang = ".."]` attributes** on items in `core`'s source, never by name.
- **Worlds are `const` items** (`const Extension = world { import ..; export ..; };`), with `world`, `import`, `export` and `include` as contextual words. A component names its world with an attribute, `#![world(..)]`.
- **Runtime loading is needed but not immediate.** Its place is old cyallo's `std::module::load(loader.entry(..), bindings)` (Q22).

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
- **Native code runs on the carrier's stack.** Rust runtime code refers into a task's stack with a `StackRef<T>`: a task handle plus an offset from the stack's top, resolved on each use. Foreign code gets raw pointers only to memory that never moves: unmanaged memory from the `unsafe` component or `pinned gc` values. A task inside a native call is pinned to its OS thread.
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

Syntax questions are numbered separately (S1–S30; S16 lifetimes and S30 supertraits are open) in [Syntax](./syntax.md). Smaller undecided points are marked *Suggestion, not decided* in the design note, or listed under "Not yet designed" at its end.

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
4. **What carries over from old cyallo.** Moved to Q22. Decided so far: see *Components and `core`* above.
5. **How channels are implemented.** *Suggestion:* Go's design (direct hand-off into a parked receiver's slot, and running the woken task next), with the receiver's slot named by a `StackRef`, lock-free buffered channels as in crossbeam-channel, and a fast path the JIT can inline. See [Making channels fast](./design_note.md#isolation-and-channels).

### Q21. `Specialize`

See [Bounds and inferred parameters](./design_note.md#bounds-and-inferred-parameters). Decided: `e.[..]` specializes a value at runtime through a `Specialize` trait, as `e[..]` indexes through an indexing trait.

1. **The signature.** What the arguments are (types only, or any `const`-like values), what it returns (an associated `Output`?), and whether `specialize` is a `fn` or a `proc`.
2. **Its relation to `::[..]`.** Whether a generic routine used as a value implements `Specialize` automatically, so `f.[i32]` works where `f::[i32]` would, with the check moved to runtime.
3. **The desugaring.** *Suggestion:* lower `e.[a, b]` in HIR to a call of the lang item `<lang Specialize::specialize>`, as `?` is lowered, and lex `.[` as one token when the bytes are adjacent, as `.{` is. For now the parser reads `.` then `[` (so `e. [T]` is accepted too), and HIR carries the node over without desugaring it.

### Q22. Components and worlds

See [Components and `core`](./design_note.md#components-and-core) and old cyallo's `docs/component-worlds/`. Decided: the points under *Components and `core`* above.

1. **What carries over from old cyallo's world design:** SDK packages (worlds and interface declarations only), the generated `W::Env` record and `W::Exports` type, opaque types bound by `impl interface`, closed exports, versioning, interface digests and the load handshake.
2. **The loading API.** Old cyallo's last revision: `std::module::load(loader.entry(path), bindings)`, a `Loader` trait, `Bindings`, uniform not-found, packed sources. Needed, but not immediately.
3. **Naming the `unsafe` component.** *Assumed:* it is reached as a root path like any other bound component (`unsafe::..`). `unsafe` is a keyword, so the parser would have to accept `unsafe::` as the start of a path (it can tell it from `unsafe {`), or the component gets another name.
4. **The world attribute.** *Assumed:* an inner attribute at the top of the entry file, which the parser now reads (`#![..]` anywhere else is an error).
5. **Instances.** Old cyallo made every load a new instance with its own types (generative), and shared an instance only by passing it. *Suggestion:* keep this; type identity above already includes the declaring instance.

### Q23. `core` and name resolution

See [Analyzed IR](./design_note.md#analyzed-ir) and the `OPEN:` notes in `core/`. Writing `core` and resolving names in it raised these:

1. **The prelude.** Which names every module sees without `use`: at least `Option`, `Some`, `None`, `Result`, `Ok`, `Err`? Without one, `Some(x)` doesn't resolve outside `core`.
2. **Private items.** What a private item is visible to: its module and the modules inside it (Rust), or its whole component (old cyallo's proposal). Not checked yet.
3. **Variants of a type built by a `fn`.** `Option` is `fn Option(const T: type) -> type { enum { .. } }`, so `Option::Some` doesn't name a variant. Inside an `impl` it is `Self::Some`; elsewhere it isn't decided.
4. **The type of a trait value.** What a trait-building `fn` returns (`fn FromResidual(const R: type) -> ??`). `core` writes `type` for now.
5. **How a `fn` iterates.** `Iterator::next` takes `&mut self`, so it is a `proc`, and a `fn` can't call a `proc` or take `&mut`: as written, a `fn` can't contain a `for` loop.
6. **Constraining an associated `const` in a bound**, such as `IntoIterator`'s `IntoIter` being an `Iterator` with the same `Item`.
7. **Operators.** Whether `==`, `<` and the others are written through traits (`Eq`, `Ord`), as in Rust.
8. **Built-in types.** *Assumed:* Rust's primitive types, plus `string` and `type`. Whether `str` stays, and what `string` is.

### Q24. Provisional choices in the front end

Choices the parser, HIR and AIR make where the docs are silent. Each follows Rust unless it says otherwise, is cheap to change, and is marked `PROVISIONAL` or *Assumed* where it is made. Confirm them, or say which to change.

**Parser** (`crates/cyallo-parser`)

1. `gc`, `rc` and `delete` bind like the other prefix operators: `gc a + b` is `(gc a) + b`.
2. `v as? T?` needs parentheses, `(v as? T)?`, as a postfix after a cast does in Rust.
3. `Path {` is a typed literal except in the head of `if`, `while`, `match` and `for`.
4. A closure body reaches as far right as an expression can: `fn |x| x + 1` is `fn |x| (x + 1)`.
5. After `::`, a keyword is a plain name, so `std::gc::pin` parses without a raw identifier.
6. A type-building call's argument is read as a type unless it starts with a literal, `-` or `{`: `Buf(16)` is a value, `Buf(N)` a path.
7. Words that can only start a type (`record`, `enum`, `trait`, `dyn`, ..) are allowed in expression position, as the value of a type-building `fn`.
8. `weak`, `pinned` and `indirect` without the pointer they need are errors; the docs list four forms.
9. Inline `mod name { .. }` is allowed.
10. `use` takes Rust's `as` renames, `*` globs and nested groups.
11. Brackets after `impl` are a slice type when `{` or `for` directly follows the closing `]` (`impl [u8] { .. }`), and generic parameters otherwise.
12. `world { .. }` is recognised only in expression position, from the word `world` directly followed by `{`. Inside it, `import path as name;` and `import path { members }` come from old cyallo.
13. Nested block comments (lexer, `trivia.rs`); also listed in [Syntax](./syntax.md#still-open).

**HIR** (`crates/cyallo-hir`)

1. **D1.** `break value` in a `for` is reported during lowering, for every file, as rustc does, not only for reachable code.
2. **D7.** `for` lowers to its `let` form, `let pat = match next(&mut iter) { Some(x) => x, None => break };`, rather than to a `match` around the body. Which is right depends on how long temporaries live, which is not designed.
3. A generated node's range is the whole construct it came from (the `for` loop, the `?` expression), and generated bindings are numbered `<_1>`, `<_2>`, .. per file.

**AIR** (`crates/cyallo-air`), following Rust

1. **D2–D5, labels and jumps.** Labels are resolved in AIR. `break` and `continue` outside a loop, an unknown label, `continue` to a block's label, `break value` leaving a `while` or `for`, an unlabeled jump inside a labeled block, and an unlabeled jump in a `while` condition are errors (Rust's E0268, E0426, E0696, E0571, E0695, E0590). Labels don't reach into closures, items or types (D6).
2. One namespace per module; `use` items resolved in any order; an explicit name shadows a glob.
3. A bare name in a pattern that names a `const` is a path pattern, not a binding.
4. A lang item that is a member (`Option`'s `Some`, `Iterator::next`) is found by name inside the item that carries `#[lang = ".."]`.
5. An `impl` is reachable when the item its self type names is, and its trait too.
6. Tools (the language server) take the nearest `main.ya` or `lib.ya` in an enclosing folder as the entry of a file's module tree.

### Q25. Keywords and line breaks (from the lexer review)

1. **Strict or contextual keywords.** There are no raw identifiers (`r#name`), so a keyword can never be a name, and `delete`, `type`-like words, `object`, `record`, `weak` and the others can't be field or method names. Keep them strict and add raw identifiers later, or make Cyallo's own words contextual, as `world`, `import`, `export` and `include` already are (S29)?
2. **Reserved words.** Rust reserves `abstract`, `become`, `box`, `do`, `final`, `macro`, `override`, `priv`, `typeof`, `unsized`, `virtual`, `yield`, `try` and `gen` for later. Reserve any?
3. **A lone `\r`.** Strings end at a lone `\r`, and the language server counts it as a line break, as the protocol says. Comments, `line_col` in the CLI and the rest of the lexer treat it as ordinary text. One rule for every tool?
4. **`cyallo pretty` output.** It prints the file's bytes as they are, so escape sequences in a hostile file reach the terminal. Reports already show control characters as pictures; do the same for the highlighted output?
5. **A perfect hash for keywords.** The review measured +10–15% on realistic code and about 2× on keyword-dense text. It would replace recognising keywords through the interner (settled above), so it waits for your call.

### Q26. Type checking

See the [Type checking reference](./type_checking_reference.md#what-carries-over-to-cyallo), which lays out the options with sources. These come first, since the checker's shape depends on them:

1. **`List(T)` inside a generic body.** Bodies are checked once ([Checking](./design_note.md#checking)), so what can a body know about a type-building call with a parameter in it? (a) Nothing but its identity, until the parameter is known; (b) what evaluating it with `T` as a symbol shows, as Lean and Idris do; (c) check each instance, as Zig does, which the decision rules out across components; (d) allow parameters only as standalone arguments, as Rust does.
2. **The inference engine.** Rust-style unification, bidirectional checking with local inference only, or bidirectional with greedily solved variables.
3. **Numeric literals.** Rust's defaulted literal variables, Zig's unbounded literal type that coerces when the value fits, or a lang-item trait with a default, as Lean does.
4. **A `.{ .. }` literal with no expected type.** An error asking for an annotation (Zig), or a structural record that can convert later.
5. **Fuel details** (with Q17.5): whether a depth limit is needed besides the step limit, and whether a memoized call charges its fuel again on a cache hit, as Zig does.

Operators (Q23.7) and method resolution belong here too; the reference covers both.

