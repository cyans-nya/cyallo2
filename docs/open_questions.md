# Open questions

Design decisions the docs need but do not make yet. Each one is yours to decide. When one is settled, write the answer into the [Design note](./design_note.md) and move it to *Settled* here. Question numbers are kept stable, so a new question gets the next unused number (Q30).

The options listed are a starting point. Where one is marked *Suggestion*, it is Claude's, not a decision.

## Settled

**Language and front end**

- **Not a compiled language.** No ahead-of-time compile step: code is interpreted, and hot code is JIT-compiled.
- **Error reporting (was Q1).** Syntax errors are reported up front. Type errors are reported only for referenced declarations, as in Zig, where "referenced" means reachable from the entry point, decided before running. Types are enforced at runtime. This is the rule for a run; tools check every declaration.
- **Front end (was Q2).** The module tree comes from explicit `mod` declarations. Lexing, parsing and HIR run up front, per file, in parallel. In a run, AIR and later stages run only for reachable declarations.
- **Identifiers are interned (was Q8).**
- **Lang items (was Q9).** Desugared code refers to fixed lang items, never to identifiers that are looked up. Tools may display them by name (`Range`).
- **HIR desugarings.** `for`, `while`, `while let`, range literals and `?` are desugared in HIR. `?` lowers through Rust's `Try::branch` and `FromResidual`. `if let` is not desugared: it stays an `if` with a `let` condition, as in rustc.
- **Range literals (was Q11)** follow Rust's new `core::range` types.
- **Literals are Zig-style.** `.{ .. }` takes its type from context, and `Type{ .. }` names it. Both are the language's own, and a type can't change them.
- **User-defined initializers (S31, S32).** `Path::[a, b]` builds from a list, and `Path::{ .. }` hands its braces to the type, which returns a value. `::[..]` instantiates only when `(` follows; otherwise it is a list. What they call is open (Q27).
- **Front-end stack.** The front end runs on threads with an 8 MiB stack by default. A library caller sets it through an options value; the command line takes it from an environment variable, read once at the start.
- **Tree height is limited**, and the limit is configurable. The playground uses a lower one.
- **Chains are flat** in the tree (binary operators of one precedence level, `else if`s). The parser stays a recursive one, not a breadth-first one.
- **Parser choices from Q24** (items 1 for `gc` and `rc`, 2, 3, 5, 6, 7 and 12) are agreed.
- **Diagnostics name the mistake** for a closure written without `fn` or `proc` (also after `return` and `break`) and for `::<..>`.
- **Nightly toolchain (was Q12)**, pinned by date.
- **Lexer.** Tokens are a `u8` kind plus a `u32` start offset. Identifiers follow Unicode XID: a fast SIMD scan, with non-ASCII runs checked on a slow path. Keywords are recognised through the interner, seeded at fixed symbol numbers. SIMD uses 16 lanes everywhere to start with. Source buffers are padded with at least one vector width of zero bytes. See the [lexer reference](./lexer_reference.md).

**Functions and procedures**

- **`fn` is pure, `proc` is general.** Both can return a value. A `fn` doesn't read through `gc`, `rc`, `dynamic` or `object`, doesn't allocate `gc` values (owned allocation is allowed), takes no `&mut` parameters, and doesn't call a `proc` it wasn't given. Integer overflow panics, in a `fn` too, and panics are catchable; checked forms return an `Option` or `Result`. Running out of fuel or memory isn't visible inside a `fn`: it stops the computation at its boundary. Being a `fn` or a `proc` is *probably* part of a routine's type.
- **Purity follows the arguments.** A `fn` is normally pure, but a call that passes it a `proc` or an impure `fn` is impure. A `const` declaration requires a pure context, so it rejects such a call. This stands unless a better design is found.
- **Types built by functions.** A `fn` can return a type, as in Zig. Parameters needed during checking are marked `const` (`fn List(const T: type) -> type`), not `comptime`, since there is no compile step. Running code during checking is bounded by fuel, since termination can't be proven. Fuel is counted as in Zig: each call and each loop iteration costs one. A type alias is a `const` item (`const Meters = f64;`), not Rust's `type Meters = f64;`. `type` is a built-in type name like `i32`, not a keyword.

**Traits and generics**

- **Generic bodies are checked once, against their bounds**, as in Rust, so a type error is reported in the component that wrote the body. Type-building `fn` calls are cached by their arguments, which must be comparable and hashable.
- **Bounds are written as the parameter's type:** `const T: Ord`, `const T: Eq + Hash`; `type` is the empty bound. No `where` clause.
- **Inferred parameters go in brackets** (`fn max[T: Ord](a: T, b: T)`), explicit ones in the parentheses. **Explicit instantiation is `::[..]`** (`max::[i64](1, 2)`), and a plain `e[..]` is always indexing. **`e.[..]` is dynamic specialization** through a `Specialize` trait (details in Q21).
- **Associated `const` items** for types the implementation decides (`Iterator`'s `Item`), **traits built by `fn`s** for types the trait's user decides (`From(T)`), as Rust splits them.
- **Monomorphization first**; Swift-style witness tables possibly later.
- **Rust's orphan rule, per component.** Default method bodies and Rust's rules for calling through `dyn` are accepted. Supertraits are written `trait: Eq + Hash { .. }` (S30).
- **Type checking (Q26).** Bodies are inferred Rust-style, with unification variables and expected types as hints. Numeric literals are Zig-style: an unbounded literal type that converts when the value fits. A `.{ .. }` literal with no expected type has the structural record type of its fields.
- **Strings (Q23.8).** No `str`. `utf8` and `utf16` are unsized text behind a fat pointer, `Utf8` and `Utf16` the owned, heap-allocated forms, and `string` a JavaScript-like string the runtime may represent as it likes. A `string` is immutable and always lives under `gc`: a plain `string` is rejected, as an unsized type is, and only `gc string` is accepted for now. A string literal has a literal type, `<string>`, that becomes `&utf8` or `&utf16` from the type expected where it is used, and `&utf8` when nothing says; never a `gc string` or owned text, which take an explicit conversion. The reference is bound to its source file, whose unloading can't be predicted, so its lifetime is the body it is written in (Q32): it can be passed down into calls but not returned or stored. To keep or hand out text, convert it. `Utf8` wraps a `Vec(u8)` and `Utf16` a `Vec(u16)`, each its own named type carrying the encoding's guarantee: both, and `&utf8` and `&utf16`, are always well-formed. Slicing is by code-unit offset, checked, as in Rust (`&s[a..b]` panics off a character boundary, `s.get(a..b)` gives `None`), with Rust's helper iterators: `bytes`, `units`, `chars`, `char_indices`. `&utf8` and `&utf16` are fat pointers whose pointer is opaque and whose length can only be read or reduced; slicing moves the pointer forward and shrinks the length.
- **Callables (Q17.7, Q17.8).** Every `fn` value is pure, since a `fn` closure captures only plain data. `proc(T) -> U` takes any callable and `fn(T) -> U` only a pure one; there is no `Callable` trait. A `const` may hold a `proc` value. A closure can be `unsafe proc`; a host never accepts an `unsafe proc main`.
- **Initializers and `Specialize` (Q21, Q27).** `Path::[..]` calls the lang-item trait `FromList` and `Path::{ .. }` calls `FromFields`, whose braces are a literal of its `Fields` record. A type-building call may come before `::` (`Vec(i32)::[1, 2]`), `Vec::[0; 16]` passes the repeated array, and neither form is a pattern. `e.[..]` takes types only, through `Specialize(Args)` with a `proc specialize`; a generic routine implements it itself; `e.[..]` lowers to a lang-item call.
- **Native routines.** A routine the runtime implements is a routine with no body and the attribute `#[native]`, or `#[native(blocking)]` if it may block. The runtime finds the implementation by the item's path in its component, in a table for each built-in component, and a missing one is a load error. Only the built-in components (`core`, `std`, `raw`) may declare one, and one may be a `fn` when the runtime guarantees it is pure. `extern` is no longer a keyword; foreign functions will be declared with an attribute in the `raw` component, such as `#[foreign(lib = "c")]`.
- **Visibility (Q23.2, reversed).** Three levels: an unmarked item is visible in its whole component, `pub` exports it to other components, and `priv` restricts it to its module and the modules inside it (S18). `priv` is a keyword. This replaces Rust's rule and "`pub` only".
- **Field visibility.** A field takes its record's visibility unless marked `priv`, which hides it outside the module that declares the record and the modules inside it (`record { priv bytes: Vec(u8) }`). `pub` on a field is an error. Only named records hide fields: an inline structural record's fields, and `dynamic { .. }` fields, take no marker. A `pub` field can be read and written; read-only access is a method that returns a reference (F7).
- **Hidden fields (Q30).** A field is hidden from code outside its module if it is `priv`, and from other components if its record isn't `pub`. A hidden field can't be read, written, or named in a literal or a pattern (a pattern ending in `..` is fine). A record with a hidden field is built only by its own routines, `FromList` or `FromFields`, never by a literal, `.{ .. }` or `..base`. A conversion between a nominal and a structural record needs every field involved to be visible. A `dynamic { .. }` view and reflection see a hidden field as absent. Hidden fields still count for layout, "contains `gc`" and `Plain`. An enum's variants take the enum's visibility and accept no marker; an `object`'s declared fields follow the record rules and its runtime properties have none. A non-`pub` type in a `pub` signature is a warning. A `_` as the last member (`record { x: f64, _ }`, `enum { A, B, _ }`) lets a named type grow: other components can't build it by a literal, and their patterns and `match`es must allow for more.
- **The manifest (Q31).** A component is a folder with a `cyallo.toml` (TOML) declaring `[component]` (name, version, entry), `[world]` and `[imports]`. A file belongs to the nearest manifest above it, and a file with none is a component of its own. Modules are still declared with `mod`. Imports are paths for now.
- **References and moves (Q32, Q29).** Rust's rules with named lifetimes: references may be stored and returned, many `&T` or one `&mut T`, moves by default with a declared `Copy` marker the compiler checks (Q36.3) and explicit `Clone`, destructors where Rust runs them, and closures bounded by what they borrow. A string literal's reference lives only for the body it is written in. Lifetimes are written as in Rust, a type-building `fn` takes one as a bare parameter (`Parser('a, T)`), and there is no `'static`: `T: Owned` replaces `T: 'static`. A call taking `&mut` to non-plain data is impure, with a computed `Plain` marker.
- **Mutation through `gc` (Q34).** JavaScript-style and checked statically: fields are read and written through any `gc` pointer; a reference into a `gc` object ends at the next gc effect (a `proc` call, a write through `gc`, dropping non-plain data) and may be passed to a `fn` but not a `proc`. No cells within a task, no runtime panics. A mutable `gc T` stays in its task; `frozen gc T` is shared between tasks, created frozen, with `T: Sync`, so `frozen gc Mutex(T)` is Rust's `Arc<Mutex<T>>`. `Send` and `Sync` are computed as in Rust, and `#[not(..)]` gives one up on purpose.
- **Operators and methods (Q35).** Operators go through traits shaped as Rust's (`Add(Rhs)` with `Output`, `AddAssign(Rhs)`, `Index`, `Neg`, `Not`), with Rust's four comparison traits. Method calls look through `&`, `gc`, `frozen gc`, `rc`, `Box` and a `Deref` trait; `impl`s on built types match by the call; on `object` and `dynamic`, `o.f()` falls back to calling a property. An operator may be a `proc` only on data that isn't plain, so a generic `fn` using `+` on `T` needs `T: Plain`.
- **Panic names.** `core::panicking::panic` raises a panic and `core::panicking::catch` catches one.
- **Owned memory in `core`.** `Vec(T)` and `Box(T)` are native types, declared as native type-building `fn`s (`#[native] pub fn Vec(const T: type) -> type;`) with native methods. `Utf8` and `Utf16` wrap them. `gc string` converts with `string::from_utf8` and `s.to_utf8`, which are `proc`s. The `Panic` record has a `Utf8` message and a `Vec(Panic)` of suppressed panics; `panic` and `catch` are native routines.
- **Errors and panics (Q28).**
  - A destructor that panics during unwinding has its panic attached to the first one, as a suppressed panic, and every other destructor still runs. An uncaught panic ends its task and reports to the group's parent. Unwinding through a `fn` only frees memory. JIT frames deoptimise to the interpreter, which unwinds them.
  - A panic is caught with `core::panicking::catch(fn || ..)`, which returns a `Result(T, Panic)`, as Rust's `catch_unwind` does. A panic that nothing catches ends its task. A `catch { .. }` form may come later, as sugar.
  - A `Panic` is a record in `core`: a typed `kind` (`Overflow`, `IndexOutOfBounds`, `Explicit`, ..), an owned message, the source location, and the panics suppressed while unwinding.
  - `core::panicking::panic(kind, message)` raises one. It returns `never`, the built-in type of expressions that don't finish, which also types `return`, `break` and a `loop` without a `break`.
  - Destructors are Rust's `Drop`: a lang-item trait with `proc drop(&mut self)`, run at the end of a scope and during unwinding. `gc` values have no destructors and no finalizers, for now: a resource inside one is closed explicitly, or by its group when the group ends.
  - No `panic = abort` mode for now.
  - `?` works on `Option` and `Result`. In a routine that returns `Result(U, F)`, `?` on a `Result(T, E)` converts `E` with `From(E)`. `?` never mixes `Option` and `Result`.
- **Purity and visibility (Q17, Q23).** Being a `fn` or a `proc` is part of a routine's type. A `fn` may take `&T` and `&mut T` to plain data, so `Iterator::next` is a `fn` and a `fn` can loop with `for`. A bound can constrain an associated `const`: `Iterator[Item = T]`.
- **Evaluation during checking (Q26, Q17.5).** Only type-building `fn`s unfold, evaluation stops at a branch on a symbolic value, and stopped calls compare by `fn` and arguments. Fuel: 100,000 steps by default, `#[fuel(n)]` up to the host's ceiling, a depth limit, and cached calls charged again.
- **Names (Q23).** A prelude of Rust's set (`core::prelude`, glob-imported). `Option::Some(x)` names a variant through the `fn` that builds `Option`. A trait value has type `constraint` (Q42). Operators go through traits, with built-in rules for primitive types.
- **Type-building calls in generic bodies (Q26.1).** A call such as `List(T)` in a body checked once is evaluated with `T` as a symbol, as Lean and Idris do, so the body sees what the evaluation shows. Evaluation stops where it would branch on `T`.
- **Unsafe routines.** `unsafe proc` exists; `unsafe fn` doesn't, since unchecked operations are all `proc`s, and a `fn` has no `unsafe` blocks.
- **The entry point is the host's business.** The AIR crate has no `main` in it. A host keeps an analyzer and asks it for each declaration it will run, such as `main`; what several of them share is analyzed once. It requires of the declaration what it needs (for `main`, a plain `proc` with no type parameters), lowers what is new to MIR and executes. Tools (`cyallo check`, the editor, the playground) check every declaration and need no entry point.
- **Type identity.** A record bound to a `const` item, or built by a type-building `fn`, is nominal (declaring instance, declaration, `const` arguments). A record written inline is structural. `impl`s go on nominal types only.

**Components and `core`**

- **A component is one module tree** from an entry file, through explicit `mod` declarations. Old cyallo's file-tree probing is not taken.
- **`core` is given to every component**, as Rust's `core` is: old cyallo's pure std modules, with no authority. **`std` holds the authority** (fs, net, io, time, task, module, ..), reached only through bindings and worlds.
- **Unchecked operations are a dedicated `raw` component** (Q22.3), given to the init guest only. It replaces `std::unsafe` and old cyallo's `mem::manual`.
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
- **Native code runs on the carrier's stack.** Rust runtime code refers into a task's stack with a `StackRef<T>`: a task handle plus an offset from the stack's top, resolved on each use. Foreign code gets raw pointers only to memory that never moves: unmanaged memory from the `raw` component or `pinned gc` values. A task inside a native call is pinned to its OS thread.
- **Blocking native code.** Async-aware native APIs where the OS supports them (network, timers, io_uring). Go-style hand-off of the scheduling slot for everything else, including blocking inside a callback. Native functions declare whether they may block, and undeclared foreign functions count as possibly blocking.

**Resources and isolation**

- **Isolating untrusted code is a goal.** The host decides what a loaded component can reach. Hostile code (Spectre-style side channels) needs its own process, so tasks and processes talk through channels.
- **Resource limits apply per group**, a unit of isolation such as a loaded component and every task it starts. Running out pauses the group and reports to its parent.
- **Each group has its own spans** in the shared collector, so its live `gc` memory is known after each marking cycle.
- **Groups share no memory, and every resource has one owning group**, as in the WebAssembly component model. Values cross by copy. A handle crosses as `own` (ownership moves) or `borrow` (lent for one call). A call across groups runs in, and is charged to, the callee's group. Long-lived access to another group's resource is a revocable capability. Killing a group closes what it owns and revokes what it handed out. Explicit shared memory of plain data may come later.

**Collector**

- **Plan.** Concurrent, and designed for moving from day one, but the first collector is a non-moving mark-sweep. Moving is added later by evacuating fragmented spans during a pause (V8-style), which needs no read barrier. See [the collector comparison](./gc_comparison.md).
- **Heap layout.** Go-style size-segregated spans with per-span mark bits, ready for Green Tea-style marking later.
- **Safepoints (was Q4).** The HotSpot scheme: poll at loop back edges and returns, and every call is a stack-map site. Native code is at a safepoint already. Each carrier has its own poll word. Placement rules are written in MIR/bytecode, and each tier chooses its mechanism. The optimizing tier may strip-mine counted loops.
- **Barriers (was Q14).** Go's hybrid write barrier, which records both the old and the new value, active only while marking. MIR has distinct operations for `gc` stores (with the barrier) and `gc` loads (a no-op hook for later read barriers). Upgrading a `weak gc` or registering a root during marking marks the target.

## Open

Syntax questions are numbered separately (S1–S37; S33 naming an outer `self` and S37's many-item raw pointer are deferred) in [Syntax](./syntax.md). Smaller undecided points are marked *Suggestion, not decided* in the design note, or listed under "Not yet designed" at its end.

### Q17. `fn` and `proc` details

See [Functions and procedures](./design_note.md#functions-and-procedures).

1. **Owned allocation in a `fn`.** Decided: allowed. Running out of memory is the boundary's problem.
2. **References in a `fn`.** Decided: a `fn` may take `&T` and `&mut T` to *plain data*: values that contain, at any depth, no `gc`, `rc`, `weak`, `dynamic` or `object`, no cells that allow mutation through a shared reference, and no raw pointers. Changing a caller's plain data through `&mut` is still deterministic, as with Haskell's `ST`. Left: whether the borrow rules (not designed) add anything.
3. **Checked operations.** Decided: integer overflow panics, inside a `fn` too, and a panic can be caught. Panics are caught with `core::panicking::catch` (Q28).
4. **`fn` in types.** Decided: being a `fn` or a `proc` is part of a routine's type, and a `fn` can be used wherever a `proc` is expected.
5. **Fuel during checking.** Decided: one unit per call and per loop iteration, as in Zig; a default limit of 100,000 steps (a placeholder, to be tuned); code may raise it for a declaration with `#[fuel(n)]`, up to a ceiling the host sets for the group; a separate limit on how deeply calls nest; and a memoized call is charged its fuel again on a cache hit, so success never depends on what was evaluated first. Decided too: evaluation during checking has a memory limit the host sets, as it sets the fuel ceiling. *Built:* the fuel, the nesting limit, and a memory limit counted in values; `#[fuel(n)]` and the host's settings are not read yet.
6. **Keywords.** Decided: the set in [Syntax](./syntax.md#keywords). `type` is a built-in type name, not a keyword.
7. **`unsafe`.** Decided: a `proc` can be `unsafe proc`, a `fn` never, and unchecked operations are all `proc`s, so a `fn` has no `unsafe` blocks either, and nor does a `const` declaration, which is a pure context. A `proc` closure can be `unsafe` too: `unsafe proc [..] |x| ..`. A host never accepts an `unsafe proc main`. Left: calls are not checked yet, and no host runs programs yet, so nothing enforces the rule on `main`.
8. **Impure arguments.** Decided: see *Purity follows the arguments*. A `fn` closure captures only plain data, so it never holds a `proc`, and every `fn` value is pure. There is no `Callable` trait: a parameter of type `proc(T) -> U` takes any callable, and one of type `fn(T) -> U` only a pure one. A `const` may hold a `proc` value; only calling it is impure. Nothing checks this yet.

### Q18. Resource groups

See [Resource groups](./design_note.md#resource-groups).

1. **Nesting.** Decided: a group can create child groups with smaller limits, as Linux cgroups do.
2. **What is limited.** Decided: owned memory, `gc` memory, and the number of tasks, channels and handles, which the runtime counts and enforces itself. CPU is limited through the operating system's primitives where it has them (cgroups, job objects, thread CPU time); how, per platform, is open.
3. **How CPU fuel is checked.** *Suggestion:* at the existing safepoint polls.
4. **Owned memory.** How allocations through mimalloc are charged to a group.

### Q19. Isolation and channels

See [Isolation and channels](./design_note.md#isolation-and-channels).

1. **Threat model.** Decided: the host chooses among several isolation models: runtime isolation (groups in one runtime), thread isolation, and process isolation. Dangerously untrusted or unsafe code is isolated in its own process, since in-process isolation is only as strong as the interpreter and JIT.
2. **What a message may carry.** Decided across groups: copied data, and handles as `own` or `borrow` (see *Resources and isolation* above). Left: what counts as plain data that may be copied (Q17.2), and moving owned values between tasks of the same group Decided (Q34): an owned value moves if it is `Send`; a mutable `gc` stays in its task, and a `frozen gc` may cross.
3. **Revocation.** Decided: long-lived access to another group's resource is a revocable capability, and a call through one that was revoked returns an error with a denied variant. Left: how a capability is represented.
4. **What carries over from old cyallo.** Moved to Q22. Decided so far: see *Components and `core`* above.
5. **How channels are implemented.** *Suggestion:* Go's design (direct hand-off into a parked receiver's slot, and running the woken task next), with the receiver's slot named by a `StackRef`, lock-free buffered channels as in crossbeam-channel, and a fast path the JIT can inline. See [Making channels fast](./design_note.md#isolation-and-channels).

### Q21. `Specialize`

See [Bounds and inferred parameters](./design_note.md#bounds-and-inferred-parameters). Decided: `e.[..]` specializes a value at runtime through a `Specialize` trait, as `e[..]` indexes through an indexing trait.

1. **The signature.** Decided: the arguments are types only, static types that reflection can give, not arbitrary values. The trait is built by a `fn`: `Specialize(Args)`, with `const Output: type` and `proc specialize(&self, args: Args) -> Self::Output`. It is a `proc`, so a registry can implement it; a generic routine's own specialization is pure, and the checker can see that.
2. **Its relation to `::[..]`.** Decided: a generic routine used as a value implements `Specialize` itself, so `f.[i32]` works where `f::[i32](..)` would, checked at runtime instead.
3. **The desugaring.** Decided (to build after components and operators are settled): `e.[a, b]` lowers in HIR to a call of the lang item `<lang Specialize::specialize>`, as `?` is lowered, and `.[` is one token when the bytes are adjacent, as `.{` is. Waits for the trait's signature (item 1); until then the parser reads `.` then `[`, and HIR carries the node over.

### Q22. Components and worlds

See [Components and `core`](./design_note.md#components-and-core) and old cyallo's `docs/component-worlds/`. Decided: the points under *Components and `core`* above.

Agreed as the target (built when a runtime exists): see [Loading](./design_note.md#loading).

1. **What carries over from old cyallo's world design:** decided, as in Loading. Before that, the list was: SDK packages (worlds and interface declarations only), the generated `W::Env` record and `W::Exports` type, opaque types bound by `impl interface`, closed exports, versioning, interface digests and the load handshake.
2. **The loading API.** Decided as the target: old cyallo's last revision, `std::module::load(source.entry(path), bindings)`, with `Manifest::parse` backed by `cyallo-manifest`, uniform not-found, and packed sources. Built when a runtime exists.
3. **Naming the unchecked component.** Decided: it is `raw`, reached as a root path like any other bound component: `unsafe { raw::write(ptr, 0) }`. `unsafe::` would have needed a special case in the parser and read twice.
4. **The world attribute.** Replaced (Q31): a component's world is declared in its `cyallo.toml`, and `#![world(..)]` is an error.
5. **Instances.** Decided: as in old cyallo, every load is a new instance with its own types (generative), and an instance is shared only by passing it. Type identity already includes the declaring instance.

### Q23. `core` and name resolution

See [Analyzed IR](./design_note.md#analyzed-ir) and the `OPEN:` notes in `core/`. Writing `core` and resolving names in it raised these:

1. **The prelude.** Decided: Rust's set. `core::prelude` is a module of `pub use` items (`Option`, `Some`, `None`, `Result`, `Ok`, `Err`, and the traits that methods and operators need: `Eq`, `Ord`, `Iterator`, `IntoIterator`), glob-imported into every module of a component that has `core`, so a module's own names shadow it.
2. **Private items.** Decided at first: Rust's rule. Reversed: an unmarked item is visible in its whole component, `pub` exports it to other components, and `priv` restricts it to its module and the modules inside it (S18). Rust's rule made every helper shared between two modules of one component need `pub`, which then also exported it.
3. **Variants of a type built by a `fn`.** Decided: `Option::Some(x)` names the variant through the `fn`: its body is evaluated with `T` as a symbol (Q26.1), and `T` is inferred from the use. A leading-dot form, `.Some(x)` with the type from context, may come later.
4. **The type of a trait value.** *Superseded by [Q42.2](#q42-constraints): a trait has type `constraint`.* Decided: `type`. A trait is a kind of type, and `type` is the bound with no requirements (T2), so a trait-building `fn` returns `type`.
5. **How a `fn` iterates.** Decided: `Iterator::next` is a `fn` taking `&mut self`, which Q17.2 allows for plain data, so a `fn` can contain a `for` loop. Rejected: a second iteration trait, which would split every iteration API in two. Iterating over `gc` data is left to generators, which aren't designed yet.
6. **Constraining an associated `const` in a bound.** Decided: `Iterator[Item = T]` (S34), Rust's `<Item = T>` with brackets. Rejected: `Iterator(Item = T)`, which reads as a call though `Iterator` is a `const` item, not a `fn`; `Iterator .{ Item: T }`; a shape after the trait name (`Iterator { Item: T }`), which runs into a function body after a return type; and a separate constraint clause, as in Swift.
7. **Operators.** Decided: through traits (`Eq`, `Ord` and the others), so a generic body checked once can use `<` on a `T: Ord`, with built-in rules for the primitive types, as Rust has today, for the interpreter and checking-time evaluation.
8. **Built-in types.** Decided: there is no `str`. Text comes in four explicit encodings, `utf8` and `utf16` (unsized, behind a fat pointer, like Rust's `str`) and `Utf8` and `Utf16` (owned, on the heap, like Rust's `String`), and `string`, a JavaScript-like string whose representation the runtime chooses. The other built-in types are Rust's primitive types and `type`. See [Strings](./design_note.md#strings). *Built:* `&utf8` and `&utf16` literals, and `utf8`'s methods, cutting and equality in `core/utf8.ya` (Q39.7). A literal nothing fixed is taken as `&utf8` when a method is called on it or it is indexed, as "`&utf8` when nothing says" reads: neither says otherwise.

### Q24. Provisional choices in the front end

Choices the parser, HIR and AIR make where the docs are silent. Each follows Rust unless it says otherwise, is cheap to change, and is marked `PROVISIONAL` or *Assumed* where it is made. Confirm them, or say which to change. Items marked *Agreed* are settled and keep their numbers.

**Parser** (`crates/cyallo-parser`)

1. *Agreed for `gc` and `rc`:* they bind like the other prefix operators, so `gc a + b` is `(gc a) + b`. `delete` takes a field path instead (S13).
2. *Agreed.* `v as? T?` needs parentheses, `(v as? T)?`, as a postfix after a cast does in Rust.
3. *Agreed.* `Path {` is a typed literal except in the head of `if`, `while`, `match` and `for`.
4. *Agreed.* A closure body reaches as far right as an expression can: `fn |x| x + 1` is `fn |x| (x + 1)`.
5. *Agreed.* After `::`, a keyword is a plain name, so `std::gc::pin` parses without a raw identifier.
6. *Agreed.* A type-building call's argument is read as a type unless it starts with a literal, `-` or `{`: `Buf(16)` is a value, `Buf(N)` a path.
7. *Agreed.* Words that can only start a type (`record`, `enum`, `trait`, `dyn`, ..) are allowed in expression position, as the value of a type-building `fn`.
8. *Agreed.* `weak`, `pinned` and `indirect` without the pointer they need are errors; the docs list four forms.
9. *Agreed.* Inline `mod name { .. }` is allowed.
10. *Agreed.* `use` takes Rust's `as` renames, `*` globs and nested groups.
11. Replaced (S37): brackets right after `impl` are always generics, and an array or slice self type goes in parentheses, `impl ([]u8) { .. }`. Arrays and slices are Zig-style: `[N]u8`, `&[]u8`.
12. *Agreed.* `world { .. }` is recognised only in expression position, from the word `world` directly followed by `{`. Inside it, `import path as name;` and `import path { members }` come from old cyallo.
13. *Agreed.* Block comments nest, as in Rust (lexer, `trivia.rs`).
14. Decided: a binary operator right after a jump that has no value (`return + 1`, `continue | x`) is an error, since nothing can come of the combination; it is almost always a typo.

**HIR** (`crates/cyallo-hir`)

1. *Agreed.* **D1.** `break value` in a `for` is reported during lowering, for every file, as rustc does, not only for reachable code.
2. **D7**, provisional until temporaries are designed. `for` lowers to its `let` form, `let pat = match next(&mut iter) { Some(x) => x, None => break };`, rather than to a `match` around the body. Which is right depends on how long temporaries live, which is not designed.
3. *Agreed.* A generated node's range is the whole construct it came from (the `for` loop, the `?` expression), and generated bindings are numbered `<_1>`, `<_2>`, .. per file.

**AIR** (`crates/cyallo-air`), following Rust

1. *Agreed.* **D2–D5, labels and jumps.** Labels are resolved in AIR. `break` and `continue` outside a loop, an unknown label, `continue` to a block's label, `break value` leaving a `while` or `for`, an unlabeled jump inside a labeled block, and an unlabeled jump in a `while` condition are errors (Rust's E0268, E0426, E0696, E0571, E0695, E0590). Labels don't reach into closures, items or types (D6).
2. One namespace per module; `use` items resolved in any order; an explicit name shadows a glob. *Agreed:* a name two globs disagree on is an error where it is used.
3. *Agreed:* a bare name in a pattern that names a `const` is a path pattern, not a binding, as in Rust. A new binding whose name starts with an upper-case letter gets a warning, since it is usually a misspelled or missing `const` that now matches everything.
4. *Agreed.* A lang item that is a member (`Option`'s `Some`, `Iterator::next`) is found by name inside the item that carries `#[lang = ".."]`.
5. *Agreed:* a trait is usable only where it is in scope, as in Rust. An `impl` is reachable when its self type is (or is no declared item) and, for a trait `impl`, the trait is referred to: by name, or by a method or associated item used where the trait is in scope.
6. Replaced (Q31): tools find a file's component by the nearest `cyallo.toml` above it, and a file with none is a component of its own.
7. *Agreed.* A `proc` closure's capture list is about variables. Items, `const` parameters and generic parameters are fixed before running, so its body sees them without listing them.
8. *Agreed.* A module can't be declared in a block, although Rust allows an inline one there.

### Q25. Keywords and line breaks (from the lexer review)

1. **Keywords as names.** Decided: keywords stay strict, but a keyword is a name where only a name can stand: after `.` (`v.delete()`), as a field name (`record { weak: bool }`, `.{ weak: true }`, `R { weak: w, .. }`), and after `fn` or `proc` (`fn delete(&mut self)`), as after `::` already. A shorthand field can't be a keyword, since it would be a variable, and the path roots `self`, `Self`, `super` and `crate` are never names. Raw identifiers exist too: `r#delete` is a name anywhere, except `r#self`, `r#Self`, `r#super`, `r#crate` and `r#_` (S36).
2. **Reserved words.** Decided: none. Adding a keyword later is cheaper with item 1, since the places where a name can only be a name keep working.
3. **Line breaks.** Decided: `\n` only. Any carriage return, in `\r\n` or alone, is an error, reported once per file at the first one with how many the file has. Strings still end at one, so recovery is unchanged.
4. **`cyallo pretty` output.** Decided: it shows control characters as pictures, as reports do (`ESC` as `␛`), and C1 controls and bytes that aren't UTF-8 as the replacement character, so nothing in a file can act on the terminal. Tabs and line feeds stay.
5. **A perfect hash for keywords.** Decided: adopted. A 128-slot table keyed on the first two bytes, the last byte and the length, built at compile time, which fails if two keywords collide; one comparison confirms a hit, and the interner sees only non-keywords. About 5% faster lexing on the front-end benchmark.

### Q26. Type checking

See the [Type checking reference](./type_checking_reference.md#what-carries-over-to-cyallo), which lays out the options with sources. These come first, since the checker's shape depends on them:

1. **`List(T)` inside a generic body.** Decided: **(b)**, evaluate it with `T` as a symbol, as Lean and Idris do, so a generic body sees what the evaluation shows (such as `List(T)`'s fields). Only type-building `fn`s (those that return `type`) unfold. Evaluation stops where it would branch on a symbolic value (an `if` or `match` on `T`), and a call stopped there equals another only if it calls the same `fn` with equal arguments. There are no per-function unfolding controls, like Lean's reducibility attributes, for now.
2. **The inference engine.** Decided: **Rust-style.** Signatures are annotated, and bodies are inferred with unification variables, with expected types passed down as hints.
3. **Numeric literals.** Decided: **Zig-style.** A literal has an unbounded literal type, and converts to a numeric type when its value fits. When nothing fixes its type and its value is needed at runtime, as in `let x = 1; f(x)` with a generic `f`, a type annotation is required, as in Zig.
4. **A `.{ .. }` literal with no expected type.** Decided: it has the **structural record type** of its fields (`.{ x: 1.0 }` is a `record { x: .. }`), which converts to a named record with the same fields later.
5. **Fuel details.** Decided, see Q17.5.

Operators (Q23.7) and method resolution belong here too; the reference covers both. They are what checking bodies needs.

*Built:* stage 1, the type table and every item's signature, and stage 2, expanding calls of type-building `fn`s ([Analyzed IR](./design_note.md#analyzed-ir)). Operators and method resolution are decided (Q35). Stage 3a checks bodies, and stage 3b adds methods, trait `impl`s, operators on user types, indexing through `Index`, closures and the desugared `for` and `?` ([Analyzed IR](./design_note.md#analyzed-ir)). Stage 3b also checks initializers and `delete`, and the value evaluator runs pure code while checking. Conversions to views are checked, and methods come only from traits in scope. Stage 4 checks markers, bounds, purity, `unsafe` and hidden fields (Q36). Next: MIR, with moves and borrows.

### Q27. User-defined initializers

See [User-defined initializers](./design_note.md#user-defined-initializers). Decided: the two forms and how they are told apart from instantiation (S31, S32).

1. **What is called.** Decided: the lang-item traits `FromList`, for `Path::[..]`, with `const Item: type` and `fn from_list[N: usize](items: [N]Self::Item) -> Self`, and `FromFields`, for `Path::{ .. }`, with `const Fields: type` and `fn from_fields(fields: Self::Fields) -> Self`. Both are in `core/init.ya`.
2. **What `::{ .. }` hands over.** Decided: the braces are checked as a literal of the type's `Fields` record, so shorthand, `..base` and inference work as in any literal, and a type receives only the names it declares.
3. **Built types.** Decided: a type-building call may come before `::`, so `Vec(i32)::[1, 2]` and `Map(K, V)::{ .. }` work where no annotation gives the type.
4. **Patterns.** Decided: neither form is a pattern, since an initializer runs the type's code, which a pattern can't run backwards.
5. **A repeat form.** Decided: `Vec::[0; 16]` hands `FromList` the array `[0; 16]`; it needs no rule of its own.

*Built:* both forms are checked against their traits ([Analyzed IR](./design_note.md#analyzed-ir)).

### Q28. Panics and cleanup

See [Panics and cleanup](./design_note.md#panics-and-cleanup) and [Error handling](./design_note.md#error-handling). Decided: everything below, summarised under *Errors and panics* above. Left:

1. **The `Panic` record.** Written: `core/panicking.ya` has `PanicKind`, `Location` and `Panic`, and `core/text.ya` has `Utf8` and `Utf16`.
2. **`core::panicking::catch` and `core::panicking::panic`.** Declared as native routines in `core/panicking.ya`; the runtime that implements them doesn't exist yet.
3. **Where a destructor runs.** Decided (Q32): where Rust runs it, including for a value moved out of a variable or a field.

### Q29. `&mut` to generic data in a `fn`

A `fn` may take `&mut` only to plain data (Q17.2), and whether `Vec(T)` is plain depends on `T`. Decided: **(a)**, a call to a `fn` that takes `&mut` to non-plain data is an **impure call**, as in *Purity follows the arguments*, so `Vec(i32)::push` is allowed in a `fn` and `Vec(gc Node)::push` only in a `proc`. `push` is declared once, as a `fn`, with no bound. `Plain` becomes a marker trait the compiler computes, like Rust's `Send`, and a generic `fn` that mutates a `T` needs the bound `T: Plain`.

Its costs, accepted:

1. **Generic pure code needs bounds.** Bodies are checked once (T1), so `fn fill[T](v: &mut Vec(T), x: T)` can't call `v.push(x)` without `T: Plain`.
2. **It leaks through APIs.** Adding a `gc` field to a type silently makes it non-plain, and every `fn` elsewhere that mutated it stops compiling, as with Rust's `Send`. The biggest risk, especially across components. Decided (Q34.4): a `pub` type can opt out on purpose with `#[not(Plain)]`, so being plain is a promise its author makes rather than an accident.
3. **Purity isn't visible at the call.** Whether `v.push(x)` is pure depends on `v`'s type, so diagnostics have to explain it.
4. **The checker is more complex:** purity becomes part of inference rather than a flag on each routine.

Rejected: (b) two methods, one a `proc` and one pure for plain data, which doubles collection APIs; (c) no `&mut` to generic data in a `fn`, which stops pure code from building a `Vec(T)` generically.

### Q30. Hidden fields

What a field hidden by visibility (S18) forbids. A field is hidden from code outside its module if it is `priv`, and from other components if its record isn't `pub`.

1. **What a hidden field forbids.** Decided: reading it, writing it, and naming it in a literal or in a pattern, as in Rust. A pattern that ends in `..` without naming it is fine.
2. **Building a record with a hidden field.** Decided: only its own routines, `FromList` or `FromFields` (Q27) build it; a literal, `.{ .. }` and `..base` can't.
3. **Nominal and structural conversions (T8).** Decided: a conversion is allowed only where every field involved is visible, so outside its module `Utf8` converts neither to nor from `record { bytes: Vec(u8) }`.
4. **Views and reflection.** Decided: where a field is hidden it is absent. A `dynamic { .. }` view can't require it (a missing field), and reflection doesn't list it, as in old cyallo's `std::reflect`.
5. **Layout.** Decided: a hidden field still counts for size, for "contains `gc`" and for `Plain` (Q29), as Rust's auto traits do.
6. **Enums and objects.** Decided: an enum's variants and payloads take the enum's visibility and accept no marker. An `object { .. }`'s declared fields follow the record rules; properties added at runtime have no visibility.
7. **Non-`pub` types in `pub` signatures.** Decided: a warning, as Rust's lint is. A `pub` routine's parameters and return type, a `pub` `const`'s type, the unhidden fields of a `pub` record and the payloads of a `pub` enum shouldn't name an item that isn't `pub`, since other components can't name it.
8. **Adding a field or variant later.** Other components can build a `pub` record with no hidden fields by a literal, and match every variant of a `pub` enum, so adding one breaks them. Decided: a `_` as the last member, as Zig marks a non-exhaustive enum: `record { x: f64, _ }`, `enum { A, B, _ }` (S35). In other components a literal can't build such a record, a pattern on it needs `..`, and a `match` on such an enum needs a catch-all; its own component is unaffected, as with Rust's `#[non_exhaustive]`. Only a named record takes `_`, since a structural record is its fields. In `dynamic { .. }`, `_` is an error suggesting `..`. Rejected: Rust's `#[non_exhaustive]` attribute.

*Built:* all of them: 1, 2, 4, 5 and what 8 forbids with types (Q36), and 3 with the conversions between named and structural records.


### Q31. The component manifest

See [The manifest](./design_note.md#the-manifest). Decided (Q24, AIR 6): a manifest file marks a component's root, replacing the rule that tools take the nearest `main.ya` or `lib.ya`.

1. **Its format.** Decided: TOML, `cyallo.toml`, as in old cyallo, so other tools read it without Cyallo's parser. Unknown keys are errors.
2. **What it declares.** Decided: `[component]` with `name`, `version` and an optional `entry` (`main.ya` if the folder has one, else `lib.ya`); `[world]` with `sdk` and `name`; `[imports]`, each bound under its name.
3. **Where the world is declared.** Decided: in the manifest only, next to the SDK it depends on. `#![world(..)]` is an error with a fix that removes it.
4. **Files outside a manifest.** Decided: a file belongs to the nearest folder above it with a manifest, and a subfolder with its own manifest is another component. A `.ya` file with no manifest above it is a component of its own: the file and what it declares with `mod`.
5. **Modules.** Decided: still declared with `mod`, as in Rust, not taken from the file tree.
6. **Imports and workspaces.** Decided: path imports only for now (`text = { path = "../text" }`); a version range is reported as not resolved yet. No workspace section.

### Q32. References and moves

See [References and moves](./design_note.md#references-and-moves).

1. **The reference model.** Decided: Rust's, with named lifetimes. References may be stored in records and returned.
2. **Exclusivity.** Decided: many `&T` or one `&mut T`, as in Rust, for locals, owned values and references. `gc` and `rc` mutation is left to the collector and task rules.
3. **Moves and copies.** Decided: moves by default, a `Copy` marker the compiler checks (plain, no destructor), explicit `Clone`, destructors where Rust runs them.
4. **Closures that capture a reference.** Decided: bounded by what they borrow, like any value holding a reference.
5. **A string literal's reference.** Decided: bound to its source file, whose unloading can't be predicted. Its lifetime is the body of the routine or `const` it is written in, as if it were a local constant: it can be passed down into any call, and a call that needs it to live longer, or code that returns or stores it, is rejected. `Utf8::from(..)` or a `gc string` keeps or hands out text.

### Q33. Lifetime syntax

Lifetimes exist (Q32), and S16 is settled with them.

1. **References and declarations.** Decided: `&'a T` and `&'a mut T`, as in Rust. An ordinary routine or `impl` declares its lifetimes in the brackets with its inferred parameters, with outlives bounds there too: `fn first['a, T](xs: &'a List(T)) -> &'a T`, `['a, 'b: 'a, T: Ord]`, `impl['a] ..`. *Not yet:* a type bound on a lifetime, `T: 'a`.
2. **A type-building `fn` that holds a reference.** Decided: the lifetime is an ordinary parameter, written bare: `fn Parser('a, const T: type) -> type`, used as `Parser('a, i32)`.
3. **Elision.** Decided: Rust's three rules in signatures, and `'_` for an anonymous lifetime.
4. **`'static`.** Decided: there is none. `T: Owned`, a computed marker for values that hold no references, replaces Rust's `T: 'static`.

### Q34. Mutation through `gc` and `rc`, and sharing between tasks

See [Mutation through `gc` and sharing between tasks](./design_note.md#mutation-through-gc-and-sharing-between-tasks). Q32 left mutation through `gc` and `rc` pointers out of the borrow rules. Two `gc` pointers can name one object, which the checker can't see, so a reference into a field could outlive a mutation through another pointer (a `Vec` that reallocates, an enum whose variant changes).

1. **References into shared objects.** Decided: **(d)**, JavaScript-style mutation checked statically. Fields are read and written freely through any `gc` or `rc` pointer. A reference into a `gc` object is valid only until the next gc effect (a `proc` call, a write through a `gc` pointer, dropping a value that isn't plain), and the borrow checker rejects a use after one. It may be passed to a `fn`, which can't read `gc`, but not to a `proc`, which receives the object itself. No cells are needed within a task, and nothing panics. Rejected: (a) Swift-style runtime checks, which panic; (b) cells (`Cell`, `RefCell`) for every type that changes, whose `RefCell` panics too; (c) no references into `gc` objects at all.
2. **Sharing between tasks.** Decided: a mutable `gc T` stays in its task. A `frozen gc T` is shared between tasks: it is created frozen (`frozen gc value`), so no mutable pointer to it ever exists; no field of it can be assigned; and `T` must be `Sync`, so nothing reachable from it changes without synchronization. Inside one go plain data, other `frozen gc` pointers, and `Mutex`, `RwLock` and atomics: `frozen gc Mutex(T)` is Rust's `Arc<Mutex<T>>`. A mutable `gc U` can't be inside. The gc-effect rule doesn't apply to references into a frozen object, whose fields never change, so a lock guard lives across `proc` calls. `Mutex(T)` needs `T: Send`, so a mutable `gc` graph can't be shared under a lock; heap regions guarded by one lock, as in Project Verona, may come later.
3. **`Send` and `Sync`.** Decided: markers the compiler computes from fields, as in Rust. Plain data and owned collections of `Send` data are both; `gc T`, `rc T`, `object` and `dynamic` are neither; a `frozen gc T` is both when `T: Sync`; `Mutex(T)` and `RwLock(T)` are both when `T: Send`; atomics are both. Spawning a task needs `Send` captures, a channel carries `Send` values, and an owned value moves to another task in the group if it is `Send` (Q19.2).
4. **Opting out of computed markers.** Decided: a `pub` type may give up `Plain`, `Owned`, `Send` or `Sync` on purpose with `#[not(..)]`, as in `#[not(Plain, Send)]`, so a computed marker is a promise its author makes. This replaces the `#[not_plain]` idea of Q29.

### Q35. Operators and method resolution

See [Names, operators and the prelude](./design_note.md#names-operators-and-the-prelude). What checking bodies needs.

1. **The arithmetic traits.** Decided: Rust's shape, a trait built by a `fn` of the right-hand type with the result as `Output`: `Add(Rhs)` with `fn add(self, rhs: Rhs) -> Self::Output`, so `Vec2 * f32` works and `impl Add(Self) for Point` writes the same type on both sides. The set: `Add`, `Sub`, `Mul`, `Div`, `Rem`, `BitAnd`, `BitOr`, `BitXor`, `Shl`, `Shr`, `Neg`, `Not`, `Index`, `IndexMut`. `&&` and `||` are built in, for `bool`. Written in `core/ops.ya`.
2. **Equality and order.** Decided: Rust's four traits. `==` and `!=` go through `PartialEq`, `<` and the others through `PartialOrd`; `Eq` and `Ord` add that equality and order are total, so floats implement only the partial ones. Written in `core/cmp.ya`; all four are in the prelude. *Assumed (follows Rust):* references compare by what they refer to, `impl['a, T: PartialEq + ?Sized] PartialEq for &'a T`, and the same for `Eq`, so `a == b` works on two `&utf8`.
3. **`a += b`.** Decided: its own traits, `AddAssign(Rhs)` and the others, taking `&mut self`, so `obj.text += "x"` on a `gc` object's field works without moving the text out.
4. **An operator that runs a `proc`.** Decided: an operator `impl` may be a `proc`, so `+` can work on a `gc string`, by **(i)**, Q29's rule reused. An operator method is declared a `fn`. An `impl` on plain data must keep it a `fn`; an `impl` on data that isn't plain (a `gc string`, an object) may make it a `proc`, and a call on such data is then impure, as Q29's rule for `&mut` already makes it. So a generic `fn` that uses `+` on a `T` needs `T: Plain` to stay pure, just as it does to mutate a `T`; without the bound the call is impure and allowed only in a `proc`. Rejected: (ii) checking purity for each instantiation, as C++ templates do, since bodies are checked once (T1); (iii) a purity mark in the bound, `T: fn Add(T)`, which every generic numeric routine would have to write. *Built:* a `proc` operator method on plain data is reported, and so is using a `proc` operator in a `fn` or `const`; any other trait member keeps the trait's `fn` or `proc`, though a `fn` may implement a `proc` member. Extended with Q36.8: a member taking `&mut self` may also be a `proc` on data that isn't plain (a sink that writes to the host implementing `fmt::Write`), and is reported as a `proc` on plain data, as an operator is.
5. **Where `x.m(..)` looks.** Decided: Rust's order, inherent methods first and then methods of traits in scope; two traits giving `m` is an error, fixed with `Trait::m(x)`. *Built.*
6. **Adjusting the receiver.** Decided: `x`, then `&x` and `&mut x`, then through `&`, `gc`, `frozen gc`, `rc` and `Box`, and through a `Deref` trait for user types, so `Vec(T)` gets slice methods and `Utf8` gets text methods. `Deref` and `DerefMut` are in `core/ops.ya`.
7. **Methods on built types.** Decided: `impl[T] List(T)` applies to a receiver of type `List(i32)` by matching the call, the same `fn` with arguments that fit; an `impl` on an alias is an `impl` on the type it names; a call that stays as written can have `impl`s, matched the same way.
8. **`o.f()` when `f` is a property.** Decided: on `object` and `dynamic` values, `o.f()` calls the property if no method is named `f`, as in JavaScript. On a record, a field holding a closure is called as `(r.f)()`, as in Rust.
9. **Indexing an array or slice by a range.** Decided: **(a)** (the user's choice), through `Index(Idx)`, as Rust's `SliceIndex`: `core/slice.ya` has `impl[T] Index(Range(usize)) for []T` and one for each other range type, with `Output = []T` and a `#[native]` `index`, so `&xs[1..3]` is `&[]T`, checked `start <= end <= len`. An array is indexed by a range as the slice it is seen as. An index whose type is a record goes through `Index`; any other is the built-in element, checked against `usize`. Rejected: (b), a rule built into AIR for the range types, simpler but closed to user types. *Built,* with `for x in xs` over a `&[]T` (`impl IntoIterator for &'a []T` in `core`). OPEN: `IndexMut` is used by nothing yet, so `&mut xs[1..]` and `&mut v[i]` on a user type go through `Index` and its shared reference; and `const IntoIter = Iter(T)` leaves out the lifetime, since `'a` at the start of an argument in an expression parses as a loop label.

### Q36. Stage 4 details

What checking purity, `unsafe`, hidden fields and the markers needed beyond Q17, Q29, Q30 and Q34.

1. **Where the marker traits live.** Decided: **(a)**, lang-item traits in `core/marker.ya`, in the prelude: `Plain`, `Owned`, `Send`, `Sync` and `Copy`. Writing an `impl` of a computed one (`Plain`, `Owned`, `Send`, `Sync`) is an error; `#[not(..)]` gives one up. Rejected: (b) asserting one with `unsafe impl`, which nothing needs yet.
2. **Markers of native types.** Decided: **(a)**, only `core` writes marker `impl`s, for types with no fields to compute from: `impl[T: Plain] Plain for Vec(T) {}`. Rejected: (b) an attribute on the native `fn`.
3. **`Copy`.** Decided: **(a)**, declared, as in Rust: `impl Copy for Point {}`, checked to be plain, with no destructor and every field `Copy`. Rejected: (b) computed for every plain type without a destructor, where adding a destructor would silently turn copies into moves.
4. **What makes a call impure.** Decided: a call is impure when it runs a `proc`: the callee calls a routine it was given, wherever it found it (the parameter itself, a field of it, or a value inside it), and the caller gives a `proc` there. Giving a `proc` that the callee never calls leaves the call pure. With Q29, a call that gives `&mut` to data that isn't plain is impure too.
5. **Reading through `frozen gc` in a `fn`.** Decided: **(a)**, allowed. A frozen object never changes, so reading it gives the same answer every time.
6. **What `priv` hides from.** Already decided by Q23.2: its module and the modules inside it see it.
7. **Deleting through a view of a record** (found by review). A record converts to a view that lists `?` fields, so a view may name a field that a record underneath can never lose. Decided: **(a)**, deleting needs mutable access, through `&mut` or a `gc` pointer, never `&` or `frozen gc`; and when the value underneath is a record, `delete` gives `Err(Fixed)` at runtime, as for an object's declared field. Rejected: (b) rejecting a record's conversion to a `&mut` view that lists `?` fields; (c) both.

8. **One routine for plain and non-plain writers** (raised by `core::fmt`). `Display::fmt` writes into a `&mut W`: it is pure for a buffer, but not for a sink that writes to the host, and writing it twice, as a `fn` and a `proc`, would be needed for every such routine. Decided: a **`?Plain` bound** (the user's choice), a language primitive since the shape is so common. A `fn` may take `&mut W` for `W: ?Plain`, and its body is checked as if `W` were plain; a call that gives it data that isn't plain is impure by Q29's rule, so the routine is a `fn` when `W` is plain and acts as a `proc` otherwise. Only `?Sized` and `?Plain` can be written. With it, Q35.4 is extended: a trait member taking `&mut self` may be a `proc` on data that isn't plain. Rejected: two copies of each routine; a purity mark in the bound (Q35.4 (iii)). *Built,* with a test in `cyallo-air/tests/check.rs`.

*Built:* all eight, with the bounds of generic routines checked at each use ([Analyzed IR](./design_note.md#analyzed-ir)).

### Q37. MIR

How the first MIR is built and what is checked on it. See [MIR](./design_note.md#mir) and [References and moves](./design_note.md#references-and-moves).

1. **How far borrow checking goes first.** Decided: **(a) then (b)**. First moves only: a use after a move, a local read before it is set, and a move out of a borrow. Next, borrows checked NLL-style inside each body, with the lifetimes in signatures taken as written and nothing inferred across routines.
2. **The gc-effect rule (Q34.1).** Decided: it comes with borrows, as the same machinery: a reference into a `gc` object ends at the next `proc` call, `gc` write, or drop of data that isn't plain.
3. **Drops.** Decided: Rust's way. Drop elaboration runs on MIR, and a drop flag keeps track where whether a value was moved is only known while running.
4. **Generic MIR.** Decided: MIR stays generic, built once per body; the interpreter and the JIT specialize per type later. Nothing is monomorphized while building MIR.
5. **`match` exhaustiveness.** Decided: checked while building MIR, with Rust's usefulness algorithm, as rustc checks it on THIR.
6. **The playground.** Decided: a MIR tab from the first version, as HIR and AIR have.

### Q38. Native code and a moving collector

See [Native runtime code](./design_note.md#native-runtime-code) and [Safepoints](./design_note.md#safepoints). Native code counts as already at a safepoint, so the collector never waits for it, and it reaches `gc` objects only through `HandleScope` handles. A handle survives a move, but using the object means taking its raw address out of the handle, to read a field or copy bytes. If the collector moves the object at the same time, native code is left with a stale base pointer. V8 avoids this because its collector runs only when the thread itself reaches a safepoint. Cyallo's collector runs alongside native code. The first collector doesn't move objects, so this matters only once one does.

1. **What keeps a moving collector away from objects native code is using.**
   - (a) HotSpot's thread states, as for JNI. Native code is at a safepoint only while it touches no `gc` object ("in native"). To use one through a handle, it switches to "in VM", which is not at a safepoint, so the collector waits before moving anything. It then switches back. The handle API can make this the only way in, for example by giving out a `&T` only inside a guard.
   - (b) Pin while touching: a guard pins the object while native code holds its raw address, as JNI's `GetPrimitiveArrayCritical` or .NET's `fixed` do.
   - (c) Move only when every carrier is at a Cyallo safepoint, so a carrier in native code blocks moving entirely. Simple, but a long or blocking native call stalls compaction.

   *Suggestion:* (a) as the rule, with (b) as well for large buffers handed to the OS for I/O. A native call that never touches a `gc` object stays free, and a blocking call, which hands off its slot, doesn't stall the collector.
2. **Shrinking task stacks.** Go shrinks stacks during collection. Whether Cyallo does is not decided. If it does, a task inside native code can still be shrunk, since runtime code refers into its stack only through `StackRef`; the collector must not shrink it while a callback frame of it is running.

### Q39. The interpreter

See [Bytecode](./design_note.md#bytecode) and the [Interpreter reference](./interpreter_reference.md), which gathers what V8's Ignition, JavaScriptCore's LLInt and Rust interpreters do.

1. **What it runs.** Decided: **(a)**, bytecode lowered from MIR. Rejected: (b) interpreting MIR first.
2. **Instructions.** Decided: **(b)**, typed three-operand instructions (`math.add.i64 r3, r1, r2`), plus fused instructions (compare-and-branch, add-immediate, load at an offset) added only where measured to help.
3. **Encoding.** Decided: **(a)**, a one-byte opcode with an escape to more, one-byte operands, and a `wide16` or `wide32` prefix on the whole instruction when an operand overflows, with handlers generated per width. Rejected: (b) fixed 32-bit operands.
4. **Where feedback and caches live.** Decided: **(a)**, immutable bytecode with a per-function feedback table, as LLInt's metadata table: an instruction that needs feedback carries a slot number, and only the table changes. Bytecode is then read-only, shared by tasks on every thread without locks, and can be cached; a function with no dynamic operation has no table. Entries are written with relaxed atomics, since tasks on several threads may update one at once and a lost update only loses feedback. Rejected: (b) feedback bytes inside the bytecode, as V8 main now does, which makes bytecode mutable and fits only small feedback.
5. **Inline caches.** Decided: data-only caches (a shape ID and a slot offset, filled by the slow path, with a hit count before costlier modes); a global (shape, name) → handler cache for the megamorphic case; and feedback allocated lazily, only for functions with dynamic operations.
6. **Dispatch in Rust.** Decided: one set of handlers behind a `dispatch!` macro, indexed by opcode, with three ways to dispatch: a `match` loop on stable Rust, a tail call through a table on optimized x86-64 and ARM64 builds, and `become` on nightly; all benchmarked in CI, with a check that hot handlers keep their own indirect jump. Later decided (the user's choice): `become` is the default in every build, debug builds and the WebAssembly playground included, bound to nightly; the `match` loop is kept for a target without tail calls.
7. **Values and frames.** Decided: **(b)**, scalar registers, as WebAssembly locals are: every register holds a scalar of at most 8 bytes, or a 16-byte vector. A small record or tuple only ever used by field is split into one register per field; any other (its address taken, passed by reference) lives in a frame area that registers point into. The split is decided once, while lowering from MIR. The baseline tier is Winch modified to read Cyallo's bytecode instead of WebAssembly, and this keeps its model of typed local slots nearly as it is. Rejected: (a) frame slots sized by type, with records inline, which would need Winch to handle locals of any size. The frame area is **byte-addressed** (the user's choice over word-sized slots in the register stack): one byte stack per thread beside the register stack, each function declaring its area's size as it declares its register count, with typed loads and stores, so `[1000]u8` takes 1000 bytes. An address is a byte offset into it, not a host pointer, so the stack may move when it grows; a callee's area is pushed above its caller's, so a reference into the caller's area stays valid through the call. A value whose address is taken lives there too, so references no longer point at registers. **A reference to a slice** (the user's choice) takes two registers, the address of the first element and then the length, and 16 bytes in memory, the same two words: it fits the rule of one scalar per register, nests in records and enums with no special case, and its length is a plain register to read. Rejected: one 16-byte vector register, which needs an extract to read the length; the two packed into one 64-bit register, which caps a slice at 2^32 items and leaves no room for an address beyond the frame area; and one register holding the address of a stored pair, which costs a load on every use. **Indexing a slice** (the user's choice) is its own instruction, `addr.elem`, with the length in a register, so an array's `addr.elem.n` keeps its length as an immediate and each costs one instruction. Rejected: always taking the length in a register, an extra `mem.load` per array access; and a separate bounds check before address arithmetic, three or four instructions an access. **Text** follows from it: `&utf8` and `&utf16` are laid out as a slice's reference, the address of the first unit and how many units, so `len` and cutting by a range are a slice's; cutting a `&utf8` also checks each end with `trap.char`, which traps when the byte there continues a character. **Literals** (the user's choice) are kept in a **read-only data segment** of the module: each distinct literal's units once, copied to the bottom of the byte memory before the first frame area, and a literal is the address and length of its units there. A load may read the segment; a store, `mem.copy` or `mem.fill` into it traps. Rejected: building each literal in the frame area every time it is reached; and host pointers to the module's bytes, which the address space of 14 doesn't have yet.
8. **The collector.** Decided: **(a)**, per-safepoint stack maps built from MIR types, as the JIT tiers need. Rejected: (b) separate tagged and untagged register areas.
9. **Tier-up and polls.** Decided: **(a)**, V8's single budget: entering a function subtracts its size and a back edge subtracts the loop's, with thresholds of N × size; its slow path is also the safepoint poll and the stack check. Rejected: (b) separate counters.
10. **Steps within one bytecode.** Decided: **(a)** first, each bytecode with at most one point where optimized code can deoptimize; JSC-style checkpoints, (b), only if the Cranelift tiers need them.
11. **Safety.** Decided: bytecode is verified once when loaded, then operands are read unchecked, with a `checked` feature for fuzzing and Miri.
12. **Where it lives.** Decided: crates `cyallo-bytecode` (format, lowering from MIR, verifier, disassembler) and `cyallo-interp`, and a bytecode tab in the playground.
14. **One address space for the frame area and the heap.** Open. A slice may only point into the frame area so far, since arrays live nowhere else; `Vec(T)` reaching its items as `&[]T`, and `gc` values, need a heap, and then an address must reach both. (a) One linear memory, as WebAssembly's, with the frame area at its bottom. (b) A tag bit marking an address as the heap's. (c) Host pointers throughout, with the frame area's addresses fixed up through the stack maps when the stack moves, as [Task stacks move](./design_note.md#task-stacks-move) describes. *Leaning:* the user leans to (b), to be discussed. Whichever it is, a slice's address word is a plain reference's, so it does not hold slices back.
13. **Generic code.** MIR stays generic (Q37.4), but typed instructions and scalar registers need concrete types. Decided: **(a) then (c)**. First, bytecode per instantiation: generic MIR is lowered once per set of type arguments, lazily, when an instantiation first runs; a trait call becomes a direct call of the chosen `impl`, and every register and instruction is concrete. Later, both: one generic bytecode with Swift-style witness tables (size, alignment, copy, trace map, methods) for code that is polymorphic in practice or crosses a component boundary unspecialized, as (b) alone would be. Rejected: (b) alone, which needs frame layouts computed at runtime and gives up typed instructions in generic code.
15. **Instruction names.** Decided (the user's rule): every name is `domain.action`, then a variant when there is one, as WebAssembly names `memory.copy`. A domain is a four-letter word or a common abbreviation (`addr`, `math`, `bits`, `conv`, `trap`, `move`; `mem` and `cmp` are common three-letter ones, accepted), except control flow, which is `br`. An abbreviation is a type (`u8`, `i32`, `f64`) or one that reads at once (`elem`, `mov`, `imm`, `shl`). So: `addr.frame`, `addr.offset`, `addr.elem` (a slice's element, the length in a register), `addr.elem.n` (an array's, the length a constant), `addr.step` (unchecked); `mem.load.u8` to `mem.load.i64`, which widen, `mem.store.i8` to `mem.store.i64`, `mem.copy`, `mem.fill`; `math.add.i32` and the rest of the arithmetic; `bits.and`, `bits.not.i64`, `bits.shl.u32`; `cmp.eq`, `cmp.lt.i64`, `cmp.lt.u64`, `cmp.le.f32`; `conv.wrap.i8`, and `conv.f64.i32`, from one type to the other; `trap.range` and `trap.char`, which trap unless a range or a cut is good; `move.reg`, `move.imm`, `move.const`, each named by what it moves into a register; and `br`, `br.if`, `br.case`, `br.loop`, `br.call`, `br.ret`; and `trap`, which stops with a reason, with no domain (`trap.range` reads as a `trap` with a condition). There is no `nop` (the user's choice): nothing emits one, and bytecode is never patched in place (4), so nothing needs filling; an engine that needs padding later can add it back. Rejected: the names before (`area`, `index.len`, `load.64`, `splat`), which mixed what an instruction computes, checks and touches, spelled-out domains (`address`, `memory`), longer with nothing gained; and for the moves `reg` (three letters), `regs` (a place, not a kind of work), `slot` (it clashes with the registers `r0`, `r1` everywhere else) and `base` (a catch-all, and "base" already names a frame's base address).

*Built so far* (`crates/cyallo-bytecode`, `crates/cyallo-interp`): the format with its width prefixes, the assembler, verifier and disassembler; the interpreter, shaped after Ignition and LLInt: every handler takes the run's state, a code pointer and a frame pointer, the two that change on every instruction travelling as arguments so they stay in machine registers, with each instruction's body written once (`exec.rs`, generic over the operand width) and run by the three backends of 6, which `build.rs` picks: `dispatch-become` by default in every build (the user chose it over keeping the table opt-in, `become` over trusting LLVM, since it costs nothing and is guaranteed, and then the table for every build, debug builds and the WebAssembly playground included, bound to nightly, with the playground built for Wasm tail calls: Chrome 112, Firefox 121 and Safari 18.2 on), and a `dispatch-match`, `dispatch-tail` or `dispatch-become` feature to name one; the `match` loop remains for a target without tail calls; its own register stack, grown by doubling, with a waiting caller's position kept as indices so the stack may move; unchecked reads after verifying; and the budget charged on entry and at loop back edges, whose slow path also caps the frames (9). Measured with the `dispatch` example (Apple M-series, release; fib 30 / a 30M-iteration loop / Collatz steps below 300,000): the old loop 81 / 490 / 1181 ms, the new `match` loop 67 / 370 / 976, `dispatch-tail` 51 / 306 / 731, `dispatch-become` 50 / 304 / 732, so the table backends gain about 25% over the `match` loop, and `become` costs nothing over trusting LLVM; and lowering per instance (13, first step): from the routines with no generic parameters, each routine they call is lowered once per set of types, named by them (`max[i64]`, `Range(i64)::next`), a trait member's call picks the `impl` for the receiver's type or the trait's default body, and a primitive's operator and comparison traits become instructions. Lowered values are scalars, tuples, records, enums (a tag and the registers of the largest payload, an *Assumed* reading of 7), arrays, and references to `Sized` values (Q41). The frame area of 7 is built: a byte stack beside the register stack, each frame's area aligned to 16 bytes above its caller's; a local whose address is taken, or that has no registers (an array, or a tuple or record holding one), lives there, laid out as C lays a struct out, with an enum's tag in 8 bytes and the payload of its variant after it (*Assumed*, as for registers). `addr.frame` gives the frame's address, `mem.load.*` and `mem.store.*` read and write one scalar at its own width, checked every time against the end of the running frame's area, `mem.copy` and `mem.fill` move bytes, and `addr.elem.n` finds an element, trapping when the index is not below the length. A reference to a slice is an address and a length (7): `&[N]T` becomes `&[]T` where MIR leaves the coercion unwritten, at a call, an assignment or a `&`, and so does MIR's receiver adjustment `&*xs` of an array; `addr.elem` finds a slice's element against the length in a register, and the `#[native]` `[]T::len` reads it. `&utf8` and `&utf16` are laid out the same way, and text literals live in the module's read-only data (7): `core/utf8.ya` has `utf8`'s `#[native]` `len` and `as_bytes`, `is_empty`, `is_char_boundary`, equality written in Cyallo as a byte loop, and `Index` by each range type, whose `#[native]` `addr.elem.n` is a slice's with `trap.char` on both ends, trapping with `CharBoundary` when a cut falls inside a character. Indexing by a range (Q35.9) is the `#[native]` `Index::index` of `[]T`: `trap.range` traps unless `start <= end <= len`, `addr.step` moves the address to `start`, and the length is `end - start`. A member of `impl[T] []T` called on an array runs as the slice's, one instance for every length. A result or parameter with no registers is passed by address: the caller copies an argument into its area's scratch and passes where the copy is, and passes where a result is to go; a host calling such a function gets the result just above the module's data. Moving an enum between registers and memory is a `br.case` on its tag, one arm per variant with a payload. Calls cost about 4% more for keeping each frame's area base (fib 30: 51.5 → 53.5 ms). So `match` on enums, `&mut` parameters, arrays by value and by reference, slices with `len`, `get`, `iter`, `for` and ranges, `for` over ranges, `..=` included (through `RangeInclusiveIter`, which never steps past `last`), and `?` run. `cyallo run` and the playground's Run tab check a component, lower `main`'s file and call `main`, within a work limit the budget's slow path checks, as V8 checks for a request to stop. The limit counts work, not interrupts: each budget that runs out adds the function's size times the budget factor, so a run stops after the same work whatever the size of its functions (counting interrupts let a large `main` run several times longer). A back edge charges the loop from its target through the `br.loop` itself, so `loop {}`, a jump to itself, charges its own length and stops too, where it charged nothing before and ran forever. The playground runs on a Web Worker, so the page stays free and a run can be stopped, and shows what `debug` prints as it is printed. The limit can be set: `cyallo run --work-limit 360M` (none by default) and the playground's Limit menu (360M by default, or none). `core::fmt` runs (Q43.1): `Display` into a plain buffer, with a float's text from the `br.call.intr` intrinsic of Q43.2. `debug::print` and `debug::println` run (Q43.4, Q43.5), reaching the host through `br.call.rt`. Next: the address space of 14; `&utf16`'s methods, `&dyn`; `IndexMut` (Q35.9); feedback and inline caches (4, 5), destructors, closures, and for 6, running the benchmark in CI and checking that hot handlers keep their own indirect jump. A `const` that is a value is read as what checking evaluated it to, which the type table keeps, as it keeps array lengths; one the evaluator can't run yet, or an integer that doesn't fit where it is used, is not lowered. An instance that uses what isn't lowered yet is reported, with what stopped it, and so is everything that calls it.

### Q40. Type tables when components load and unload

See [Loading](./design_note.md#loading). Raised by a scenario: `main` loads `foo` and `bar`, both using `shared`'s `S`, then unloads `foo`, whose resources, AIR included, should be freed once nothing refers to them. There is no single AIR for the whole process.

1. **Granularity.** Decided: **(a)**, one type table per component. A type id names its component and its place there; a table refers to its dependencies' tables and keeps them alive. A component's table, like the component, is immutable once checked. Rejected: (b) one global append-only table whose entries are freed when unused.
2. **Where instantiations live** (`Option(S)`, the bytecode of `max[S]`). Decided: **(c)**, first in the component that needs them, so `foo` and `bar` each keep a copy, compared by structure (the `fn` and its arguments, as a built type is identified); later a shared cache kept while any component uses an entry (Swift's metadata cache, the JVM's class loaders) where memory shows it pays.
3. **When unloading frees.** Decided: **(a)**, later, when nothing refers to the component, as the collector decides, as the JVM unloads classes: no instance depends on it, no live object's type comes from it, no task runs its code, no JIT code refers to it. Unloading revokes at once; the memory goes when it is no longer reached. Rejected: (b) freeing at once and invalidating what still refers to it.
4. **Checking a newly loaded component.** Decided: it is checked against the already-loaded AIR of its dependencies, read-only and shared, rather than re-analysing everything. AIR's results then split per component, and a `DefId` gains a component id stable across loads. This is also the first step of incremental analysis for editors (keeping `core` loaded across edits).

In the scenario, `main` loads `shared` once and binds that instance into both `foo` and `bar`, so both see one `S`; each loading its own copy would give two different `S` types, unless `shared` is an SDK.

### Q41. Primitive types and `Sized`

Raised while laying out references for the bytecode: primitives were names (`&'static str`) in every stage, and whether a reference is an address alone or an address and a length was a hard-coded list.

1. **Primitives.** Decided: **(a)**, one `Prim` enum in AIR (`cyallo_air::prim`), backed by one table of each primitive's name, class (bool, char, signed, unsigned, float, text, `type`, `never`), width and sizedness. `TyKind::Prim` holds a `Prim`, and the checker, evaluator, MIR and bytecode ask the table instead of matching on names. Rejected: (b) an enum only in the bytecode, converted at its boundary.
2. **Sizedness.** Decided: **(a)**, a `Sized` marker trait in `core/marker.ya`, computed by AIR from a type's structure like `Plain` (Q34): a primitive's table entry decides, slices, objects, views and `dyn` are not `Sized`, tuples, arrays, records and enums follow their parts, references, pointers and routine values are. Native types get it from `core`'s `impl`s (`impl[T] Sized for Vec(T) {}`). A type can't give it up with `#[not(..)]`: it follows from the fields alone. AIR records, for every reference type, whether its target is `Sized`, and lowering lays a reference out as one register or as an address and a length from that. Rejected: (b) a property AIR answers with no trait.
3. **Generic parameters.** Decided: **(a)**, Rust's rule. Every generic parameter is implicitly `Sized`, the bracketed ones (`fn f[T](..)`) and a type-building `fn`'s `const T: type` alike, so `Vec(utf8)` is rejected at the call. A bound opts out with `?Sized`: `fn show[T: Display + ?Sized](x: &T)`, `pub fn Box(const T: ?Sized) -> type`. `?Sized` is the only `?` bound. Rejected: (b) an explicit `Sized` bound where needed, with parameters unsized by default; (c) every parameter `Sized`, with text and slices given their own routines.

### Q42. Constraints

Raised while building `Sized` (Q41): a type-building `fn` such as `fn Complex(const T: type) -> type` tells its caller nothing about what `T` may be, and a set of bounds used in many places can't be named.

1. **Writing a constrained type parameter.** Decided: keep the settled form, the bound where the parameter's type goes: `pub fn Complex(const T: Num) -> type`, `fn max[T: Ord](..)`, with `type` the empty bound. The bound is checked at every call, a type-building call included, so `Complex(bool)` is an error when `bool` doesn't implement `Num`. Rejected: `const T: type(Num)`, and allowing both spellings.
2. **Naming a constraint.** Decided: **a `constraint` type**. `constraint` is a built-in type name like `type`, and its values are the things a bound position takes: a trait, a sum of them, `?Sized`, and `type` itself, the empty one. A `const` item can hold one, and a bound can name it:

   ```rust
   const Numerical: constraint = Add + Sub + Mul + Div;
   fn very_complex_transformation(const T: Numerical, foo: T) -> T;
   fn g[T: Numerical + Hash](x: T) -> T;
   ```

   A trait value now has type `constraint`, not `type` (this reverses Q23.4), so a trait-building `fn` is `fn From(const T: type) -> constraint { trait { .. } }`. A value whose type is a trait is still written `dyn Trait`. Rejected: keeping traits and their sums `type` values.
3. **A private trait in a public bound.** Decided: keep the warning (`PrivateInPublic`): a public bound names public traits. A closed set of types (a sealed trait) needs its own mechanism, not designed yet. Rejected: allowing a private trait as a sealed bound.

4. **`Self` in a named constraint** (open). `const Numerical: constraint = Add(Self) + Sub(Self);` reads naturally as "adds to itself", but `Self` there isn't designed: today it matches any type. Options: (a) `Self` in a `constraint` is the constrained type, as in a trait's supertraits; (b) reject it, and have such constraints built by a `fn`: `fn Numerical(const T: type) -> constraint { Add(T) + Sub(T) }`, used as `[T: Numerical(T)]`.

*Built* (`cyallo-parser`, `cyallo-air`): `?Sized` in a bound, the implicit `Sized` checked at generic calls and at type-building calls (`Vec(utf8)` is rejected, `Box(utf8)` allowed), a type-building call's bounds checked, `constraint` as a primitive, a `const` declared `: constraint` parsed as a bound and usable as one, trait values typed `constraint`, and a type-building `fn` whose return type doesn't match what it builds reported. `core`'s trait-building `fn`s return `constraint`. A primitive now meets a bound through a written `impl` too (`impl Num for f64`), not only through the built-in rules.

### Q43. Output

Raised by the first programs `cyallo run` runs: they can only return a number. Printing needs formatting, a way to call the host, somewhere text literals live, and somewhere `print` lives.

1. **Formatting.** Decided: Rust's shape, `Display` and `Write` in `core::fmt`. `Display::fmt` writes a value into a `&mut dyn Write`-like sink; `core` holds no authority, so it formats but never prints. A `Debug` trait, and an `inspect` that uses it, come later. *Built* in `core/fmt.ya`: `Error` (an empty record) and `Result = Result((), Error)`, as in Rust (the user's choice); `Write` with `write_str` and a default `write_char`; `Display` with `fn fmt[W: Write + ?Plain](&self, out: &mut W) -> Result` (Q36.8), so writing into a plain buffer stays a `fn`. `Display` is implemented for every integer type but the 128-bit ones, `bool`, `char`, `utf8`, `&T` and the floats (the user's choice to include them). Integers are written by a digit loop in Cyallo; a float by the `#[native]` `format_f64` and `format_f32`, which the host fills as Rust's `Display` does, the shortest digits that read back the same, never an exponent, so at most 328 bytes (`FLOAT_TEXT`). `utf8::from_bytes` checks bytes as UTF-8, giving `EncodingError` with `valid_up_to`. OPEN: `?` on a `Result` doesn't lower yet (AIR leaves `F::from`'s type unfilled in `from_residual`), so `core::fmt` matches by hand; `i64::MIN` can't be written as a literal; a variant can't be named through a type alias (`fmt::Result::Ok`); a trait's default body can't use `Self: Trait`; and the 128-bit integers have no `Display`.
2. **How Cyallo calls the host.** Decided: as a normal call, to another component, as the user asked. A `#[native]` routine's body is one call instruction and `br.ret`, called by an ordinary `br.call`, so a caller can't tell it from a routine written in Cyallo, and the JIT tiers can inline the stub later. Two instructions (the user's choice): `br.call.intr k` for an *interpreter intrinsic*, a routine of `core` the VM itself provides, and `br.call.rt k` for a *runtime or external call*, such as `debug::print`. `k` indexes the module's table, keyed by the item's path; a path the host doesn't have is a load error. Rejected: a separate native-call instruction at every call site. *Built:* `br.call.intr`. A `#[native]` routine of `core` that isn't generic lowers to such a stub, and `Module.intrinsics` lists the paths (`core::fmt::format_f64`, `core::utf8::utf8::from_bytes`). `Vm::new` resolves each when it loads the module and gives `LoadError::NoIntrinsic` for a path it doesn't have, and `LoadError::IntrinsicFrame` for a stub whose registers don't match the intrinsic's; the intrinsics are in `cyallo-interp/src/intrinsic.rs`, taking and giving at most 4 registers. Generic `#[native]` members of slices and `utf8` are still expanded inline by the lowering, as instructions. `br.call.rt` is built too: a `#[native]` routine of a built-in component other than `core` lowers to a `br.call.rt k` stub, and `Module.runtime` lists the paths (`debug::write`). The host gives the VM a `Runtime` (`Vm::with_runtime`), which finds each path when the module loads, giving an id and the routine's frame, and runs it on the argument registers, reading what they point at through `Memory`; a path the host doesn't provide is `LoadError::NoRuntime`, a frame that doesn't match `LoadError::RuntimeFrame`, and a routine that fails traps with `Trap::Host`. The built-in components are marked when they are loaded (`Program::mark_builtin`), never found by the name they are bound under, which a manifest chooses, so a component imported as `debug` can't declare `#[native]` routines.
3. **Where text literals live.** Decided: a read-only data segment of the module (Q39.7). Built.
4. **Where `print` lives.** Decided: not in `core`, which holds no authority, but in a built-in **`debug` component**. The runtime gives `debug` to the initial component, beside `core`, which every component has; the initial component decides whether a component it loads gets `debug` too, through the `std` module-loading API, as with any other capability. `debug` is separate from `std::io`'s standard output: it is for people reading a run, not for a program's real output. Rejected: `print` in `core`; `print` in `std::io` only. *Built:* `debug/lib.ya`, embedded as `core` is; `load_with_core` loads it, binds `core` in it, and binds it as `debug` in the initial component only. Components a manifest imports don't get it yet, since there is no `std` loading API to give it with.
5. **Its API.** Decided: `debug::print[T: Display](value: &T)` and `debug::println`, one value a call; both are `proc`s, since writing is a side effect. `cyallo run` sends what they write to standard error, and the playground shows it in the Run tab. *Built,* taking `T: Display + ?Sized`, so `debug::print("text")` works. How the text reaches the host (the user's choice): `debug` has a record `Out`, marked `#[not(Plain)]`, whose `fmt::Write` `write_str` is a `proc` (Q35.4, Q36.8) calling `#[native] proc write(text: &utf8)`, a `br.call.rt` stub; `print` runs `value.fmt(&mut Out {})`, so text goes to the host piece by piece, of any length. Rejected: formatting into a fixed buffer and making one call, which cuts long text; a native routine for each primitive, which can't print user types. `cyallo-run`'s `run` takes the sink `debug` writes to, and the playground's `run()` gives what was printed as `printed`, kept when the run stops.

### Q44. One evaluator for compile-time and run-time code

Checking evaluates `const` values and array lengths with an evaluator that walks HIR (`types/value.rs`), while programs run as bytecode on the interpreter. Arithmetic, casts and `match` are written in both and can drift apart, and the HIR evaluator doesn't run records, enums, strings, methods or closures yet, so a `const` using them checks but doesn't run.

1. **What evaluates compile-time code?** Open.
   - **(a)** Keep the HIR evaluator and extend it to the rest of the language. Nothing changes in how the stages are ordered; both sets of rules have to be kept in step.
   - **(b)** Lower a `const`'s MIR (which already has a body for it) to bytecode and run it on the interpreter, as rustc interprets MIR. One set of rules. A type needs its array lengths while it is being checked, so one item would have to be checked, lowered and run on demand in the middle of checking another, with cycles detected.
   - *Suggestion:* (b), and until it is decided, don't grow the HIR evaluator to records and enums.

### Q45. Borrow checking

How step (b) of Q37.1 is built and made trustworthy. The rules are in [Borrow checking](./borrow_check.md).

1. **Staging.** Decided: three steps, each tested and reviewable on its own: loans and conflicts inside a body, with signature lifetimes all counted as one (B1–B3); then signatures, with elision, written and implied facts, variance and what is returned or stored (B4); then the gc-effect rule (B5). Rejected: all at once; local conflicts and the gc-effect rule before signatures.
2. **Two-phase borrows.** Decided: as Rust. An autoref `&mut` receiver, and the `&mut` a compound assignment takes, is reserved first and checked as a write only at its use, so `v.push(v.len())` is accepted (B2.6). Rejected: no two-phase borrows.
3. **Rust's implied-bounds hole** ([#25860](https://github.com/rust-lang/rust/issues/25860), used by cve-rs). Decided by the user's rule, the option that is simplest, sound and enforced by the compiler alone: **nothing assumed goes unchecked** (B0). Facts implied by a signature's types are kept, as in Rust, but every use proves them: a call, making a routine value (a lifetime a fact names is fixed there, B4.5), choosing an `impl`. Variance of records and enums is computed from their fields (B4.7). Rejected: (b) no implied facts at all, which is as sound but makes people write `T: 'a` (syntax not built yet) on most generic signatures; (c) routine types without lifetime subtyping, which alone doesn't obviously close the hole.
4. **Assurance.** Decided, all three: a suite of Rust's known soundness holes ported to Cyallo, that must be rejected, beside one of cases that must be accepted; the rules written before the code, with ids the code and tests cite; and, after step 1, an interpreter debug mode that tracks loans as they run (as Miri's stacked borrows), with fuzzing of accepted programs.

*Built:* step 1, in `crates/cyallo-mir/src/borrows/`, run on every body after drop elaboration: region variables per local (at most two each for now, B1.1), outlives constraints from values flowing, reborrows and calls (B1.2, B1.5, B1.8), liveness, solving, loans in scope, and the access checks of B2 with two-phase borrows, drop check (B3) and `mut` (B2.5). Two-phase borrows are marked when MIR is built (`Rvalue::Ref::two_phase`), and a `mut` parameter is now recorded. Until step 2, calls trust the callee's signature without checking it (B1.8). Next: step 2, signatures.
