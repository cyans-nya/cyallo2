# Cyallo design note

- Coding rules: [Code quality enforcements](./code_quality_enforcements.md)
- Libraries we build on: [Ingredients](./ingredients.md)
- Decisions and open points: [Open questions](./open_questions.md) lists every settled decision, and any question still open.
- Research behind the collector design: [Collector comparison](./gc_comparison.md)

Two markers show text that isn't a firm decision:

- *Assumed* marks a default filled in where the design was silent. It says where the default comes from (Rust, JS, old cyallo). It stands until you decide otherwise.
- *Suggestion, not decided* marks a smaller proposal that hasn't been accepted yet.

## Introduction

Cyallo is a *semi-dynamic* language. The syntax is like Rust's, but the language is flexible and dynamic.

**Cyallo is not a compiled language.** There is no ahead-of-time compile step. Source runs directly: it is interpreted, and hot code is JIT-compiled for speed.

**Features**

- Rust-like syntax
- Rust-like values by default, with optional `gc` and `rc` pointers (see [Values and memory](#values-and-memory))
- An interpreter plus Just-In-Time compilation
- Type reflection
- Dynamic types (`dynamic { .. }`, `object { .. }`, traits), sped up with feedback vectors and inline caches
- Pure functions (`fn`) beside general procedures (`proc`), and types built by `fn`s, as in Zig (see [Functions and procedures](#functions-and-procedures))
- Traits and generics through `const` parameters, checked once against their bounds (see [Traits and generics](#traits-and-generics))
- Components with no ambient authority: `core` everywhere, everything else through worlds and bindings (see [Components and `core`](#components-and-core))
- Isolation of untrusted code, with resource limits per group (see [Resource groups](#resource-groups))

## When errors are reported

| Kind of error | When |
| --- | --- |
| Syntax | Up front, for every file in the module tree, before anything runs |
| Type | Only for declarations that are referenced, as in Zig. A declaration that is never referenced is never type-checked, so its type errors are never reported |
| Type, on a dynamic value | At runtime, when the value is used. Types are enforced at runtime |

**Code with a problem never runs.** The parser recovers from syntax problems, sometimes reading a mistake as what it meant (`Iterator(Item = T)` as `Iterator[Item = T]`), so later stages can report everything at once. Recovery is only for reporting: a program with a problem from any stage, in any file, or in anything a run reaches, may not run. A host asks `Analyzer::may_run` before running.

**A problem may carry a suggested fix:** text edits that make the code what the message asks for. `cyallo check` shows it as a help line, the language server offers it as a quick fix, and the playground can apply it.

"Referenced" is decided **before running**, by following references transitively from the entry point, as Zig does. Every declaration the program could reach is type-checked, and its errors are reported before anything runs.

**The rule above is for a run. Tools check everything.** `cyallo check`, the editor and the playground check every declaration of every file they load, referenced or not, and need no entry point.

**A run starts from the host:**

1. The host (the runtime or an embedder) keeps an analyzer (`cyallo_air::Analyzer`) and asks it for each declaration it will run, such as `main`, or a server's `fetch` and `websocket` handlers. The name is looked up in the component's root module, imports included. When there is nothing to run, the analyzer says why: no such name, not an item, an ambiguous name, or a `use` that doesn't resolve.
2. Only what that declaration reaches and nothing earlier has is analyzed. What two handlers share is analyzed once, and what neither reaches is skipped.
3. The host gets the new declarations, to lower to MIR and execute, and every problem in anything the declaration reaches, including those found for an earlier one.

**The AIR crate knows no `main`.** What an entry point must be is the host's to require: for `main`, a plain `proc` with no type parameters.

*Built so far:* `cyallo run` and the playground's Run tab are the first hosts, through the `cyallo-run` crate. They look `main` up in the component's root module, imports included, require a plain `proc` with no parameters, and run it on the interpreter, showing what it returns, since there is no I/O yet. Unlike steps 1 to 3, they check the whole component first, as `cyallo check` does, and run only if it has no problem anywhere: MIR is built for the whole program at once, so analysing only what `main` reaches waits until MIR can be built per declaration.

## Values and memory

Two questions are independent of each other:

- **Storage**: where a value lives and who frees it.
- **Typing**: whether its shape is known statically or is dynamic.

`gc` does not imply dynamic, and dynamic does not imply `gc`.

### Storage

| Form | Meaning |
| --- | --- |
| `T` | An owned value, like in Rust. The owner decides where it lives: a local on the stack (conceptually; the JIT may place it elsewhere as long as the program can't tell), a field of another value, and so on |
| `&T`, `&mut T` | A borrowed reference, checked as in Rust, with named lifetimes ([References and moves](#references-and-moves)) |
| `rc T` | A reference-counted pointer to a `T` |
| `gc T` | A pointer to a garbage-collected `T`. Think of it as a smart pointer whose target the collector frees |
| `frozen gc T` | A pointer to a `gc` object that never changes, created frozen (`frozen gc value`). Any task may share it ([Mutation through `gc`](#mutation-through-gc-and-sharing-between-tasks)) |
| `weak rc T` | Does not keep the target alive. Downgrading from `rc T` is **explicit**, because it increments the weak count. Upgrading gives an `rc T`, or nothing if the target is gone. Like Rust's `Weak<T>` |
| `weak gc T` | Does not keep the target alive. Downgrading from `gc T` is **implicit**, because it can't fail and has no side effect. Upgrading is explicit and gives a `gc T`, or nothing. The collector clears it when the target dies, and updates it when the target moves |

- *Assumed (from old cyallo):* `gc <expr>` and `rc <expr>` allocate, for example `let p: gc Point = gc Point{ x: 1.0, y: 2.0 };`.
- *Assumed (follows JS references):* copying a `gc T` copies the pointer. Both copies refer to the same object.
- **Weak pointers are identity wrappers**: a `weak gc T` has the same bits as a `gc T`, and a `weak rc T` the same bits as an `rc T`. The difference is in the type, and in how the slot is treated. The collector knows every slot exactly, and trace maps and stack maps mark weak ones: the collector doesn't mark through them, gathers them while marking, and afterwards clears those whose target died. Unlike Java's `WeakReference`, no separate object or indirection is needed.

**Why `gc` is a marker of its own.** The collector is **concurrent**. It needs explicit compiler support: stack maps saying which slots hold `gc` pointers, and safepoints where a thread can be stopped. So the compiler must be able to see every `gc` pointer. A `gc` pointer cannot hide inside a type that doesn't say `gc` somewhere. A concurrent collector also needs barriers (see [Barriers](#barriers)).

`gc` is planned but may not be implemented yet. We still declare safepoints now, so a collector can be added later without reworking the IR or the execution tiers (see [Safepoints](#safepoints)).

### References and moves

**References follow Rust's rules, with named lifetimes** (Q32). A reference can be stored in a record and returned, as in Rust, and the checker proves it never outlives what it points to. Long-lived shared data still belongs under `gc` or `rc`; references are for borrowing.

- **Many `&T` or one `&mut T`**, never both at once, for locals, owned values and references. Mutation through `gc` and `rc` pointers is not covered here: it belongs to the collector and task rules.
- **Values move by default.** A `Copy` marker trait, declared by a type's item with no header (`impl Copy for Point {}`, or `impl Copy for Pair {}` for a type-building `fn`) and held where the type is plain data with no destructor and `Copy` fields, per instance (Q36.3, Q45.7), makes small types copy; `Clone` is explicit. Destructors run where Rust runs them, including for a value moved out of a variable or a field.
- **A closure that captures a reference** (`proc [&log] |msg| ..`) holds that reference, so the same rules bound it: it can't outlive what it borrows.
- **A string literal's reference is bound to its source file** ([Strings](#strings)), and no one can tell when a file is unloaded. Its lifetime is the body of the routine or `const` it is written in, as if it were a local constant: it can be passed down into any call, and a call that needs it to live longer, or code that returns or stores it, is rejected. To keep text or hand it out, convert it with `Utf8::from(..)` or to a `gc string`.
- **`&mut` to generic data in a `fn`** (Q29): a call that takes `&mut` to data that isn't plain is an impure call, so `Vec(i32)::push` is allowed in a `fn` and `Vec(gc Node)::push` only in a `proc`. `Plain` is a marker trait the compiler computes, like Rust's `Send`, and a generic `fn` that mutates a `T` needs `T: Plain`.

**Lifetimes are written as in Rust** (Q33): `&'a T` and `&'a mut T`, with Rust's elision rules in signatures and `'_` for an anonymous lifetime. An ordinary routine or `impl` declares its lifetimes in the brackets with its inferred parameters: `fn first['a, T](xs: &'a List(T)) -> &'a T`, with outlives bounds as `'b: 'a`. A type-building `fn` that holds a reference takes the lifetime as an ordinary parameter, written bare: `fn Parser('a, const T: type) -> type { record { input: &'a utf8 } }`, used as `Parser('a, i32)` or `Parser('_, i32)`.

**There is no `'static`.** A literal is bound to its file and a component can be unloaded, so nothing lives for the whole program. Where Rust writes `T: 'static`, such as spawning a task or storing into `gc`, Cyallo needs `T: Owned`, a marker the compiler computes for values that hold no references, as it computes `Plain`.

### Mutation through `gc` and sharing between tasks

**Objects change as in JavaScript, and the compiler keeps it sound** (Q34). Two `gc` pointers can name one object, which the borrow checker can't see, so a reference into a field could outlive a change made through the other pointer: a `Vec` that reallocates, an enum whose variant changes. Rather than cells or runtime checks, the rule uses the split between `fn` and `proc`: a `fn` can't read `gc`, so it can never reach an object through a second pointer.

- **Fields are read and written freely** through any `gc` or `rc` pointer: `obj.x = 5`, `a.next = b`.
- **A reference into a `gc` object** (`&obj.items`, or calling a `&mut self` method on `obj.items`) **lasts for its statement at most, and only until the next gc effect**: a `proc` call, a call of a `proc` closure, a call to a `fn` given a `&mut` to data that isn't plain or a `proc`, a write or `&mut` borrow through a `gc` or `rc` pointer, or dropping a value that isn't plain. Using it afterwards is a compile error.
- **Such a reference may be passed to a `fn`**, which can't reach the object another way, so `obj.items.push(5)` and `len(&obj.items)` just work. A plain value's destructor can't reach `gc` either, since it has no `gc` fields and there are no globals.
- **It may not be passed to a `proc`**, which could reach the object some other way. A `proc` takes the object itself, as a JavaScript method takes `this`: a `self: gc Self` receiver, or a `gc Node` argument.

```
let r = &a.items[0];           // compile error: r would outlive its statement
match a.items.get(0) {
    Some(r) => {
        b.items.push(5);       // a write through a gc pointer: a gc effect, so r ends here
        use(r);                // compile error, never a panic
    }
    None => {}
}
```

**Between tasks.** Two tasks changing one object would race, so a mutable `gc T` stays in its task. A **`frozen gc T`** is shared instead:

- It is created frozen, `frozen gc value`, so no mutable pointer to it ever exists, and no field of it can be assigned.
- `T` must be `Sync`: nothing reachable from it changes without synchronization. Inside go plain data, other `frozen gc` pointers, and `Mutex`, `RwLock` and atomics, whose locks wait rather than fail. A mutable `gc U` can't be inside.
- So `frozen gc Mutex(T)` is Rust's `Arc<Mutex<T>>`. A reference into a frozen object doesn't end at a gc effect, since its fields never change, but it does end with its statement, as any into a `gc` object does. So a lock guard, which lives across `proc` calls, holds a `frozen gc ref T` instead ([References into `gc` objects](#references-into-gc-objects)).
- `Mutex(T)` needs `T: Send`, so a mutable `gc` graph can't be shared under a lock: a pointer copied out could be used after the lock is released. Heap regions guarded by one lock, as in Project Verona, may come later.

```
const Counter = record { hits: Mutex(u64), name: Utf8 };
let shared = frozen gc Counter::{ hits: Mutex::new(0), name: Utf8::from("c") };
spawn(proc [shared] || { shared.hits.lock().* += 1; });  // the change goes through the lock
shared.name = Utf8::from("d");                           // error: shared is frozen
```

**The type checker requires `T: Sync`** of every `frozen gc value` and every `frozen gc T` written (`types/check/frozen.rs`). So a mutable `gc`, `weak gc` or `rc` pointer can't be inside, nor an `object` or `dynamic`, which also means neither can itself be frozen. A generic `T` needs the bound `T: Sync`. A `Self` in such a type is checked as the `impl`'s type; a trait's default method that freezes `self` needs the trait to require `Sync`. `Mutex`, `RwLock` and atomics aren't built yet.

**`Send` and `Sync` are computed from fields**, as in Rust, like `Plain` and `Owned`:

| Type | `Send` (may move to another task) | `Sync` (may be shared) |
| --- | --- | --- |
| plain data, owned collections of `Send` data | yes | yes |
| `gc T`, `rc T`, `object`, `dynamic` | no | no |
| `gc ref T` | no | no |
| `frozen gc T`, `frozen gc ref T` | if `T: Sync` | if `T: Sync` |
| `Mutex(T)`, `RwLock(T)` | if `T: Send` | if `T: Send` |
| atomics | yes | yes |

Spawning a task needs `Send` (and `Owned`) captures, and a channel carries `Send` values.

**A type may give up a computed marker on purpose** in its header: `record: !Send { .. }`, `enum: !Plain + !Sync { .. }`, for any of `Plain`, `Owned`, `Send` and `Sync`. Otherwise adding a field could silently take one away and break other components; with the header, the author decides what the type promises. The header belongs to the type value, so a type-building `fn` can write one too.

### Finding every `gc` pointer

The collector is **designed to move** objects, even though the first one doesn't (see [Collector](#collector-designed-for-moving-built-non-moving-first)). So it must find, and be able to update, *every* location that holds a `gc` pointer. A location it misses becomes a dangling pointer once the object moves. This rules out conservative scanning (treating anything that looks like a pointer as one). The information must be exact.

Values with no `gc` inside need none of this. Because `gc` is always written explicitly, whether a type contains `gc` pointers is known from the type alone. Each such type gets a **trace map**: the offsets of the `gc` pointers inside it. A dynamic value has no static type, so its runtime shape must carry the same information.

**Nesting.** A trace map is built from the trace maps of the type's fields, so nesting to any depth is handled:

```rust
const TargetRef = record { tag: u32, node: gc Node };   // node at offset 8 → trace map [8]
const Outer     = record { id: u64, target: TargetRef }; // target at offset 8 → [8 + 8] = [16]
```

A trace map is computed once per type, when the type's layout is computed. For values on the stack, nothing is tracked while the program runs. A `gc` pointer's location is known from static metadata: the stack map gives the slot, and the type's trace map gives the offset inside it. Runtime tracking is needed only when a `gc` pointer is stored in memory that no stack map or trace map describes, which is non-gc heap memory (see [`gc` pointers in non-gc memory](#gc-pointers-in-non-gc-memory)).

The cases that make a trace map more than a list of offsets:

- **Enums**: if only some variants hold `gc` pointers, the trace map depends on the tag, so the collector must read the tag first.
- **Generics**: `Wrapper<T>` has a different trace map for each `T`, so trace maps belong to each instantiation.

**"Contains `gc`" spreads to everything around it.** `Outer` above is an ordinary stack record, but because it contains a `gc` pointer it inherits every restriction a `gc` pointer has. This works like Rust's auto traits: a struct is `Send` only if all of its fields are. The type checker computes "contains `gc`" automatically, and it should be visible in diagnostics and reflection, so a value that looks pure isn't a surprise.

The heap is shared between tasks ([Concurrency](#concurrency)), but a mutable `gc` object stays in its task; a `frozen gc` pointer can cross between tasks, and so can a value holding only frozen ones ([Mutation through `gc`](#mutation-through-gc-and-sharing-between-tasks)). The restriction that spreads is about storage: a value containing a plain `gc` pointer can't be stored in non-gc memory (see [`gc` pointers in non-gc memory](#gc-pointers-in-non-gc-memory)).

| Where the `gc` pointer is | Example | How the collector finds it |
| --- | --- | --- |
| Directly in a local | `let p: gc Node` | Stack map at the safepoint |
| Inside an owned value on the stack | `let pair: (gc Node, i64)` | Stack map (which slot) + the type's trace map (where inside it) |
| Inside a `gc` object | a `Tree` record with a field `left: gc Tree`, itself behind a `gc` | The collector traces the object with its trace map |
| Inside non-gc heap memory | `rc Pair` where `Pair` holds a `gc Node`; the buffer of a `Vec<gc Node>` | Not allowed as plain `gc T`. Use `pinned gc T` or `indirect gc T`, both registered roots (see [`gc` pointers in non-gc memory](#gc-pointers-in-non-gc-memory)) |
| A reference *into* a `gc` object | `len(&p.items)` where `p: gc Page` | A loan for one statement, during which the frame holds `p` (see [References into `gc` objects](#references-into-gc-objects)) |
| A `weak gc T` | anywhere a `gc T` can be | Same as a `gc T` in that location, but marked weak: the collector updates it, or clears it if the target died, without keeping the target alive |
| Held by native (Rust) runtime code | a std function holding a `gc` pointer across an allocation | Handles in a V8-style `HandleScope` (see [Native runtime code](#native-runtime-code)) |

#### `gc` pointers in non-gc memory

A plain `gc T` is not allowed in non-gc heap memory (inside an `rc`, a `Vec` buffer, and so on), whose owner the program frees by itself. A `weak gc T` is: it keeps nothing alive, and the collector traces such memory where it holds one, to clear it ([Q60](./open_questions.md#q60-the-interpreters-collector), item 9). The compiler rejects storing a type that contains a plain `gc T` into such memory. Instead there are two kinds of **registered root**. Each is registered when created and unregistered when dropped:

| | `pinned gc T` | `indirect gc T` |
| --- | --- | --- |
| In Rust runtime code | `Pinned<T>` | `Indirect<T>`, the same root-table entry, so a value crosses between Cyallo and Rust unchanged |
| Holds | A raw pointer to the object | An index into the root table |
| The object | Never moves while pinned | Can move; the collector updates the table entry |
| Access cost | Direct, like a plain `gc T` | One extra load, through the table |
| Address stable? | Yes, so it can also be passed to foreign code | No |
| Main cost | Fragmentation in the moving heap | The extra load |

Both stay valid when the value containing them is moved by a plain memory copy, because neither depends on where it is stored. That is why the *object* is registered, not the location of the pointer.

```rust
const Pair = record { node: pinned gc Node, weight: i64 };
let shared: rc Pair = rc Pair{ node: pin(gc Node{ .. }), weight: 1 };
```

Rules and consequences:

- **Move-only.** One registration must match one drop. Neither kind is `Copy`. Cloning adds to a pin count, or allocates a new root entry for an `indirect gc`.
- **Alternatives for a `Vec`.** A `Vec<gc Node>` buffer is non-gc memory. Use `Vec<pinned gc Node>`, `Vec<indirect gc Node>`, or put the whole vector on the gc heap (`gc Vec<gc Node>`), where its trace map covers it.
- **Pinned objects and the nursery.** A pinned object can't stay in a copying young generation. Following .NET's Pinned Object Heap, an object about to be pinned should move to, or be allocated in, a non-moving space.
- **Cycles leak unless one direction is weak.** A registered root is never collected. A `gc` object holding an `rc X`, where `X` holds a `pinned gc` or an `indirect gc` pointing back to that object, is never freed. Make one of the two directions weak: `X` holds a `weak gc` back to the object, or the object holds a `weak rc X`. A `weak gc T` in non-gc memory is a weak registered root, and the collector updates or clears it.
- **Contention.** Tasks run in parallel on several carriers, so the root table must not be a single global lock. Shard it per carrier, or use a lock-free design.

#### References into `gc` objects

`&p.x` with `p: gc Point` is a reference into the middle of a `gc` object. It is a **loan for one statement**, and the compiler holds the object until the statement ends (Q34.1; the rule is B5.5 in [borrow checking](./borrow_check.md)):

- **It can't be kept:** not in a variable, in the heap, in a result or in another task. A `Vec`'s buffer isn't traced, so a reference kept there wouldn't keep its object alive, and couldn't be updated if the object moved. To keep the field's value, copy it out; to keep the object, keep `p`.
- **It may be passed to a `fn`** for that statement, so `p.items.push(5)` and `len(&p.items)` work. A `proc` is given `p` itself, since it could reach the object some other way.
- **The object is held** by a copy of the pointer in the frame, which the stack maps trace, so it stays alive even if `p` is set to another object meanwhile.

**When objects move,** one that is lent must stay where it is until its statement ends, or be updated in the callee's frame too. The hold says which objects those are.

**A reference that lasts** is a type of its own, `gc ref T`: the object and a byte offset into it (Q34.5). It is `Copy`, it is stored where a `gc T` may be, and the collector traces its first word as a `gc` pointer, so it keeps the whole object alive. `frozen gc ref T` is the one into a `frozen gc` object.

```
let p = gc Player { pos: Pos { x: 1, y: 2 } };
let x: gc ref i64 = gc ref p.pos.x;   // made explicitly, never by itself
x.* = 3;

const Guard = record { data: frozen gc ref Data };
impl Deref for Guard {
    const Target = Data;
    fn deref(&self) -> &Data { &self.data.* }   // lasts as long as the guard
}
```

- **What it can refer to** is a place that can't go stale: a whole object, or a field, tuple item or item of a fixed-size array in one, at any depth. Not an enum's payload, which is there only while its variant is, nor anything in a `Vec`, `Box`, `rc` value or behind a `&`, which can move or be freed.
- **A `gc ref` is used as a `gc` pointer is:** read and written in a `proc`, and a `&` borrowed through it is a loan for one statement.
- **A `frozen gc ref` is read anywhere, a `fn` included,** and a `&` borrowed through one lasts as long as the `frozen gc ref` itself stays where it is, as through an `Arc` (B5.7). So a guard can implement `Deref`. Such a `&` may be kept where the collector doesn't look: the object is held by the `frozen gc ref`, not by the `&`. One reached through a `gc` pointer may be overwritten by anyone, so there the loan is for one statement.
- **A method may take one:** `proc bump(self: gc ref Self)` works on a `Counter` that is part of a bigger object. It is called on a `gc ref` already made.

**A moving collector** could update a `gc ref` as it does a `gc` pointer, but not a `&` borrowed through a `frozen gc ref` and kept in a `Vec`: it must not move a frozen object while one is borrowed.

**Not built:** slices, which need a length; running a reference to an array item, since a fixed-size array doesn't lower yet (the checker accepts it); and `Mutex`, `RwLock` and tasks, so no real lock guard yet.

#### Native runtime code

Rust code in the runtime and std has no stack maps, because rustc doesn't produce them. So native code can't hold a raw `gc` pointer across anything that may collect. It uses handles in a **V8-style `HandleScope`**:

- Opening a scope marks the top of a per-carrier handle stack. Each handle created inside the scope is a slot on that stack: a root the collector scans and updates when objects move.
- Closing the scope pops all of its handles at once. To return a handle out of a scope, escape it explicitly; V8's `EscapableHandleScope` copies it into the parent scope.
- Native code reaches an object through its handle, at the cost of one extra load, and never keeps a raw pointer across a possible collection.
- In Rust, a scoped handle is a **`Local<'s, T>`**, which borrows the lifetime of its `HandleScope`, as in `rusty_v8`, V8's Rust binding. The compiler rejects using a local handle after its scope has closed. To keep an object beyond the scope, native code uses an `Indirect<T>` (or a `Pinned<T>` when it needs a stable address).

Using a handle after its scope has closed is caught by the compiler; other misuse is caught at runtime (debug checks). Nova's handles were considered and set aside. Their lifetimes are tied to every point where a collection can happen, which needs `bind` / `unbind` boilerplate, and the author says the cleaner variant isn't sound yet. `Local<'s, T>` ties its lifetime only to the scope.

Because native code holds only handles, a thread running native code doesn't have to stop for the collector. It checks for a pending safepoint when it returns to Cyallo code (see [Safepoints](#safepoints)). HotSpot treats threads in JNI code the same way.

**That is only sound while the collector doesn't move objects.** A handle survives a move, but using the object means taking its raw address out of the handle, to read a field or copy bytes. If the collector could move the object concurrently, native code would be left with a stale base pointer. The first collector doesn't move objects, so nothing breaks yet. A moving collector needs one of the fixes in [Q38](./open_questions.md#q38-native-code-and-a-moving-collector).

Cranelift note: `declare_value_needs_stack_map` covers SSA values. An owned struct that Cranelift keeps in memory, in an explicit stack slot, is not an SSA value. It needs our own frame metadata, or its `gc` fields must be kept as separate SSA values.

### Strings

There is no `str`. Text comes in five types:

| Type | What it is | Like |
| --- | --- | --- |
| `utf8` | UTF-8 text, unsized: used behind a fat pointer (`&utf8`) | Rust's `str` |
| `Utf8` | Owned UTF-8 text on the heap: a `Vec(u8)` that is valid UTF-8 | Rust's `String` |
| `utf16` | UTF-16 text, unsized: used behind a fat pointer | |
| `Utf16` | Owned UTF-16 text on the heap: a `Vec(u16)` that is valid UTF-16 | |
| `string` | The everyday string, like JavaScript's: the runtime chooses its representation and may optimize it | JavaScript's `string` |

- The encodings are explicit where they matter (files, the network, native code, Windows and JavaScript APIs), and `string` is the convenient default.
- **`Utf8` and `Utf16` are wrappers, defined in `core::text`:** `Utf8` wraps a `Vec(u8)` and `Utf16` a `Vec(u16)`. Each is still its own named type, not an alias: it carries the guarantee that its contents are valid UTF-8 or UTF-16, so a plain `Vec(u8)` can't be used where a `Utf8` is expected. `utf8` and `utf16` are built-in types. A capital letter marks a named type.
- **`&utf8` and `&utf16` are fat pointers:** a pointer and a length.
  - The pointer is opaque: no user program can read it or make one.
  - The length can be read, and made smaller, but never larger, so a reference never reaches past its text.
  - Slicing works this way: it moves the pointer forward and shrinks the length, both within bounds.
  - *Assumed (follows Rust):* slicing a `&utf8` where a character doesn't start panics, so a `&utf8` always holds valid UTF-8.
  - *Built:* a `&utf8` or `&utf16` is laid out as a slice's reference, an address and a length in units, and a literal's units live in the module's read-only data ([Q39.7](./open_questions.md#q39-the-interpreter)). `core/utf8.ya` has `len`, `as_bytes`, `is_empty`, `is_char_boundary`, `==` and cutting by every range type; a cut inside a character traps.
  - **Both are always well-formed:** a `Utf8` or `&utf8` holds valid UTF-8, and a `Utf16` or `&utf16` valid UTF-16, with no lone surrogates. Text that may not be well-formed, such as a Windows path, is a `Vec(u16)` until it is checked.
- **Slicing is by code-unit offset, checked, as in Rust.** `&s[1..3]` on a `&utf8` counts bytes, and on a `&utf16` counts 16-bit units, in constant time. An offset where a character doesn't start panics (in UTF-16, one that splits a surrogate pair), and `s.get(1..3)` gives `None` instead. Offsets usually come from `find`, `char_indices` or an earlier slice, not from counting characters.
- **Helper iterators and views, as in Rust:** `bytes()` and `as_bytes()` (a `&[]u8`) for UTF-8, `units()` and `as_units()` (a `&[]u16`) for UTF-16, and `chars()` and `char_indices()` for both, which decode to `char`. Grapheme clusters can come later, as a library.
- **A `string` is immutable and always lives under `gc`.** A plain `string` is rejected, as an unsized type is; only `gc string` is accepted for now.
- **A string literal has a literal type, `<string>`**, as a numeric literal has an unbounded literal type, and becomes `&utf8` or `&utf16` from the type expected where it is used, `&utf8` when nothing says. It never becomes a `gc string` or owned `Utf8`: those take an explicit conversion, so every allocation is written. The reference points into the loaded source file, and no one can tell when the file is unloaded, so its lifetime is the body of the routine it is written in ([References and moves](#references-and-moves)): it can be passed down into calls, but not returned or stored. To keep the text or hand it out, convert it.
- **Converting a `gc string`:** `string::from_utf8(text: &utf8) -> gc string` and `s.to_utf8() -> Utf8`, with the same pair for UTF-16. They are `proc`s, since they allocate or read `gc`. There is no borrowed view into a `string`, since the runtime chooses its representation.

### Static and dynamic types

`dynamic { .. }`, `object { .. }` and traits are explicit types. Each one says that a value's shape may only be known at runtime. Operations on such a value are checked at runtime, and the JIT tiers optimize them with feedback vectors and inline caches (see [Bytecode](#bytecode)).

| Type | What it is | Member access |
| --- | --- | --- |
| A trait used as a type | A **nominal view**: any value whose type implements the trait | Method slot known statically; the target comes from the vtable |
| `dynamic { .. }` | A **structural view** (an interface) of any value | Lookup through the value's type descriptor or shape, with inline caches |
| `object { .. }` | An **extensible record**: fixed declared fields, plus properties added at runtime | Declared fields like a record's; added properties through its shape, with inline caches |

All three are **unsized**, so each always sits behind a pointer:

- **Traits and `dynamic`** are views of some other value, through a fat pointer: a data pointer plus a vtable, or plus the value's type descriptor.
- **An `object`'s size isn't known statically**, because an open one (`object { name: string, .. }`) can gain properties on any branch. **Only `gc` can own an object** for now (`gc object { .. }`), and it can be borrowed as `&object` / `&mut object`. There is no `rc object` yet: `rc` memory can't hold plain `gc` pointers, but a property of any type can be added to an open one at runtime, and objects tend to form cycles. It can be added later if a real need appears.

#### `object`: declared fields are fixed

The fields listed in an object's type are its **declared fields**, as in `object { name: string }`. They work like Python's `__slots__`: their existence and type are part of the type, and they can never be deleted or retyped. **`..` decides whether there may be more.** Without it, as in `object { name: string }`, the object has only its declared fields, and reading, writing or deleting any other property is a compile error. With it, as in `object { name: string, .. }`, properties can be added at runtime. They are not declared, and they can be deleted and retyped. A `dynamic` view follows the same rule.

```rust
let o: gc object { name: string, .. } = gc .{ name: "Ada" };
o.score = 10;            // adds a property
delete o.score;          // ok: score was added, not declared
delete o.name;           // ❌ compile error: name is a declared field
```

A delete or retype that comes through a less specific type, such as a `dynamic` view or a `gc object { .. }` alias, can't be rejected at compile time. It **fails at runtime** instead. The object's shape marks each declared slot as fixed, set once when the object is created. (Unlike Python's `__slots__` without `__dict__`, an open Cyallo object can still gain new properties.)

#### `dynamic`: which fields may be missing

The braces list the fields the view knows about. **A field that may be missing at runtime must say so with `?`**:

| View type | Meaning |
| --- | --- |
| `dynamic { a: T }` | `a` is guaranteed. Allowed only when the source guarantees it (see below) |
| `dynamic { a?: T }` | `a` may be missing, or may have another type. Accessing `.a` gives an `Option<T>` |
| `dynamic { a?: T, b?: U }` | **Closed**: only the listed fields can be accessed. `.foobar` is a compile error |
| `dynamic { a?: T, b?: U, .. }` | **Open**: undeclared fields can be accessed too, as in `v.foobar`, and inline caches still apply (see [Reading an undeclared field](#reading-an-undeclared-field)) |

A field without `?` is a promise that it can't disappear. Only two sources can keep that promise:

- **A record's field.** A record's layout never changes.
- **An object's declared field.** It is fixed, as above.

For these sources, a view can list the field without `?`, and the access needs no optional check: `v.a` is a plain `T` and can't fail. For anything else, such as a property added at runtime or a source known only as `dynamic`, `dynamic { a: T }` is rejected, with a diagnostic that explains why. For example (illustrative):

```text
  × field `a` may be missing at runtime
   ╭─[main.ya:3:21]
 3 │ let v: gc dynamic { a: i32 } = o;
   ·                     ┬
   ·                     ╰── `gc object { .. }` does not declare `a`, so `a` can be deleted or retyped
   ╰────
  help: mark it optional: `a?: i32`, and handle the `Option` when you read it
  note: only record fields and an object's declared fields are guaranteed to exist
```

#### Conversions

A conversion that can't fail is implicit. One that needs a runtime check is written with `as?` and gives an `Option`. This is the same rule as for `gc` → `weak gc`, and as Kotlin's upcasts and `as?`.

Numbers convert with `as` and with traits instead ([Q47](./open_questions.md#q47-numeric-conversions)). `as` only widens, to a type that holds every value of the source on every target, `usize` counted as 32 to 64 bits. Every other conversion is a trait, as in Rust: `From` and `Into` widen, `TryFrom` and `TryInto` give a `Result` where a value may not fit, and `TruncateFrom` and `TruncateInto` keep an integer's low bits.

```rust
let n: usize = 300;
let a = n as u64;                // ✅ widens
let b: u64 = n.into();           // ✅ the same, through `From`
let c = n as u8;                 // ❌ narrows: use `try_from` or `truncate_from`
let d = u8::try_from(n);         // `Err`: 300 isn't a `u8`
let e: u8 = n.truncate_into();   // 44, the low eight bits
```

| Conversion | Checked | Written |
| --- | --- | --- |
| To a view whose fields all have `?` | Never fails | Implicit |
| To a view with a field without `?`, when the source's static type guarantees it (a record field, a declared object field) | At compile time | Implicit |
| The same, when the static type can't show it, for example from `gc object { .. }` | At runtime, using the fixed flag in the shape. That is sound because fixed flags never change | `o as? gc dynamic { name: string }` |
| Back from a view to a concrete type | At runtime | `v as? gc Point` |

Without `as?`, the third row is rejected at compile time, with the diagnostic above.

**When the source can't have the field.** A record's shape never changes: its fields and their types are fixed. Whether a field's *value* can be changed is a separate question, not designed yet. So when the source is a record, the compiler knows exactly which fields it has:

```rust
const Point = record { x: f64, y: f64 };
let p = Point{ x: 1.0, y: 2.0 };
let a: &dynamic { x: f64 } = &p;           // ✅ `y` is hidden: extra source fields are fine
let b: &dynamic { other: i32 } = &p;       // ❌ MissingField: `Point` has no `other`
let c: &dynamic { x: i32, y: i32 } = &p;   // ❌ FieldTypeMismatch: `x` is `f64`, not `i32`
let d: &dynamic { x?: i32 } = &p;          // ✅ allowed, with a warning: `x` is never an `i32`
```

- **A required field (no `?`) the source doesn't guarantee is a compile error**, in two cases with separate typed diagnostics: **`MissingField`** when the source has no such field, and **`FieldTypeMismatch`** when it has the field with another type. `FieldTypeMismatch` carries both types.
- **Extra fields in the source are fine.** The view hides them (width subtyping).
- **An optional field the source can never have is still allowed**, since `?` already means "may be missing, or may have another type". When the source is an exact record, it gets a warning-level diagnostic: this field can never be present.
- **For an exact record, the answer is certain.** A missing or mistyped field can't appear later, so an `as?` to such a view would always give `None`. Whether that `as?` is a warning or an error is not decided. For a view source, open or closed, the value underneath may still have the field, so `as?` is meaningful, and only the implicit form is a compile error (the third row of the table).
- **Nested fields need exact types, for now.** Viewing `record { foo: record { bar: i32 } }` as `dynamic { foo: dynamic { bar: i32 } }` is rejected. Reading through such a view would be sound, but writing through a `&mut` view of a `gc` field could store a pointer to a record with a different layout. Allowing it later won't break any code.

#### Reading an undeclared field

In an open view, `v.foobar` reads a property whose type isn't known. Its type is **`Option<&dynamic { .. }>`**: `None` if the property isn't there, and otherwise a borrowed view of its value. The value lives inside a `gc` object, so this is a reference into a `gc` object, and it is frame-local and not transferable. To keep the value, convert it.

The usual way is the typed shorthand: **`v.foobar as? i32`** gives an `Option<i32>` directly, `None` if the property is missing or isn't an `i32`.

#### Deleting

`delete` never fails silently. It returns a result:

| Result | Meaning |
| --- | --- |
| `Ok(Some(value))` | The property was there and has been removed. This is the removed value |
| `Ok(None)` | There was no such property |
| `Err(Fixed)` | The field is declared, so it can't be deleted |

The type is `Result<Option<T>, Fixed>`, and the exact names are not decided. When the compiler can see that a field is declared, the delete is a compile error instead.

Any view may delete the fields it can name: a closed view its listed `?` fields, and an open view any field it doesn't list without `?`. Deleting needs mutable access, through `&mut` or a `gc` pointer, never `&` or `frozen gc`, and a record underneath a view gives `Err(Fixed)`, since its layout never changes (Q36.7). Those fields may be missing anyway, so a delete breaks nothing the view promised. A field listed without `?` is guaranteed, so deleting it through a view is a compile error.

**So no field access through a view fails silently.** A guaranteed field can't fail, and a `?` field returns an `Option`. The inline cache keeps both fast. For a `?` field, a cache hit (same shape as last time) also means "present, with this type". Only a changed shape takes the slow path and looks the field up again.

- **Views of records need no guard at all.** A record's descriptor never changes, so once the JIT knows a view points at a record, it can drop the check.
- **Shapes can change in any direction** for added properties, including removal. When a shape changes, the inline caches that saw it miss and update. They don't become wrong.
- **Tasks run in parallel**, so one task may change an object's shape while another reads through a view. Changing the shape must be atomic (for example, swap in the new shape pointer only after its slots are ready), so a reader sees either the old shape or the new one, never a half-built one.

**Every type has a descriptor** that can answer "where is field `name`, what type is it, and is it fixed?". A `dynamic` view of a record finds a field through the record's descriptor, and the inline cache remembers the answer for each descriptor. Type reflection needs the same information, so one mechanism serves both.

**A fat `gc` pointer** (for example a `gc dynamic { .. }`) is a `gc` pointer in its data half only. Stack maps and trace maps must record the data half and skip the descriptor or vtable half.

**Traits as types** work like Rust's `dyn Trait`. The JIT may still call the implementation directly when only one type is possible. It can know this statically, when only one type implements the trait, or from feedback, when a call site has only ever seen one type. In the feedback case the direct call is guarded by a check, with deoptimization if another type shows up. The JVM does the static version with class hierarchy analysis, and deoptimizes when a new implementation is loaded.

*Built* in the interpreter: `&dyn Trait` is two registers, the value's address and the index of a vtable in the module. A vtable is built once per concrete type and trait object; its slots are the object's traits in order, each followed by its supertraits, each trait once, a trait's vtable methods in written order. `br.call.dyn` calls a slot, and traps on a bad index, slot or width. `d as? &P` gives `Some(&P)` when `d`'s vtable is `P`'s for that object, so it needs `P: Owned` (B4.6).

**Literals are Zig-style.** `.{ .. }` takes its type from context, and `Type{ .. }` names it. Neither clashes with a block. Both are the language's own initializers: a type can't change what they do.

```rust
const Point = record { x: f64, y: f64 };
let p = Point{ x: 1.0, y: 2.0 };                   // named type
let a: record { hello: i32 } = .{ hello: 42 };     // type from context
let view: &dynamic { hello: i32 } = &a;            // a record field: no `?` needed
let b: gc record { hello: i32 } = gc .{ hello: 42 };
let gview: gc dynamic { hello: i32 } = b;          // the same object, viewed structurally

let o: gc object { name: string } = gc .{ name: "Ada" };
o.score = 10;                                      // adds a property
let v: gc dynamic { name: string, score?: i64 } = o;  // name is declared; score may vanish
v.name;                                            // string, can't fail
v.score;                                           // Option<i64>
let open: gc dynamic { name: string, .. } = o;
open.anything;                                     // Option<&dynamic { .. }>
open.anything as? i32;                             // Option<i32>
let back = v as? gc object { name: string };       // back to a concrete type: Option<..>
```

**Changes from old cyallo:**

- Old `object` was implicitly a reference to a shared object. Now the pointer is always explicit.
- Old `dynamic` was a sized tagged value. Now it is an unsized structural view.
- Old views locked fields with contracts. Now only an object's declared fields are fixed, and anything else that may disappear is marked `?`.

#### User-defined initializers

A type can also say for itself how it is built, with two forms that start with `::` ([Syntax](./syntax.md#initializers)):

```rust
let v = Vec::[1, 2, 3];                           // a list initializer
let p = Params::{ foo: true, bar: 42u8 };         // a user-defined initializer
(Vec::[f, g])();                                  // calls what the list gives
```

The type handles what is written between the brackets or braces and returns a value, like a function call written another way:

- **`Path::[a, b, c]` calls `FromList`**, a lang-item trait with `const Item: type` and `fn from_list[N: usize](items: [N]Self::Item) -> Self`. The items come as an array by value, so they move in, and `N` is inferred.
- **`Path::{ .. }` calls `FromFields`**, with `const Fields: type`, a record type, and `fn from_fields(fields: Self::Fields) -> Self`. The braces are checked as a literal of `Fields`, so shorthand, `..base` and inference work as in any literal, and a type receives only the names it declares.
- Both are `fn`s: owned allocation is allowed in one, so a list can build a `Vec`, and both work in a `const`.

A type-building call may come before `::`, as in `Vec(i32)::[1, 2]`; `Vec::[0; 16]` hands `FromList` the array `[0; 16]`; and neither form is a pattern, since an initializer runs code ([Q27](./open_questions.md#q27-user-defined-initializers)). The parser, HIR and AIR carry both forms over as written and resolve the names in them; calling the traits waits for type checking.

## Functions and procedures

Cyallo has two kinds of routine. **`proc` is the general function** of most languages, like `fn` in Rust or Go's `func`: it may do anything. **`fn` is a pure function**, as in functional languages. Both can return a value.

```rust
fn area(w: u32, h: u32) -> Option<u32> { w.checked_mul(h) }   // pure
proc main() { std::io::print(area(3, 4)); }                   // may do anything
```

### What a `fn` may not do

A `fn`'s result depends only on its arguments, so the same call always gives the same answer, as long as [nothing impure is passed to it](#purity-follows-the-arguments). A `fn` may not:

- **read through `gc`, `rc`, `dynamic` or `object`.** Any of these can be changed through another pointer, so reading them wouldn't give the same answer every time;
- **allocate `gc` values.** A new object's identity can be observed, for example with `weak` pointers. Owned allocation (`Vec`, `String`) is allowed: running out of memory is the boundary's problem (below);
- **take `&mut` to anything but plain data.** A `fn` may take `&T` and `&mut T` to plain data, values that contain no `gc`, `rc`, `weak`, `dynamic`, `object`, cells or raw pointers at any depth. Changing a caller's plain data is still deterministic, as with Haskell's `ST`, so `Iterator::next` is a `fn` and a `fn` can loop with `for`;
- **call a `proc`,** other than one [it was given](#purity-follows-the-arguments). A `proc` may call a `fn`. Every unchecked operation is a `proc`, so a `fn` has none: there is no `unsafe fn`, and no `unsafe` block in a `fn`.

**A `fn` may panic.** Integer overflow panics, inside a `fn` as everywhere else, and a panic can be caught. A panic doesn't break purity: the same arguments panic the same way every time. Checked forms that return an `Option` or a `Result` (`checked_add`, `get`) are there for code that wants to handle the failure itself. How a panic is caught, and how cleanup runs, is in [Panics and cleanup](#panics-and-cleanup) and [Error handling](#error-handling).

**Running out isn't a `fn`'s concern.** Proving that a function stops is impossible in general, so a `fn` may in principle run forever, and any code can run out of memory. Neither is visible inside a `fn`. Running out stops the whole computation at its boundary, and the code at that boundary decides what happens next: the [resource group](#resource-groups) at runtime, or the type checker during checking. Haskell treats these the same way: pure code can't catch `HeapOverflow` or `StackOverflow`, only `IO` code can.

**Whether a routine is a `fn` or a `proc` is part of its type. A `fn` can be used wherever a `proc` is expected, but not the other way round. A trait method declares which one it is, and every implementation must keep to it. A `dynamic` field holding a routine needs no special rule inside a `fn`, because a `fn` can't read through `dynamic` at all.

### Purity follows the arguments

**A `fn` is pure unless it is given something impure:** a `proc`, or an impure `fn`. It may call what it was given, and a call that passes it such a thing is then impure. The routine is still declared once, as a `fn`, so a library writes `map` once:

```rust
x.map(fn |v| v + 1)           // a pure call
x.map(proc [&log] |v| ..)     // an impure call
```

**A call is impure only when it runs a `proc`** (Q36.4): the callee calls something it was given, wherever it found it (the parameter, a field of it, or a value inside it), and the caller gives a `proc` there. Giving a `proc` the callee never calls leaves the call pure, so `fn first[T](xs: &[]T)` is pure for a slice of `proc`s.

**A `const` declaration requires a pure context.** Its value rejects a call that passes anything impure, and it has no `unsafe` blocks.

*Assumed:*

- Apart from calling what it was given, the body of such a `fn` follows every rule above.
- An impure call can be made wherever what makes it impure may be called: in a `proc`, or in a `fn` that was itself given it.

**Every `fn` value is pure.** A `fn` closure captures only plain data, so it never holds a `proc`. A parameter of type `proc(T) -> U` takes any callable, since a `fn` can be used wherever a `proc` is expected, and one of type `fn(T) -> U` takes only a pure one; there is no separate `Callable` trait. A `const` may hold a `proc` value: holding it is pure, and only calling it is not.

**A routine value has one owner.** It is moved, never copied, and what it captured lives on the heap and is freed once: a `proc` value is consumed by its call, whose body drops what it left, and a `fn` value is only used by its calls and freed when its owner drops it. A `fn` closure captures by copy, so what it reads must be `Copy`. *Built* in the interpreter: a routine value is two words, as `&dyn Trait` is, the address of its captures (0 for none) and the index of a vtable with two slots, its code and the code that drops it. A call is `br.call.dyn`, with the address as the first parameter; a routine named as a value has a thunk that drops it. A closure's body is that code, and reaches a capture as `_1.name`.

**A closure can be `unsafe` too:** `unsafe proc [..] |x| ..`, as a routine can be an `unsafe proc`. A host never accepts an `unsafe proc main`. The rule may be replaced if a better design is found.

### Types built by functions

Because a `fn` is pure, it can build types, as Zig does. A parameter that must be known during checking is marked **`const`**, as Rust marks const generic parameters (`struct Buf<const N: usize>`). It's the same idea as a `const` item, which is also evaluated before the program runs. Zig's word, `comptime`, doesn't fit, because Cyallo has no compile step:

```rust
fn List(const T: type) -> type {
    record { len: usize, items: [16]T }
}
const IntList = List(i32);                // evaluated once, during checking
```

`List(i32)` must give the same type every time, or two values of type `List(i32)` wouldn't match. Purity is what guarantees it: the checker runs each call once and caches the result by its arguments. These calls run while AIR is checked, before the program starts, and only for declarations that are reachable ([When errors are reported](#when-errors-are-reported)).

**Running code during checking uses fuel, counted as Zig counts it**: each function call and each loop iteration costs one. Zig counts backward branches, with a default quota of 1,000 that code can raise with `@setEvalBranchQuota`. A call that runs out is a type error at the call site. The default is 100,000 steps, a placeholder to be tuned. A declaration may raise it with `#[fuel(n)]`, up to a ceiling the host sets for the group, so untrusted code can't raise it without bound. A separate limit caps how deeply calls nest, since recursion can overflow the stack before the step limit is reached. A memoized call is charged its fuel again on a cache hit, as in Zig, so whether checking succeeds never depends on what was evaluated first. Whether memory needs its own limit is open ([Q17](./open_questions.md#q17-fn-and-proc-details)).

**A `const` names a type**, as in Zig: `const Meters = f64;` makes `Meters` another name for `f64`, not a type of its own ([Type identity](#type-identity)). There is no Rust-style `type Meters = f64;`, so `type` isn't a keyword. `type`, the type of types in `const T: type`, is a built-in type name like `i32`, as in Zig, and so is `constraint`, the type of traits and bounds ([Q42](./open_questions.md#q42-constraints)).

Purity also helps the JIT: two identical pure calls can be merged, a call whose result is unused can be dropped, a call can move out of a loop, a `fn` can be inlined without keeping a frame, and a call with constant arguments can be computed during compilation.

**Changes from old cyallo.** Few: old `fn` was also pure, and could also panic and allocate. Old `proc` is the same as now.

## Traits and generics

Generics have one mechanism, `const` parameters ([Types built by functions](#types-built-by-functions)). This section says how they are bounded, inferred and checked, and how traits and `impl`s work with them. The syntax is in [Syntax](./syntax.md#generics).

### Checking

**A generic body is checked once, against its bounds**, as in Rust, not once per instantiation as in Zig. Inside the body, a `T` can only be used as its bounds allow. The reason is components: when one component calls a generic routine another exports, a type error must be reported in the component that wrote the body, not in a caller who never saw it. Zig can check each instantiation because it has no component boundary.

A type-building `fn` is checked once like any other `fn`. Its calls are cached by their arguments ([Types built by functions](#types-built-by-functions)), so `const` arguments must be comparable and hashable.

**Bodies are inferred Rust-style.** Signatures are written out. Inside a body, the checker uses unification variables and passes expected types down as hints, as rustc does, so `.{ .. }` and literals can take their type from where they are used.

**Numeric literals are Zig-style.** A literal has an unbounded literal type, and converts to a concrete numeric type when its value fits: `let b: u8 = 300;` is an error, and `1 << 70` is fine while it stays a literal. When nothing fixes a literal's type and its value is needed at runtime (`let x = 1; f(x)` with a generic `f`), a type annotation is required, as in Zig.

**A `.{ .. }` literal with no expected type** is an anonymous record of its fields, which may later become a record type with the same fields ([Type identity](#type-identity)).

**Only type-building `fn`s unfold during checking.** Evaluation with a symbolic `T` stops where it would branch on a symbolic value, and a call stopped there equals another only if it calls the same `fn` with equal arguments. There are no per-function unfolding controls for now.

**A type-building call with a parameter in it is evaluated symbolically**, as Lean and Idris do. In `fn first[T](xs: &List(T)) -> T`, the checker runs `List`'s body with `T` as a symbol, so the generic body sees `List(T)`'s fields. Evaluation stops where it would branch on `T`, and the call is left as it is there. Which definitions unfold, where evaluation stops, and how two stuck calls compare are not decided yet ([Q26](./open_questions.md#q26-type-checking); the options are in the [Type checking reference](./type_checking_reference.md#3-mixing-both-type-level-evaluation-with-generic-bodies-checked-once)).

### Bounds and inferred parameters

**A bound is written where the parameter's type goes**: `const T: Ord` is a type that implements `Ord`, and `const T: Eq + Hash` one that implements both. `type` is the bound with no requirements, so `const T: type` keeps its meaning. A bare trait name can't mean anything else there, because a value whose type is a trait is written `dyn Ord`. No `where` clause is needed.

**A bound is a `constraint` value** ([Q42](./open_questions.md#q42-constraints)): a trait, a sum of them, `?Sized`, or `type`, the empty one. A `const` item can name one, `const Numerical: constraint = Add + Sub + Mul + Div;`, and a bound can use it, `const T: Numerical` or `[T: Numerical + Hash]`. Every bound is checked where the routine is called, a type-building call included, so a caller of `Complex(const T: Num)` learns from the signature which `T` it may pass. **Every generic parameter is `Sized`** unless its bound says `?Sized` ([Q41.3](./open_questions.md#q41-primitive-types-and-sized)): `Vec(utf8)` is rejected, and `Box` is declared `pub fn Box(const T: ?Sized) -> type`.

**Inferred parameters go in brackets** after the routine's name; explicit ones stay in the parentheses. Brackets are shorthand for "inferred `const` parameter", so there is still one mechanism:

```rust
fn max[T: Ord](a: T, b: T) -> T { if a > b { a } else { b } }
max(1, 2);                      // T inferred as i32
max::[i64](1, 2);               // T given explicitly
x.parse::[i32]();               // on a method
impl[T: Display] Display for List(T) { .. }
```

**Explicit instantiation is `::[..]`.** `::` already means "resolved statically" (in old cyallo, `::` resolves at link time and `.` is a value or runtime lookup), and instantiation is static. A plain `e[..]` is always indexing, whatever `e` is, so a callable or indexable value never makes `e[..]` ambiguous. In an expression, `::[..]` after a path instantiates only when a call follows: without the `(`, it is a [list initializer](#user-defined-initializers). So an instantiated routine that isn't called is written as a closure.

**`e.[..]` is dynamic specialization**, through a `Specialize` trait, as `e[..]` is indexing through an indexing trait. It is the runtime counterpart of `::[..]`, for values whose specialization is only known at runtime. Its arguments are types only, which reflection can give at runtime. On a generic routine named by its path, `e.[..]` is `::[..]`, checked while checking: `id.[i32]` is a `fn(i32) -> i32`. On anything else it will lower to a call of the `Specialize` lang item, as `?` is lowered; what that trait receives is open, so it isn't in `core` yet, and meanwhile that is an error. The trait is built by a `fn`, `Specialize(Args)`, with `const Output: type` and `proc specialize(&self, args: Args) -> Self::Output` ([Q21](./open_questions.md#q21-specialize)).

### Associated constants and traits built by functions

Traits use two tools, with Rust's split between them:

- **An associated `const` item** is a type (or value) the implementing type decides: an iterator's `Item`, an operator's `Output`, the `Residual` behind `?`.
- **A trait built by a `fn`** takes types the user of the trait decides: `fn From(const T: type) -> trait { .. }`, or an `Add(Rhs)`. Traits are values, so this needs no extra feature.

```rust
const Iterator = trait {
    const Item: type;
    proc next(&mut self) -> Option(Self::Item);
};
impl Iterator for Counter {
    const Item = u32;
    proc next(&mut self) -> Option(u32) { .. }
}
```

If `Item` were a parameter, a type could implement `Iterator(u32)` and `Iterator(i64)` at once, and `for x in it` couldn't tell which item type it gets.

### Type identity

**Each `record { .. }` and `enum { .. }` expression is a type of its own**, wherever it is written: as a `const` item's value, as what a type-building `fn` ends with, or inline, as in a signature (`fn f(p: record { x: f64 })`) or an enum's payload. Two such expressions are different types even when their fields or variants are the same, and neither converts to the other. This is Zig's rule: a `struct` is identified by where it is written, never by its structure. Checking compares records and enums by where they were written, and the values they were built from.

```rust
const Point = record { x: f64 };
fn len(p: record { x: f64 }) -> f64 { p.x }
let p = Point { x: 1.0 };
len(p);                          // ❌ `Point` isn't the parameter's record
let r: record { x: f64 } = p;    // ❌ nor is it this one
```

**Two evaluations of one expression are the same type when the values it uses are the same**, as in Zig, which keys a type on where it is written and the values it captures ([Q46](./open_questions.md#q46-type-identity-of-a-record-or-enum-expression)). Its identity is the instance that declared it, the expression, and those values: `List(i32)` written twice is one type, and `A(i32)` and `B(i32)` are two even when both bodies are `record { x: T }`. An argument the body never uses is no part of the type:

```rust
fn Pair(const T: type, const U: type) -> type { record { a: T } }
let p: Pair(i32, u8) = .{ a: 1 };
let q: Pair(i32, bool) = p;      // ✅ the body uses only `T`
```

A record in a generic signature, `fn f[T, U](p: record { x: T })`, is the same type for every `U`. A body that runs statements counts every value any of them reads, which may keep apart two calls that Zig would merge.

**Every other type is its structure, with no alias.** A type-building call that gives anything but a record or enum it writes *is* that type, in checking, MIR and bytecode: with `fn MyVec(const N: usize) -> type { [N]u8 }`, `MyVec(10)` is `[10]u8`, and with the body `{ A(T) }`, `Wrap(i32)` is `A(i32)`. A `const` whose value is a type names that type (`const Meters = f64;`), as in Zig, wherever the name is written: with `const U = T;` for a trait `T`, `[X: U]`, `impl U for S`, `U::m(x)` and having `T` in scope all mean `T`, `const Ty = type;` can stand for `type`, and a computed `const C: type = ..` is what it computes. In the compiler, `TypeTable::const_type` is the one place that turns a `const` into a type; before types are known, `scope::followed` says what a name stands for. Tuples, arrays, slices, references, pointers and routine types are their parts. `object { .. }`, traits and worlds keep the old rule for now: a `const` or a call names a new one, and an inline `object { .. }`, like every `dynamic { .. }` view, is its fields.

**A `.{ .. }` literal with no destination type is an anonymous record**: its type is its fields, shown as `.{ x: f64 }`. It **may later become a record type** with the same fields, named or inline, in any order: its fields take that record's types, as a literal written there would, and the value is rebuilt field by field by name. Nothing else converts to a record: no record becomes an anonymous one, or another record. A `.{ .. }` on the left of `=` takes the value apart, so it has the value's type, as a pattern does.

```rust
let a = .{ x: 1.0 };             // `.{ x: f64 }`
let p: Point = a;                // ✅ an anonymous record becomes `Point`
len(.{ x: 2.0 });                // ✅ a literal takes its destination's type
```

**Plain data crosses isolated instances as an anonymous record:** its fields, which the receiver makes into its own record type. A named or inline record stays with the instance that declared it, and a named one can keep its invariants.

**`impl`s go on named types.** An inline record or enum is a type of its own, but no other code can name it, so an `impl` for it could never be used, and `impl Trait for record { .. }` is rejected.

**A record's fields take the record's visibility**, unless marked `priv`: `record { x: f64, priv cache: f64 }`. A `priv` field is visible in the module that declares the record and the modules inside it, by the same rule as a `priv` item. That is what lets a type keep an invariant: `Utf8` hides its `Vec(u8)`, so no other code can put invalid UTF-8 in it. `pub` on a field is an error, since a field can't be more visible than its record. `object { .. }` fields follow the same rule. Only a named record can hide a field: an inline record has no routines of its own to build it, so its fields take no marker, and `dynamic { .. }` fields are a view of what the viewed value has, so they take none either. **A hidden field** is a `priv` field outside its module, or any field of a non-`pub` record in another component. It can't be read, written, or named in a literal or pattern, and a record with one is built only by its own routines, `FromList` or `FromFields`. An anonymous record becomes a named one only where every field is visible, and a `dynamic { .. }` view or reflection sees a hidden field as absent. It still counts for layout, "contains `gc`" and `Plain`. An enum's variants take the enum's visibility, with no markers ([Q30](./open_questions.md#q30-hidden-fields)).

**A named type can be marked to grow** with `_` as its last member ([S35](./syntax.md)): `record { x: f64, _ }` or `enum { A, B, _ }`. Other components then can't build the record with a literal, must end their patterns on it with `..`, and need a catch-all in a `match` on the enum, so adding a field or a variant later breaks none of them. This is Rust's `#[non_exhaustive]`, written as Zig writes a non-exhaustive enum. An inline record can't take it, for now: no other component can name it. Type checking checks what it forbids, and field access (Q30, Q36). A `pub` field can be read and written from outside, as in Rust; read-only access is a method that returns a reference, such as `fn location(&self) -> &Location { &self.location }`.
### `impl`s and coherence

**Rust's orphan rule, applied per component instance (Q40.5):** an `impl` must be in the component that declares the trait or the one that declares the type. Otherwise two components could each implement a foreign trait for a foreign type, and loading both would conflict.

- **Default method bodies** in traits are allowed, as in Rust.
- **Calling through `dyn`** follows Rust's rules: only a method taking `&self` or `&mut self`, with no parameters in brackets and no other `Self` in its signature, is in the vtable; calling any other through the object is an error. A trait with an associated `const` can't be a trait object. A trait method declares whether it is a `fn` or a `proc` ([Functions and procedures](#functions-and-procedures)).
- **Supertraits** are written after a colon, `const Ord = trait: Eq { .. }` (S30), as Rust's `trait Ord: Eq`.
- *Suggestion, not decided:* **`dynamic { .. }` names no traits.** It is structural and traits are nominal. Several traits together are `dyn A + B`, and whether a `dynamic` value implements a trait is checked at runtime with `as? dyn Logger`, which the value's type descriptor can answer.

### How generic code runs

**AIR and MIR are generic** ([Q37](./open_questions.md#q37-mir)): a body is checked and lowered once, whatever its generic parameters are, and a call of a trait member stays the trait's ([MIR](#mir)). Nothing is monomorphized while building MIR. **Bytecode is built per instantiation** ([Q39.13](./open_questions.md#q39-the-interpreter)): generic MIR is lowered once for each set of type arguments, lazily, when that instantiation first runs, and a trait call becomes a direct call of the chosen `impl`, so every register and instruction is concrete. Later, Swift-style witness tables (size, alignment, copy, trace map, methods) passed at runtime will let one generic bytecode serve code that is polymorphic in practice, or crosses a component boundary unspecialized. Trace maps still belong to each instantiation ([Finding every `gc` pointer](#finding-every-gc-pointer)).

**Changes from old cyallo.** Old cyallo wrote generics Rust's way (`Result<T, E>`, `view<T>`); now they are `const` parameters, `[T: Ord]` and `::[..]`. Old anonymous records were structural even when bound to a name; now every record expression is a type of its own, and only a `.{ .. }` with no destination type is anonymous.

### Names, operators and the prelude

- **A variant of a type built by a `fn` is named through the `fn`:** `Option::Some(x)`. The checker evaluates `Option`'s body with `T` as a symbol ([Checking](#checking)) to find the variant, and infers `T` from the use. Inside an `impl`, `Self::Some` works too. A leading-dot form, `.Some(x)` with the type taken from context, may come later.
- **A trait value has type `constraint`** ([Q42.2](./open_questions.md#q42-constraints)), as a sum of traits and `type` do, so a trait-building `fn` is `fn From(const T: type) -> constraint { trait { .. } }`.
- **Operators go through traits** (Q35), so a body checked once can use `<` on a `T: Ord`. A binary operator's trait is built by a `fn` of the right-hand type, with the result as `Output`: `a + b` is `Add::add(a, b)` with `Add(Rhs)`, so `Vec2 * f32` works. `a += b` has its own trait, `AddAssign(Rhs)`, taking `&mut self`, so it works on a field of a `gc` object. `a[i]` goes through `Index(Idx)` and `IndexMut(Idx)`, except an array's or slice's element by a number, which is built in, and `&xs[1..3]` is a slice through `core`'s `Index` of `[]T` by each range type (Q35.9), `-a` and `!a` through `Neg` and `Not`; `&&` and `||` are built in, for `bool`. Comparison is Rust's: `==` through `PartialEq`, `<` and the others through `PartialOrd`, with `Eq` and `Ord` adding that equality and order are total, which floats are not. The primitive types also have built-in rules for every operator, so the interpreter and evaluation during checking take a fast path. An operator `impl` may be a `proc`, so `+` can work on a `gc string` (Q35.4). An operator method is declared a `fn`. An `impl` on plain data must keep it a `fn`; an `impl` on data that isn't plain (a `gc string`, an object) may make it a `proc`, and a call on such data is then impure, as Q29's rule for `&mut` already makes it. So a generic `fn` that uses `+` on a `T` needs `T: Plain` to stay pure, just as it does to mutate a `T`; without the bound the call is impure and allowed only in a `proc`.
- **A method call `x.m(..)`** looks first at the type's own methods, then at methods of traits in scope, as in Rust; when two traits give the same name, that is an error, fixed by writing `Trait::m(x)`. It tries `x`, then `&x` and `&mut x`, then looks through `&`, `gc`, `frozen gc`, `rc`, `Box` and a `Deref` trait for user types, so `Vec(T)` gets slice methods and `Utf8` gets text methods. `impl[T] List(T)` applies to a `List(i32)` by matching the call; an `impl` on a call that gives an existing type is on that type. On `object` and `dynamic` values, `o.f()` calls the property `f` if no method has that name, as in JavaScript; on a record, a field holding a closure is called as `(r.f)()`.
- **A bound can constrain an associated `const`:** `const IntoIter: Iterator[Item = Self::Item];` (S34), Rust's `<Item = T>` with the brackets Cyallo uses for generics. Brackets after a trait never mean a call, so a constraint can't be mistaken for an argument of a trait-building `fn` (`From(T)`), and the two combine: `From(T)[Item = X]`.
- **Visibility has three levels** (S18). An unmarked item is visible everywhere in its own component, `pub` exports it to other components, and `priv` restricts it to its module and the modules inside it. Unlike Rust, a helper shared by two modules of one component needs no marker, and `pub` always means "part of the component's interface". A `pub` signature that names a non-`pub` item gets a warning, since other components can't name it.
- **The prelude** is `core::prelude`, a module of `pub use` items: `Option`, `Some`, `None`, `Result`, `Ok`, `Err`, `Eq`, `Ord`, `Iterator` and `IntoIterator`. Every module of a component that has `core` imports it as a glob, so the module's own names shadow it.

## Components and `core`

A **component** is one module tree, found from an entry file by following explicit `mod` declarations ([Finding the files](#pipeline-overview)). It is the unit that is loaded, isolated and limited: a [resource group](#resource-groups) is typically a loaded component and every task it starts. Old cyallo made the file tree the module tree, found by probing for files; Cyallo keeps explicit `mod`.

### `core`, `std` and `raw`

- **`core` is given to every component**, as Rust's `core` is. It is what old cyallo called the pure std modules: option, result, string, char, num, array, collections, cell, any, object, reflect, generator, gc, rc, mem, channel, and so on. A pure module affects only values passed to it or created by it, so it grants no authority.
- **`std` holds the authority:** fs, net, io, time, random, task, runtime and module. A component gets these only through what its host binds or its world imports. A module that would mix pure and authority-bearing operations is split between the two.
- **Unmanaged memory and other unchecked operations are a dedicated `raw` component**, given only to the init guest (the root component that `cyallo run` or an embedder starts). It replaces old cyallo's `mem::manual`. The init guest can pass it on, but a component never has it unless it was handed over. `unsafe { .. }` blocks ([Syntax](./syntax.md#modules-and-items)) still mark where it is called. **Its operations are all `proc`s.** A `proc` of your own that passes their conditions on to its caller is marked `unsafe proc`; a `fn` is never unsafe.

**Lang items are bound by attributes in `core`'s source**, as in rustc: `#[lang = "Range"]` on the item that implements `<lang Range>`. The compiler finds lang items by the attribute, never by name, so a user's own `Range` can't replace one ([HIR](#hir)).

### Worlds

A **world** is the contract between a component and whoever loads it: what the component may import (other components' exports, and `std` modules) and what it exports. It is a `const` item, as every named type is, usually in an SDK that both sides share:

```rust
const Extension = world {
    import std::io;
    import api;
    export proc activate(ctx: api::Context) -> Result(dyn api::Instance, api::Error);
};
```

- `world`, `import`, `export` and `include` are **contextual words**, meaningful only inside `world { .. }`. None of them is a keyword.
- **A component names its world in its manifest**, under `[world]`, next to the SDK version range it depends on ([The manifest](#the-manifest)). `#![world(..)]` is an error with a fix that removes it.
- The rest of old cyallo's world design is the starting point but isn't reviewed yet: SDK packages, generated `W::Env` and `W::Exports`, opaque types, versioning and the load handshake ([Q22](./open_questions.md#q22-components-and-worlds)).

### The manifest

**A component is a folder with a `cyallo.toml`** (Q31), as in old cyallo:

```toml
[component]
name = "shout"
version = "0.1.0"
entry = "lib.ya"              # optional: `main.ya` if the folder has one, else `lib.ya`

[world]
sdk = "host_sdk@^1.2"
name = "Extension"

[imports]
text = { path = "../text" }   # reached as `text::..`
```

- **TOML**, so editors, CI and other languages read it without Cyallo's parser, and tools can read it before any Cyallo is checked. Unknown sections and keys are errors, to catch misspellings.
- **A file belongs to the nearest folder above it with a manifest.** A subfolder with its own manifest is another component, so `mod` can't reach into it. A `.ya` file with no manifest above it is a component of its own: the file and what it declares with `mod`, so scripts and folders of examples keep working.
- **Modules are still declared with `mod`**, as in Rust, rather than taken from the file tree: the tree is what the code says, and a stray file can't join a component.
- **Imports are paths for now**, bound under their names and loaded once each. A version range (`text = "^1"`) is reported as not resolved yet; ranges, `cyallo.lock` and a registry come with the loading API. Several components in one repository need nothing more, so there is no workspace section.
- `cyallo check` and the language server find a file's component this way; the crate is `cyallo-manifest`.

### Loading

**The target design** (Q22), from old cyallo's last revision, adapted. Built when a runtime exists.

- **Terms.** A *source* is a file tree (in memory, a folder, or a packed `.yamod`). A *component* is a checked source, immutable. An *instance* is a component running with one set of *bindings*, the only names it reaches beyond `core` and its own files; every load is a new instance with its own types. An *SDK* is a component of declarations only: worlds, records, traits.
- **One loading call:** `std::module::load(source.entry("lib.ya"), bindings) -> Result(Instance, LoadError)`, a `proc`. The loader never fetches or searches. The host reads the child's manifest with `std::module::Manifest::parse`, backed by the `cyallo-manifest` crate the CLI uses, finds each import by its own policy, and builds the bindings. A manifest is a claim; authority is only the bindings.
- **Least privilege.** A child gets exactly its bindings, and can only pass on what it holds. An unbound name, an absent file and a denied component are one not-found to the child; details go to the host. `raw` is given only to the init guest.
- **Worlds type the boundary.** A component that names a world in `[world]` is checked against it: it reaches only the world's imports and exports every item with a matching signature. On the host side, `std::module::Env(W)` and `Exports(W)` are type-building `fn`s evaluated during checking, so a typed load needs no generated code: `let ext: Exports(Extension) = std::module::load_world(Extension, source, Env(Extension)::{ io: std::io })?;`.
- **Types across the boundary.** An instance's own types are opaque handles to the host. Types declared in an SDK are shared by both sides, since an SDK has no state. A `_` enum (Q30.8) may gain variants in a minor version.
- **Versions.** Imports and `[world] sdk` take semver ranges. Compiling an SDK produces item and world digests; a load compares SDK name, version and world digest before checking any child code, and a mismatch is a `LoadError` naming the item. The child is always checked at load. `#[since(..)]` and the compatibility table come with the first published SDK.
- **Groups and unloading.** `load` takes the group the instance runs in, under the isolation model the host chose (Q19.1); calls into another group copy plain values and pass handles as `own` or `borrow`. Unloading revokes the instance's capabilities, so calls then return the denied error, and frees its source, which is why a string literal's reference can't leave its routine body.
- **The root.** `cyallo run` builds the root's bindings in Rust: every `std` authority, the CLI's grants, and `raw` for the init guest.
- **Type tables per loaded instance** ([Q40](./open_questions.md#q40-type-tables-when-components-load-and-unload)). Each loaded instance of a component has its own AIR, MIR, bytecode and type table, checked against that instance's own bindings, and a type names its instance; a table refers to its dependencies' and keeps them alive. A component's own instantiations (`Option(S)`, `max[S]`) live in it and are compared across components by structure. A newly loaded component is checked against its dependencies' AIR as loaded. Unloading revokes at once, and the memory is freed when nothing refers to it any more, as the collector decides. The orphan rule and overlap are checked at load, so an `impl` chosen when an instance is checked stays chosen (Q40.5). Today `analyze` still checks one program at once and checks neither rule; splitting it per instance comes with the loader.

## Concurrency

**Tasks are M:N**, like Go's goroutines and the JVM's virtual threads: many lightweight tasks share memory and run on a few OS threads, called *carriers*. A task can move to another carrier when it is resumed.

How this fits the collector:

- **A task that isn't running is already at a safepoint.** Its stack is parked, so the collector scans it without stopping anything. Handshakes ([Safepoints](#safepoints)) are only needed with the running carriers, so there are at most as many as there are OS threads, however many tasks exist.
- **Poll words and allocation buffers belong to the carrier**, not the task. An allocation buffer is only a region to bump-allocate in, so it doesn't matter which task uses it.

### Task stacks move

A task starts with a small stack. When it needs more, the stack is **copied** to a bigger block, as Go does. Old blocks are freed, so tasks cost little memory.

Moving a stack means updating every pointer into it, so **stack maps record every reference, not only `gc` pointers**. That covers `&` / `&mut` (including the data half of fat references) and derived pointers. When a stack is copied, each recorded reference that points into the old stack's address range is shifted by the distance the stack moved. References that point elsewhere (the heap, a `gc` object) are left as they are. This range check is what Go does.

Rules that follow from this:

- **A stack can move at any call**, because a stack grows at function entry. So every reference that is live across a call must be in a slot that the stack map records, and must be reloaded after the call. In Cranelift that means declaring reference values like `gc` values (`declare_value_needs_stack_map`), which spills them around calls. That is the price of moving stacks; Go pays the same.
- **Nothing outside a task's stack may point into it**, because only that stack's maps are updated when it moves. So **a reference to a stack value may be stored only in that same stack**: in locals, and in values that are themselves on the stack. Storing it in heap memory (a `Vec`'s buffer, an `rc`, a `gc` object) or handing it to another task is a compile error. This rules out patterns such as `Vec<&T>` and scoped tasks for now. It can be relaxed later with Go-style escape analysis, where a local whose address escapes is stored off the stack, without breaking any code written under the stricter rule.

  ```rust
  let x = 1;
  let r = &x;                    // ✅ a local
  let pair = .{ a: &x, b: 2 };   // ✅ a value on the stack
  v.push(&x);                    // ❌ a Vec's buffer is heap memory
  spawn(|| use(&x));             // ❌ another task's stack
  ```
- **Native code runs on the carrier's own stack**, not on the task's stack, as Go does with cgo. Rust code can't grow a task's stack: it has no stack checks or stack maps. A task can only be suspended, moved to another carrier, or have its stack grown at a point in Cyallo code (see [Native code and task stacks](#native-code-and-task-stacks)).

### Native routines

A routine the runtime implements, such as `core::panicking::catch`, is declared like any other, with no body and the attribute `#[cyallo::runtime]`:

```rust
#[cyallo::runtime] pub fn catch[T](f: proc() -> T) -> Result(T, Panic);
#[cyallo::runtime(blocking)] pub proc read(file: &File, into: &mut [u8]) -> Result(usize, IoError);
```

- **The runtime finds the implementation by the item's path** in its component (`core::panicking::catch`), in a table it keeps for each built-in component. A missing one is a load error, so a native call never fails for want of its implementation.
- **Only the built-in components may declare one:** `core`, `debug`, `std` and `raw`. `core`'s are the VM's own intrinsics, run by `br.call.intr`; the others' are the host's runtime routines, run by `br.call.rt` (Q43.2). A component is built-in because the runtime loaded it as one, never because of the name it is bound under. A user component can't, since a native routine is outside every check the language makes. Foreign C functions come only through the `raw` component, which only the init guest gets; they will be declared with an attribute there, such as `#[foreign(lib = "c")]`.
- **A native routine may be a `fn`** when the runtime guarantees that it is pure.
- **`#[cyallo::runtime(blocking)]` marks one that may block** (below); a plain `#[cyallo::runtime]` one never blocks.

**A native type is a native type-building `fn`:** `#[cyallo::runtime] pub fn Vec(const T: type) -> type;`. The runtime provides the type, knowing each instantiation's layout and trace map, and its methods are native routines in an ordinary `impl`. `core`'s owned memory works this way: `Vec(T)` and `Box(T)` are native types, which can later be rewritten in Cyallo over native memory routines without changing their API. `Utf8` and `Utf16` are not native: they wrap a `Vec(u8)` and a `Vec(u16)` ([Strings](#strings)).

`extern` is not a keyword.

### Blocking native code

A task blocked inside native code would hold its carrier and stop the other tasks on it. Two mechanisms prevent that:

- **Async-aware native APIs, where the OS supports them**: network I/O, timers, and file I/O through io_uring where available. The operation registers with an event loop (epoll, kqueue, io_uring) and parks the task, and the carrier moves on to other tasks. This is how Go's network poller and Tokio work. It costs no extra thread.
- **Hand-off for everything else**, as Go does for system calls and cgo. The thread making the call keeps its task, but gives its *scheduling slot* (the right to run tasks) to another OS thread, which runs the other tasks. When the call returns, the thread tries to get a slot back. The task stays put because native code runs on the carrier's own stack, and a thread in native code already counts as at a safepoint.
  - **Native functions declare whether they may block,** with `#[cyallo::runtime(blocking)]` ([Native routines](#native-routines)). A call to one that may block hands off immediately.
  - **A monitor thread hands off any other native call that runs too long.**
  - **Foreign functions with no declaration count as possibly blocking.**

### Native code and task stacks

Native code runs on the carrier's own stack. Two facts shape the rules: while native code runs, the task's stack may still move (if a callback into Cyallo grows it), and the task can't be suspended (its native frame is on the carrier's stack).

**Rust runtime code refers into a task's stack by handle and offset**, never by raw address. A `StackRef<T>` holds a handle to the task, plus the value's offset measured from the **top** (high end) of the task's stack. Stacks grow downward, and copying to a bigger block adds space at the low end, so frames keep their distance from the top and the offset stays valid after a move. Go copies stacks the same way.

- Resolving a `StackRef` (current stack top − offset) gives a short-lived `&T`. That reference borrows a scope token, and calling back into Cyallo borrows the token mutably, so the compiler rejects keeping a resolved reference across a callback. It is the same idea as `Local<'s, T>`.
- The cost: one subtraction per resolve, and re-resolving after each callback.

**Foreign (C) code gets raw pointers only to memory that never moves**:

- **Unmanaged memory** from the [`raw` component](#core-std-and-raw), which is allocated and freed explicitly; or
- **A pinned `gc` value** (`pinned gc T`).

So a foreign function that keeps a pointer after it returns, or calls back into Cyallo, never holds a pointer into a task stack. *Suggestion, not decided:* a pointer into the task's stack could still be allowed for foreign functions declared to do neither, such as `read` and `write`. During such a call the stack can't move, because the task is pinned and no Cyallo code runs on it. Undeclared foreign functions would be assumed to do both, matching how undeclared functions are assumed to block.

**A task inside a native call is pinned to its OS thread**, including during callbacks inside that call, as JVM virtual threads are. If a callback waits on something (a channel, a lock), it blocks the OS thread instead of parking the task, and the hand-off above keeps the carrier's other tasks running. Pinning reuses the hand-off mechanism, so it needs no new machinery.

### Resource groups

**Resource limits apply per group**, not per task. A group is a unit of isolation, for example a loaded component together with every task it starts. Starting more tasks doesn't escape the group's limit, and the limit sits exactly at the isolation boundary. Limits per task would let code start a thousand tasks to get a thousand budgets, and memory that several tasks share couldn't be charged to any one of them.

- **Running out pauses the group and reports to its parent.** Each task stops at its next safepoint and is parked, as for any suspended task. The parent then grants more and resumes the group, inspects it, or kills it. Wasmtime's fuel and epoch interruption work the same way, and Erlang's process monitors are the reporting half.
- **Each group has its own spans in the shared collector.** It allocates only from them, so after each marking cycle its live `gc` bytes are known exactly. This is Erlang's per-process heap, applied to a group, and it fits the span layout of the [collector](#collector-designed-for-moving-built-non-moving-first). It relies on no `gc` pointer crossing from one group to another (see [Isolation and channels](#isolation-and-channels)).
- *Suggestion, not decided:* **groups nest**, as Linux cgroups do. A group can create child groups with smaller limits, bounded by its own, so a component given a group by its host can divide it further.
- *Suggestion, not decided:* **CPU fuel is checked at the existing safepoint polls**, at loop back edges and returns, through the carrier's poll word, so it needs no mechanism of its own.

### Isolation and channels

**The host can isolate untrusted code.** It loads a component and gives it only the capabilities it chooses. In old cyallo, component worlds, the module loading environment (`std::module::load` with explicit bindings) and scopes served this purpose: a loaded component had no ambient authority. What carries over is in [Components and `core`](#components-and-core); the parts still open are [Q22](./open_questions.md#q22-components-and-worlds).

`fn` and `proc` fit this: a `fn` has no authority at all, so it is safe to run from untrusted code apart from the resources it uses, which its group limits.

**Isolation inside a process has limits.** It is only as strong as the interpreter and the JIT tiers, so untrusted code must never get the [`raw` component](#core-std-and-raw) or foreign functions. It also doesn't stop side channels: Spectre-style attacks let hostile JIT code read other memory in the same process, which is why V8 isolates hostile sites in separate processes. So code that is *untrusted but not hostile* can share a process, and *hostile* code needs a process of its own.

**So tasks and processes talk through channels**, with the same channel working within a process and across processes.

#### Panics and cleanup

A panic must not leave a resource behind, whether its destructor panics too, never finishes, or never runs.

- **The guarantee is the group.** Every resource outside the program is a handle owned by one group ([What crosses between groups](#what-crosses-between-groups)), and killing a group closes them all. So the worst a group that can't finish unwinding can do is leak memory inside itself, which is freed with it.
- **Destructors are the normal path.** Unwinding runs every destructor. A destructor that panics during unwinding has its panic attached to the first one, as a suppressed panic, as Java's try-with-resources does, and unwinding goes on. Nothing aborts.
- **An uncaught panic ends its task**, after unwinding it, and reports to the group's parent, as running out of fuel or memory does.
- **Pure code is cheap to unwind.** A `fn` holds no authority, so its frames own only memory.
- **JIT frames deoptimise to the interpreter, which unwinds them,** so the tiers need no unwind tables of their own.
- **Destructors are Rust's `Drop`:** a lang-item trait with `proc drop(&mut self)`, run at the end of a scope and during unwinding. It is a `proc`, since closing a resource is an effect.
- **`gc` values have no destructors and no finalizers,** for now. A resource inside a `gc` object is closed explicitly, or by its group when the group ends. Java removed finalizers because when they run can't be relied on.
- **No `panic = abort` mode** for now. The group guarantee makes it safe to add later, if unwinding turns out to cost too much.

#### Error handling

- **A panic is caught with `core::panicking::catch(fn || ..)`,** which returns a `Result(T, Panic)`, as Rust's `catch_unwind` does. Catching is deterministic, so `catch` is a `fn`, and by [purity follows the arguments](#purity-follows-the-arguments) it takes a `proc` closure too. A `catch { .. }` form may come later, as sugar.
- **A `Panic` is a record in `core`:** a typed `kind` (`Overflow`, `IndexOutOfBounds`, `Explicit`, ..), the message as a `Utf8`, the source location (a record of the file, line and column), and the panics suppressed while unwinding, as a `Vec(Panic)`. No error is a bare string.
- **`panic` and `catch` are native routines** ([Native routines](#native-routines)): `#[cyallo::runtime] pub fn panic(kind: PanicKind, message: Utf8) -> never;` and `#[cyallo::runtime] pub fn catch[T](f: proc() -> T) -> Result(T, Panic);`.
- **`core::panicking::panic(kind, message)` raises a panic.** It is a function, not a keyword, and returns `never`.
- **`never` is the built-in type of expressions that don't finish:** a call to `panic`, `return`, `break`, `continue`, and a `loop` without a `break`. It converts to any type. Rust writes it `!`; Cyallo uses a word, since `!` already means "not".
- **`?` works on `Option` and `Result`,** through the `Try` and `FromResidual` lang items ([The `?` operator](#the--operator)). In a routine that returns `Result(U, F)`, `?` on a `Result(T, E)` converts `E` with `From(E)`, as in Rust. `?` never turns an `Option` into a `Result` or back.

#### What crosses between groups

**Groups share no memory, and every resource has one owning group**, as in the WebAssembly component model. Old cyallo cited the component model for its worlds.

- **Memory.** Nothing a group allocates, owned or `gc`, is reachable from another group. Values cross only by copy: plain data is copied into the receiving group's memory, and no `gc` pointer crosses.
- **Resources outside the program** (files, sockets, locks, child processes) are handles, each owned by exactly one group. A handle crosses in one of two ways:
  - **`own`:** ownership moves to the receiver;
  - **`borrow`:** lent for the length of one call, and it can't outlive the call.
- **Calls across a group boundary** copy their plain-data arguments and results, and pass handles as `own` or `borrow`. The callee runs in its own group and is charged to it, the way a system call is charged to the kernel. This is how a child calls what its host bound into it.
- **Long-lived access to another group's resource** (a host's logger, say) is a **revocable capability**: a handle the holder can use and the owner can cut off at any time ("membranes", as in E and Hardened JavaScript). Using it is a call across the boundary, so it runs in the owner's group. After revocation, a call returns an error value rather than faulting, as old cyallo's revocable interfaces did.
- **Killing a group** closes every handle it owns and revokes every capability it handed out. No other group's resources are affected, and no borrow is left hanging, since a borrow ends with its call.
- **Later, not now:** explicit shared memory. A group creates a region of plain data, with no `gc` values and no pointers, and maps it into others, like JavaScript's `SharedArrayBuffer`. Killing another group just unmaps it from that group.

**Between tasks of the same group**, owned values move, as with Rust's `Send`, and a `frozen gc` object may be shared; a mutable `gc` object stays in its task ([Mutation through `gc`](#mutation-through-gc-and-sharing-between-tasks)). References for the cross-group rules: the WebAssembly component model (`own` and `borrow` handles, copied values), Erlang (separate heaps, messages copied), JavaScript's `postMessage` (structured cloning), Cap'n Proto RPC (capabilities across processes).

**Making channels fast.** *Suggestion, not decided.* Go's channel is a struct with a lock, an optional ring buffer, and queues of parked senders and receivers. When a receiver is already parked, the sender skips the buffer: it copies the value straight into the receiver's stack slot and wakes it, so a message costs one copy. The woken goroutine goes into the `runnext` slot of the sender's processor, so it runs next on the same thread with its data still in cache. Cyallo can take the same design and improve on it:

- **Direct hand-off through a `StackRef`.** The parked receiver's slot is a `StackRef` ([Native code and task stacks](#native-code-and-task-stacks)), which stays valid if the stack moves. Go needs extra flags to stop a stack shrinking while a channel operation points into it.
- **A write barrier for `gc` values in a hand-off**, because the receiver's stack may already have been scanned during marking. Go's direct send uses a bulk barrier for the same reason.
- **A `runnext` slot per carrier**, so a woken receiver runs next.
- **Buffered channels without a lock**, as Rust's crossbeam-channel does: a lock-free bounded queue, a linked list for unbounded channels, and parking only when a channel is empty or full. That holds up better than Go's mutex under contention.
- **An inlined fast path.** A channel's element type is known statically, so the JIT can inline "receiver waiting → copy → wake". Go always calls into its runtime for this.
- **The cost depends on the boundary.** Within a group, moving an owned value copies its bits. Across groups, plain data is copied into the receiving group's memory. Across processes, a single-producer single-consumer ring in shared memory, woken with a futex or eventfd (as in io_uring or the LMAX Disruptor). Plain data with no heap parts is copied as it is; anything else needs a flat serialized form, as in Cap'n Proto.

### Collector: designed for moving, built non-moving first

Every rule a moving collector needs is in force from the start:

- precise stack maps and trace maps;
- registered roots (`pinned gc`, `indirect gc`) for non-gc memory;
- frame-local interior references;
- never relying on an object's address unless it is pinned.

The first collector is **non-moving**: concurrent mark-sweep, as Go does. *Built* so far in the interpreter as a non-moving mark-sweep that marks a slice at a time between the task's own instructions, with the write barrier ([Q60](./open_questions.md#q60-the-interpreters-collector)); marking on another thread comes with tasks. Because the rules are already enforced, adding moving later won't break any code, and the first collector is the simplest one that is correct. How Go, V8 and the JVM do it, and why this plan follows mostly Go, is in [the collector comparison](./gc_comparison.md).

- **Spans per resource group.** Each [resource group](#resource-groups) allocates from its own spans, so its live bytes are known after each marking cycle.
- **Heap layout: Go-style spans.** Size-segregated, aligned spans, with mark bits kept per span ("seen" and "scanned" for each object). Green Tea-style marking (scanning a whole span at a time, Go 1.26) can then be added later as a change to the mark loop alone.
- **Moving, later: evacuate fragmented spans during a pause**, as V8 does for its old generation. Objects move only while tasks are stopped, so no read barrier is needed. Moving objects while tasks run (ZGC, Shenandoah) would need load barriers in every tier, and is not planned.
- **Generational, later:** a copying young generation, with old-to-young pointers kept in per-span remembered sets (V8) or a card table (G1). Either fits behind the `gc` store operation below.

#### Barriers

While marking, the collector colours objects *white* (not reached yet), *grey* (reached, fields not yet scanned) and *black* (reached and scanned). If a task stores a pointer to a white object into a black one, and removes the only other path to it, the collector would free a live object. A **write barrier** at each pointer store tells the collector about it. Stores into stack slots get none, because stacks are scanned instead.

**Go's hybrid write barrier** records both the old value being overwritten and the new value being stored. Go introduced it in 1.8, so that stacks could be scanned one at a time while other goroutines keep running, with no final stop-the-world rescan of every stack. That is Cyallo's situation too, with many M:N task stacks. A Dijkstra barrier (V8) needs that final rescan. Snapshot-at-the-beginning (G1, Shenandoah) needs every stack captured at the moment marking starts.

- **Only active while marking.** Otherwise a barrier is a single check of a flag, which lives next to the carrier's poll word. Objects allocated during marking are born black.
- **Placement by type, mechanism per tier.** A store gets a barrier where the stored type holds what the collector follows, however the place was reached. *Built* in bytecode lowering, as the `gc.barrier` instruction ([Q60.7](./open_questions.md#q60-the-interpreters-collector)); MIR has no operation of its own for it. A read barrier, if one is ever needed, would go at a dereference of a `gc` pointer, which MIR tells by its type.
- **The optimizing tier may drop provably redundant barriers**, for example stores that initialize an object allocated in the same function with no safepoint since: the object is black and nothing else can see it.
- **Storing a whole record** into a `gc` object: one barrier per `gc` field, at the offsets its trace map lists (Go has a bulk barrier for this).
- **Storing into an `object`'s added property**: the value's type is known only at runtime, so the runtime decides there whether a barrier is needed.
- **Registering a root** (`pinned gc`, `indirect gc`) during marking marks its target.
- **Upgrading a `weak gc`** during marking marks its target, so the collector can't free an object that has just become strongly reachable again.

## Pipeline overview

```text
source text
  │  lexer                                    ┐
  ▼                                           │ up front, for every file
tokens                                        │ in the module tree;
  │  parser                                   │ per file, in parallel
  ▼                                           │
AST            spans into the source          │ syntax errors are
  │  desugar                                  │ reported here
  ▼                                           ┘
HIR
  │  analysis                                 ┐
  ▼                                           │
AIR            HIR with type information      │ before running, only for
  │  build CFG                                │ declarations reachable
  ▼                                           │ from the entry point
MIR            control-flow graph             │
  │  lower                                    │
  ▼                                           ┘
bytecode       register-based, + feedback vector
  │
  ├─▶ 1. interpreter
  ├─▶ 2. baseline JIT          Winch, vendored, modified to read our bytecode
  ├─▶ 3. efficiency JIT tier   Cranelift, opt_level = none
  └─▶ 4. performance JIT tier  Cranelift, opt_level = speed
```

**Finding the files.** Modules are declared explicitly. *Assumed (from old cyallo):* `mod math;` means `math.ya` or `math/mod.ya`, in the directory of the module that declares it, and `math`'s own modules are in `math/`; both files present is an error. So the whole module tree is known by following `mod` declarations from the entry file, without running anything. That is why every file can be lexed, parsed and lowered to HIR up front and in parallel. The later stages can then rely on the whole tree being there, and run only for declarations reachable from the entry point. Unreachable declarations never get past HIR. MIR and bytecode could additionally be built lazily, on a function's first call; that is not decided.

### Bytecode

- **Register-based**, like V8's Ignition bytecode. A register is a slot in the function's frame. Each function declares how many registers it uses, so there is no small fixed limit, and the bytecode generator never "runs out". In that sense there are infinitely many registers.
- MIR locals map onto registers. `StorageLive` / `StorageDead` tell the generator when a register slot can be reused for another local.
- The interpreter executes the bytecode directly.
- **Feedback vector** (Q39.4, Q39.5): a table kept apart from the bytecode, as JSC's metadata table is, so the bytecode never changes once lowered and tasks on every thread share it without locks. A bytecode instruction that benefits from runtime feedback carries a slot index into it: a property access on an object or a `dynamic` view, and a call worth devirtualizing. Typed arithmetic needs none. The interpreter and the baseline JIT record what they see in those slots, written with relaxed atomics, and the Cranelift tiers read them to specialize. Inline caches live here too, as data: a shape ID and a slot offset, filled by the slow path, with a global (shape, name) cache for the megamorphic case. A function gets its table lazily, and only if it has a dynamic operation.
- **Plain three-operand instructions** (`r3 = add r1, r2`), with no accumulator, as in JSC's LLInt, and typed (`math.add.i64`) (Q39.2). Fused instructions (compare-and-branch, add-immediate, load at an offset) are added where measuring shows they help.
- **Encoding** (Q39.3): a one-byte opcode with an escape to more, one-byte operands, and a `wide16` or `wide32` prefix on the whole instruction when an operand overflows; handlers are generated per width.
- **Scalar registers** (Q39.7), as WebAssembly locals are: each holds a scalar of at most 8 bytes, or a 16-byte vector. A small record or tuple only ever used by field is split into one register per field; any other lives in a frame area that registers point into. The interpreter's frame is the one the modified Winch keeps. An address is a host pointer in every tier, into the task's frame area or the heap (Q43.14), so a reference crosses tiers as it is.
- **Dispatch** (Q39.6): one set of handlers behind a `dispatch!` macro, indexed by opcode, run by `become` through a table on nightly (the default in every build), or by a `match` loop for a target without tail calls; benchmarked in CI. Bytecode is verified once when loaded, and operands are then read unchecked (Q39.11).
- **The collector** finds references through stack maps at each safepoint, built from MIR's types (Q39.8). **Tier-up** uses one budget per function, as V8's: entering subtracts the function's size and a back edge the loop's, against thresholds of N × size, and its slow path is also the safepoint poll and the stack check (Q39.9).

*Built so far:* the format, the verifier, the disassembler, the interpreter with its two dispatch backends (the table with `become`, about 25% faster, in every build, WebAssembly included; the `match` loop for a target without tail calls; a feature names one), and lowering per instance of routines over scalars, tuples, records, enums, arrays, slices and references, with trait calls resolved to their `impl`s, and the frame area: a native block beside the registers, where arrays and whatever has its address taken live, reached through host pointers by typed loads and stores, checked in the block always and elsewhere in debug builds; the block is copied to grow, and every reference into it is shifted through the stack maps lowering builds (Q43.14); a reference to a slice is two registers, its address and its length ([Q39](./open_questions.md#q39-the-interpreter)). The playground shows the bytecode of each routine and of each instance it calls in a Bytecode tab.

*Built so far, baseline JIT:* `cyallo run --enable-jit` translates a function once its budget runs out (`cyallo-winch`, `src/translate/`), on unix x86-64 and aarch64, and with it the small functions it calls. It translates on a thread of its own while the run goes on interpreting; that thread has a copy of the module and is never joined, so a panic in it can't hang a command that holds stderr. Native code keeps the frame as the interpreter does, and calls and returns between translated functions on the interpreter's own frame records, without recursing on the machine's stack, so leaving needs no unwinding. It fills spent budgets itself as far as the work limit allows. At an instruction it doesn't translate, those that need the heap or the host, the interpreter runs that one instruction and native code goes on. Native code can be entered at any instruction, through a jump table, as a higher tier handing a function back will need; the VM enters at a function's start, at a loop's header when a back edge spends its budget, and after what the interpreter ran. An entry that keeps leaving again after a few instructions costs more than it saves, and is given up. On aarch64 loops and calls run 3 to 5 times as fast as interpreted.
- Winch is built around WebAssembly's operand stack. Our modified Winch would treat each register like a wasm local (a frame slot). An instruction like `r3 = add r1, r2` becomes "read r1, read r2, add, write r3", so Winch's value stack lives only for the length of one instruction.

**The Cranelift tiers compile from MIR + feedback**, not from bytecode. V8 (Maglev, TurboFan) and JSC (DFG, FTL) compile from bytecode, because JavaScript has no static types for bytecode to lose. Cyallo's MIR carries static types and places that a plain bytecode would drop. To make this work:

- The lowering from MIR to bytecode records two maps as it goes: **bytecode offset → MIR location**, and **register → MIR local**. On-stack replacement (entering optimized code mid-loop) and deoptimization (going back to the interpreter) both happen at a bytecode offset, and these maps translate between the two.
- Feedback slots are indexed by bytecode instruction. Through the offset map, the optimizing tiers find the slot for each MIR operation.
- MIR must be available when a function tiers up: either kept for functions that get hot, or rebuilt from AIR. Which one is not decided yet.

### Execution tiers

Code moves up the tiers in this order:

| # | Tier | Engine | Leans towards | Comparable to |
| --- | --- | --- | --- | --- |
| 1 | Interpreter | Ours | Starting immediately | V8 Ignition, JSC LLInt |
| 2 | Baseline JIT | Winch, vendored and modified to translate our bytecode instead of WebAssembly | Very fast compiling, no optimization | V8 Sparkplug, JSC Baseline JIT |
| 3 | Efficiency JIT | Cranelift: `regalloc_algorithm = backtracking`, `opt_level = none` | Compile speed | |
| 4 | Performance JIT | Cranelift: `regalloc_algorithm = backtracking`, `opt_level = speed` | Execution speed | |

Cranelift is used directly, not through WebAssembly and Wasmtime.

**Register allocator: always `backtracking`.** Cranelift's other choice, `single_pass`, was measured and rejected. It compiled no faster in practice, and the code it produced ran slower than Winch's, so a tier using it would be worse than the tier below it. `backtracking` is already Cranelift's default for every `opt_level`. Setting it explicitly in both tiers keeps that choice from depending on the default.

Between the interpreter and the baseline JIT, moving is settled (Q39, above). Thresholds, on-stack replacement and deoptimization for the Cranelift tiers are not designed yet.

### Safepoints

A safepoint is a place where a running thread can stop for the collector, with a stack map saying which of its slots hold `gc` pointers. Because task stacks move ([Task stacks move](#task-stacks-move)), the same maps also record every other reference.

| Tier | How it gets stack maps |
| --- | --- |
| Interpreter | Ours: lowering records, from MIR's types, where each frame holds references (registers below the call window, locals in its area, and what each call copied into the area for its callee), which moves a task's frame block today (Q43.14) and will serve the collector |
| Winch | Our modification has to emit them; upstream Winch has no stack maps for our values |
| Cranelift | `FunctionBuilder::declare_value_needs_stack_map` (cranelift-frontend 0.138) marks a value as a GC reference. Cranelift then spills it to the stack around each safepoint and records it in the stack map. Other references are declared the same way, so a moving stack can update them |

**Where safepoints go: the HotSpot scheme**, with placement rules written once and the mechanism chosen per tier.

*Required poll sites* (marked in MIR and bytecode, the same for every tier):

| Site | Why |
| --- | --- |
| Loop back edges | A loop can run for unbounded time without calling or allocating. A running task that never polls would hold up the collector, which must reach every running task, for example to scan its stack |
| Function returns | Bounds the time of straight-line code, like an entry poll would. It also gives the collector a hook into each frame that is returned into, which allows processing stacks lazily, one frame at a time, as ZGC does |

Not at function entry: the check there is the stack-overflow check.

*Stack-map sites*: every call, because a callee may stop and then the caller's frame is scanned too.

*Native code is already at a safepoint.* It holds only `HandleScope` handles, so the collector never needs to stop it. On returning to Cyallo code, it checks for a pending safepoint and waits if one is in progress. This holds only for a collector that doesn't move objects: native code that reads an object through its handle uses a raw address, which a concurrent move would leave stale ([Q38](./open_questions.md#q38-native-code-and-a-moving-collector)).

*Each carrier (OS thread) has its own poll word*, rather than one global flag. The collector can then stop one carrier at a time (a *handshake*), for example to scan that thread's stack, which suits a concurrent collector and Go-like tasks.

*How each tier polls*:

| Tier | Mechanism |
| --- | --- |
| Interpreter | Shares the back-edge counter check used for tier-up, and checks at return instructions. HotSpot's alternative is to swap the dispatch table to one that checks |
| Winch, Cranelift | Load the thread's poll word and branch to a slow path. At back edges, this shares the check with the tier-up counter in tiers 2 and 3 |
| Cranelift performance | May *strip-mine* counted loops: an inner loop with no poll inside an outer loop that polls every N iterations (HotSpot uses 1000). It may drop a poll that it can prove is redundant, for example in a loop whose body always makes a call that polls |

A tier may remove a required poll only when it can prove that the time to safepoint stays bounded.

## Native tier backend

Describe every low-level procedure with a named helper function, such as "load the vtable from an object's base pointer" or "get the base of a trait's data". Do not use magic offsets. Do not write one big emit sequence of unexplained IR or assembler calls.

```rust
// Bad: what is at offset 8? Why that register?
masm.load(base, 8, scratch);

// Good: the helper names the step, and the offset has a name in one place.
fn emit_load_vtable_ptr(masm: &mut Masm, object: Reg, dst: Reg) {
    masm.load(object, layout::OBJECT_VTABLE_OFFSET, dst);
}
```

## Source and intermediate representations

### Preprocessing

#### Lex and tokenize

The lexer produces a token stream. Token recognition is sped up with Rust nightly `std::simd` and/or a perfect hash map for keyword lookup.

- `std::simd` needs the nightly `portable_simd` feature. **The project pins a nightly toolchain** for this, with a dated `rust-toolchain.toml`. The file isn't in the repository yet: add it with the lexer.
- **A token is a kind and a start offset**, not a copy of its text: a `u8` kind and a `u32` byte offset, possibly kept in two parallel arrays. A token's end is the next token's start, or comes from a separate length array if whitespace and comments are dropped from the stream. Diagnostics get a start without walking back through earlier tokens.
- **Identifiers follow Unicode XID**, as in Rust. The SIMD identifier scan treats any byte ≥ 0x80 as part of the run, which is pierre's trick and costs nothing. A run that contains non-ASCII bytes is then checked against XID on a slow path. Pure-ASCII code never pays for it.
- **Keywords are recognised through the interner.** The interner is seeded with every keyword at fixed symbol numbers `0..K`. Interning an identifier then tells you whether it is a keyword with one integer comparison. There is no separate keyword table, and none of the collision problems a hash keyed on a few bytes has.
- **SIMD vectors are 16 lanes (`u8x16`) everywhere** to start with. That works on every target (SSE2, NEON) without runtime CPU detection. Wider vectors (32 lanes on AVX2) can be added later behind the same helper functions, once a benchmark shows they help.
- **Source buffers are padded.** The file loader copies each source file into a buffer with at least one vector width (16 bytes) of zero bytes after its end. Every scanner then loads whole vectors at any offset up to the real end, and discards any match at or past it. The loads are ordinary bounds-checked slice reads, so without the padding they would panic instead of reading out of bounds; with it, the check never fires. Unchecked loads were measured at 1–4% faster (the SIMD helpers only, on a synthetic 24 MB input), so the lexer stays in safe code. When wider vectors are added, the padding grows to match.
- **Lines break at `\n` only.** A carriage return, in `\r\n` or alone, is an error, reported once per file at the first one ([Q25](./open_questions.md#q25-keywords-and-line-breaks-from-the-lexer-review)), so every tool counts lines the same way.
- **Keywords are found by a perfect hash:** a table keyed on the first two bytes, the last byte and the length, built at compile time, so the interner only sees other names.
- **Strings end on the line they start on.** A text or byte string, and a char, that reaches a line break (`\n` or `\r`) before its closing quote is an unterminated literal, so a missing quote only spoils its own line. That keeps error recovery local, which matters for editors, where a quote is often half typed. A text string continues on the next line only with a backslash right before the line break. Raw strings may span lines, since only their closing quote and hashes end them. A separate multi-line literal (Zig-style `\\` lines) may be added later.
- Techniques borrowed from pierre's highlighter, and the reasoning behind these choices, are in the [lexer reference](./lexer_reference.md).

#### To AST

- Use spans to refer to source code. Don't allocate new strings.
- **Identifiers are interned.** Each distinct name is stored once and given a small integer symbol, so comparing two names is one integer comparison. Tokens and AST nodes still keep spans for diagnostics. Files are processed in parallel, so the interner must be safe to share between threads (for example sharded, or lock-free).
- Nodes are arena-allocated and refer to each other by index, for example a typed index such as `ExprId(u32)` rather than a bare `usize`.
- **The parser is written by hand**: recursive descent for items and statements, and Pratt parsing (precedence climbing) for expressions, as rustc, rust-analyzer and Zig do. It follows [Syntax](./syntax.md).
- **Chains are flat.** A run of binary operators of one precedence level, such as `a + b - c`, is one node: a first operand, then operator and operand pairs, grouped from the left. An `if` with its `else if`s is one node with a list of arms. A long chain then doesn't make a tall tree. Trees are never rebalanced, since regrouping would change what a program means. Method and field chains are not flat.
- **It builds a typed AST**, not a lossless syntax tree. The lexer keeps whitespace and comments as tokens, so a lossless tree for editors or a formatter can be added later without changing the lexer.
- **It recovers from errors.** Syntax errors are reported for every file up front, and the language server needs a tree for broken code. On an error the parser records a typed diagnostic, skips to a safe token (`;`, `}`, or the start of the next item), and leaves an `Error` node in the tree.
- **It is built in three steps**, each reviewed on its own: expressions, types and patterns; then statements and blocks; then items (`const`, `fn` and `proc`, `impl`, `mod`, `use`, attributes).
- **Tests compare a printed tree with expected text**, and `proptest` checks that on any input the parser never panics and always finishes.

#### Stack and tree limits

The parser and every pass after it walk the tree by recursion, so deep input must not overflow the stack.

| Limit | Default | Library | Command line |
| --- | --- | --- | --- |
| Stack of each front-end thread | 8 MiB | `Options::stack_size` | `CYALLO_STACK_SIZE`, in bytes |
| Height of a syntax tree | 1,024 levels | `ParseOptions::max_tree_height`, `Options::max_tree_height` | `CYALLO_MAX_TREE_HEIGHT` |
| Nesting while parsing | 256 levels | fixed | fixed |

- **The command line and the language server read the two variables once, when they start**, and run everything on a thread of that size. A value that isn't a number above zero is an error.
- **A node over the height limit becomes an `Error` node** and is reported, so no later pass sees a taller tree.
- **The limit applies to `core` too**, so a very low one reports problems in `core` itself.
- *Assumed:* the default height of 1,024. On an 8 MiB stack, a debug build survived about 2,500 levels of its worst case.
- **The two settings are not checked against each other.** A much smaller stack, or a much higher limit, can still overflow.
- **Calling the parser or HIR lowering directly runs on the caller's stack.** The AIR entry points and the tools start their own threads.
- **WebAssembly can't start threads with their own stack**, so there the stack is set when the module is linked. The [playground](../playground/README.md) links 8 MiB, and limits trees to 48 levels for the sake of its page.

### HIR

High-level IR

*per file* · *parallelizable*

Desugaring: high-level syntax sugar is lowered into its underlying form.

Because HIR is built per file, desugaring cannot depend on name resolution or on other files. Generated code therefore refers to core items as **lang items**: fixed items the compiler knows directly, not identifiers to be looked up. A user's own `IntoIterator` or `Range` can't change what a `for` loop or range literal means.

Below, a lang item is written `<lang Range>`. Tools that display HIR (pretty printers, diagnostics) may show it simply as `Range`, but it is never resolved by name.

**Rules for every desugaring**

- `<_n>` stands for a compiler-generated binding. It is hygienic: user code cannot name it or collide with it.
- Every generated node keeps the span of the source construct it came from, plus a marker of which desugaring produced it (for example `Desugaring::ForLoop`). Diagnostics then point at, and talk about, the code the user actually wrote.
- Names of lang items below follow Rust's until Cyallo's `core` is designed. Each is bound by a `#[lang = ".."]` attribute on its item in `core` ([Components and `core`](#core-std-and-raw)).

#### `for` loops

```rust
'label: for <pat> in <expr> <body>
```

becomes

```rust
{
    let mut <_1> = <lang IntoIterator::into_iter>(<expr>);
    'label: loop {
        let <pat> = match <lang Iterator::next>(&mut <_1>) {
            <lang Some>(<_2>) => <_2>,
            <lang None> => break,
        };
        <body>
    }
}
```

- The label, if any, moves to the generated `loop`, so `break 'label` and `continue 'label` keep working.
- `<pat>` must be irrefutable, because it is bound with `let`.
- *Assumed (follows Rust):* a `for` loop evaluates to `()`, so `break <value>` inside its body is an error. The `ForLoop` marker lets the error say "`break` with a value inside a `for` loop" instead of talking about the hidden `loop`.
- *Assumed (follows Rust):* if Cyallo adopts Rust's rules for how long temporaries live, use `match into_iter(<expr>) { mut <_1> => loop { … } }` instead of `let`. Temporaries created while evaluating `<expr>` then live for the whole loop rather than being dropped at the end of the `let` statement.

#### `while` loops

```rust
while <cond> <body>
```

becomes

```rust
loop { if <cond> <body> else { break } }
```

#### `while let` loops

```rust
while let Some(item) = iter.next() { … }
```

becomes

```rust
loop { if let Some(item) = iter.next() { … } else { break } }
```

`if let` itself is **not** desugared: it stays an `if` whose condition is a `let`, as in rustc's HIR. That form also covers `let` chains (`if let A = a && let B = b`). A `match` guard keeps its `let` the same way.

[Flat chains](#to-ast) stay flat in HIR.

#### Range literals

| Literal | Desugars to |
| --- | --- |
| `a..b` | `<lang Range> { start: a, end: b }` |
| `a..=b` | `<lang RangeInclusive> { start: a, last: b }` |
| `a..` | `<lang RangeFrom> { start: a }` |
| `..b` | `<lang RangeTo> { end: b }` |
| `..=b` | `<lang RangeToInclusive> { last: b }` |
| `..` | `<lang RangeFull> {}` |

The set and the field names follow Rust's new `core::range` types, which use `last` for an inclusive end. So does iterating them (*Assumed*, follows Rust): `Range` is an `Iterator`, and `RangeInclusive` is not but converts through `IntoIterator` to a `RangeInclusiveIter`, which remembers when it gave `last`, so `for b in 0..=255u8` never steps past the type's largest value.

#### The `?` operator

```rust
<expr>?
```

becomes

```rust
match <lang Try::branch>(<expr>) {
    <lang ControlFlow::Continue>(<_1>) => <_1>,
    <lang ControlFlow::Break>(<_2>) => return <lang FromResidual::from_residual>(<_2>),
}
```

- The `return` leaves the innermost routine or closure, as in Rust.
- *Assumed (follows Rust):* the lang items are Rust's `Try`, `ControlFlow` and `FromResidual`, so `?` works on any type that implements them, not only `Result` and `Option`. Which types implement them belongs to the error-handling design, which isn't done yet (see [Not yet designed](#not-yet-designed)).
- The generated nodes carry the `QuestionMark` marker, so a type error can talk about `?` rather than the hidden `match`.

#### The chain operator

```rust
<first> |> <stage1> |> <stage2>
```

becomes one flat block, whatever the length of the chain:

```rust
{ let <_1> = <first>; let <_2> = <stage1>; <stage2> }
```

- Each `$` in a stage is the binding before it, `<_1>` in `stage1`; a stage that uses no `$` is a callee, called as `<stage>(<_n>)`.
- The block and its `let`s carry the span of the whole chain, and each `$` its own, with the `Pipe` marker. A move error names the binding `$`. A closure in a stage captures it as it captures a variable.

### Analyzed IR

or **AIR**

HIR together with type information. AIR keeps HIR's tree shape. Building the control-flow graph (MIR) comes after it, because MIR's decisions need types: whether an operand is `copy` or `move`, and whether `.foo` is a fixed-offset field or a dynamic property lookup. For MIR, AIR also keeps the routine each method call and associated path resolved to, whether each checked type is `Copy`, and the type of each method's `self`.

AIR is where type errors are found. For a run it is built before running, for every declaration reachable from the one the host asks for; tools build it for every declaration ([When errors are reported](#when-errors-are-reported)).

**What is built so far** (`crates/cyallo-air`), everything before type checking, and its first stage:

1. **Loading.** A component's module tree is read through a loader (in memory, or a directory), following `mod` items from the entry file, one level of the tree at a time. The files of one level are lexed, parsed and lowered to HIR in parallel, one thread per core, each with the [configured stack](#stack-and-tree-limits), and then added in declaration order, so ids don't depend on timing. All files share one interner. `core` is embedded and loaded first, and bound under the name `core`.
2. **Module scopes.** *Assumed (follows from S3):* one namespace per module, since every named type is a `const` item. `use` items are resolved together, repeating until no more resolve, so their order doesn't matter. An explicit item or import shadows a glob import. A name that two globs give different meanings is ambiguous, and using it is an error, as in Rust. A module declared twice is an error, and is loaded once. A path starts at `crate`, `self`, `super`, `Self`, a name in the module, another component bound by name (`core`), or a built-in type.
3. **Names in items.** *Assumed (follows Rust):* a `let` binding is visible after its statement, a match arm's bindings in its guard and body, an `if let`'s bindings in its `then` block, and a guard's `let` bindings in the rest of its arm. A `proc` closure's body sees only the variables its capture list names; items, `const` parameters and generic parameters need no listing. Each alternative of an or-pattern binds the same names in the same way, and a name is one local whichever alternative matched. A block's items and `use`s are visible in the whole block and in the items nested in it, which don't see its variables. A bare name in a pattern that names a `const` is a path pattern. Generic and `const` parameters are locals. `Shape::Rect` resolves to the variant when `Shape` is a `const` item whose value is an `enum`. A path that goes on into something only types can show (`T::Item`, `Self::Some`, `i64::MIN`) is kept for type checking. Method and field names, and labels, are not resolved.
4. **Lang items.** Items in `core` marked `#[lang = "Name"]` are bound to the lang items HIR generates, and the attribute anywhere else is an error. *Assumed:* a lang item that is a member (`Iterator::next`, `Option`'s `Some`) is found by name inside the marked item, since variants and trait members can't carry attributes.
5. **Reachability**, for a run ([`Analyzer`](#when-errors-are-reported)). The declarations referenced from those the host asks for, transitively, including lang items that desugared code names. As in Rust, a trait's methods and items can only be used where the trait is in scope: a method call or associated item (`x.m()`, `S::m`) refers to every trait in scope there that declares the name, and a trait out of scope is as if it didn't exist. An `impl` is reached when the item its self type names is reached, or its self type is no declared item (`i32`, `&T`, a generic `T`) or a `const` whose type only checking knows, and, for a trait `impl`, its trait is too; another name for a type or trait counts as the item it names. An `impl` with no trait whose self type is no declared item, as `core`'s `impl[T] []T`, is reached once a reached item calls a method or names an associated item it declares. Until types resolve method calls, all of its methods are kept. An `impl` can become reached by two requests together, when one reaches its type and another its trait.

6. **Types, stage 1** (`types.rs`). Every type written in the program goes into one table, hash-consed so equal types share an id, and every routine gets a signature: its bracket parameters (type or lifetime, with bounds), its parameters and its return type, `()` when none is written. Each `const` is classified as a named type (its value is a `record`, `object`, `dynamic`, `enum`, `trait` or `world`), another name for a type (`const Meters = f64;`, `const Ints = List(i32);`), a type only evaluation can tell (declared `: type`), or a value. Nothing is evaluated yet: a type-building call stays an application, an array's length stays the expression written, and `T::Item` stays as written; running them is stage 2. A parameter stands for a type when its type or bound is `type`, a trait, or several bounds, so `[N: usize]` is a value. Reported: a path in type position that names no type (a value `const`, a module, a variant, a value parameter, a routine that doesn't return `type`); a type-building call with the wrong number of arguments, or an argument of the wrong kind (a type, a value or a lifetime); arguments on a type no call builds; and a `const` naming a type that refers to itself. The language server's hover shows a routine's signature and what a `const` is.
7. **Types, stage 2** (`types/eval.rs`). Each call of a type-building `fn` is expanded: its body runs with the parameters bound to the arguments, which may be symbols such as a generic `T` (Q26.1). A body that ends with a record, object, view or enum gives a named type with the arguments put in (`Option(i32)` is `enum { Some: i32, None }`, `Buf(16)` is `record { bytes: [16]u8 }`); one that ends with another type is that type (`{ T }`), which every later stage sees instead of the call; a `#[cyallo::runtime]` one, such as `Vec(T)`, is provided by the runtime; and one that branches or runs statements is run as bytecode (item 10, Q44.8), and stays as written where it decides something about a generic argument. Expansion is lazy inside a type, so a recursive type doesn't loop; a call that builds an ever larger call of itself (`Grow(List(T))` inside `Grow`) is stopped at a nesting depth of 64, with fuel (100,000 expansions) as a backstop. Every type-building `fn`'s body is also expanded once with its parameters as they are, so a body that ends with no type is reported even if nothing calls it. A value argument may be any value known while checking, a record as well as a number, and two calls are the same type exactly when the values of the arguments the body uses are (Q44.9, Q46.1): each argument's value is recorded in `TypeTable::values`, and one that can't be known is reported where it is written. The playground's AIR tab shows each item's signature and what each call expands to. A type that holds itself by value is an error (`types/infinite.rs`), found before any code runs, so every later stage may walk a type's parts and know that this ends.
8. **Types, stage 3a** (`types/check/mod.rs`). Every routine body and every `const` value is checked as Rust does (Q26.2): types flow down from what is expected (a parameter, an annotation, a return type) and up from what is written, through inference variables that unification binds, and a generic routine gets fresh variables at each use. Literals are Zig-style (Q26.3): an integer literal fits any numeric type its value fits, and is reported when it doesn't (`let b: u8 = 256;`); a float literal fits any float type; a string literal becomes `&utf8` or `&utf16`, `&utf8` when nothing says. A literal nothing fixes keeps its literal type, `{integer}`, in an immutable variable or a `const`, which is a constant; a `let mut` needs its type written, as Zig's `var` does. Checked: locals and parameters, `let`, blocks, `if`, `match` with patterns of tuples, records and variants, loops and the jumps out of them (a `while` or `for` gives `()`), `return`, calls of known routines and variant constructors, tuples, arrays, fields through `&`, `gc`, `frozen gc` and `rc`, record and `.{ .. }` literals with their missing and unknown fields, `gc` and `rc` allocation, `as` casts, assignment, and operators on primitive types. Reported: a value of the wrong type, a call with the wrong number of arguments, a call of something that isn't a routine, a missing or unknown field, a literal that doesn't fit, an unfixed `let mut`, an operator that doesn't apply, and a cast `as` can't do. A mismatch involving something already reported isn't reported again. Each expression's and local's type is kept for tools and MIR; hover shows a local's type. *Checking fails closed.* Every question about a type (its fields, its variants, what `.*` gives, whether a cast or a pattern applies) is answered from the type when the type is known, and a known type without the answer is reported: `x.*` on a `u8`, `let (a, b) = 1u8;`, `E { a: 1 }` on an enum, `match e { E::Nope => .. }`. Only two answers are silent. The type holds a problem already reported (`TyKind::Error`), or it can't be known while this body is checked: a path through a type not projected yet (`T::Item`), a type only evaluation tells, a type-building call left as written, or a property an open object or view (`..`) doesn't list, written or deleted. `TyKind::Unknown` means only these. An inference variable not bound yet is neither: the question is kept, the expression gets a fresh variable, and when the body is checked the kept questions are asked again until none can be answered, so `pick(.{ zz: true }, p)` with `p: Point` reports `zz` once `T` is `Point`. A `.{ .. }` literal still unbound then is the record of what is written; any other question still waiting is reported as needing its type written, as Rust's E0282 is. `as` widens between primitive types (Q47) and does what a coercion does, and nothing else. `x.*` follows a reference or pointer, and otherwise gives the `Target` of `x`'s `Deref` `impl`. A field or property that a record, or an object or view without `..`, doesn't declare is reported when it is read, written or deleted; on an open object or view, reading one gives `Option(&dynamic { .. })`. Probing for a property any value may have is for a `reflect` component, not designed yet. `f::[T](..)`, `Point::new::[T](..)` and `p.get::[T](..)` check how many arguments the brackets take and whether each is a type or a value. A generic parameter nothing fixes needs its type written too, so `let x = make();` is reported where its bounds would be checked; a variable in a reported mismatch takes the error, so it isn't reported again. In a pattern, `T::NAME` is looked up on `T` (`i64::MAX`, `m::E::A`), a variant that holds a value must match it (`Some(..)`, not `Some`), and a struct pattern without `..` names every field, as Rust's does. A `const` of an `impl` reached through its type (`P::ZERO`) is reported, as a value and as a pattern, until MIR can lower it. `e.[..]` on a generic routine named by its path is checked as `::[..]` and gives the instance (`id.[i32]` is a `fn(i32) -> i32`), and MIR builds it as that routine; on anything else it is reported while `core` has no `Specialize` (Q21). On the front-end benchmark (25,600 routines, 1.6 million expressions) it adds about 165 ms: inference variables live in a list per body and are never hashed, a type records whether a variable is inside it so resolving one without costs nothing, and expression types are stored densely by index.
9. **Types, stage 3b** (`types/check/traits.rs`). Every `impl` goes into one table, indexed by the head of its self type (`Point`, `Range`, a primitive, `&`), with blanket `impl`s such as `impl[I: Iterator] IntoIterator for I` apart. Where several `impl`s of one trait fit a use, the arguments, then the expected result, then a literal's default type choose one (`traits/overload.rs`), and otherwise the use is ambiguous. No two `impl`s of one trait may be for one type: headers that unify are an error unless a bound is certainly false for what they unify to. Matching an `impl` against a type gives its generic parameters fresh variables and checks their bounds; a failed match undoes what it bound. Checked through it: method calls (Q35.5, Q35.6), looking at the type's own `impl` first, then the traits it implements, then a generic parameter's bounds, and through `&`, `gc`, `frozen gc`, `rc` and a `Deref` `impl`'s `Target` when nothing matches; `Point::new` and `Self::None` as values; operators on types other than primitives through their traits (`a + b` gives `Add(B)`'s `Output`, and `==` and `<` need `PartialEq` and `PartialOrd`); `x[i]` through `Index(I)` on anything but an array or slice; the desugared `for` and `?` as calls of trait members (`IntoIterator::into_iter`, `Iterator::next`, `Try::branch`, `FromResidual::from_residual`), where `Self` comes from the arguments and the `impl` found then fixes associated `const`s such as `Self::Item`; and closures, whose parameter types come from what is written or from the routine type expected. Primitive types implement the comparison, arithmetic, bit and `Step` traits by built-in rules (Q23.7). Reported: a method no `impl` gives (`` `Point` has no method `missing` ``), and an operator no trait gives. A method on an object or view is a property call and is not checked (Q35.8). Only the traits in scope where the call is written give methods, as resolution records them for each call and path, and two of them giving the name is reported (Q35.5); a generic parameter's bounds always do. A method call on an unfixed literal (`{integer}`) is not checked yet. `core` gained `Step`, `Range`'s `Iterator` `impl` over it, and the blanket `IntoIterator` `impl` for iterators. On the front-end benchmark, whose 25,600 routines each run a `for` and a `?`, checking now takes about 100 ms more than stage 3a did (analysis is about 440 ms); what a trait member gives for a `Self` with no variable left is kept for every body, and an inference variable meeting an error type takes it.
10. **Types, stage 3b, part 2** (`types/check/init.rs`, `types/comptime.rs`). *Initializers* (Q27): `T::[a, b]` checks each item against the `Item` of `T`'s `FromList` `impl`, and `T::{ .. }` checks the braces as a literal of its `FromFields` `impl`'s `Fields`; before `::` may come a type, a type-building call, or a bare type-building `fn` whose arguments are inferred (`Vec::[1u8, 2]` is a `Vec(u8)`). A type without the `impl` is reported. *`delete o.f`* gives `Result(Option(F), Fixed)` with `F` the field's type, through references and pointers to the object or view; a record's field, an object's declared field and a view's field listed without `?` always exist, and deleting one is reported; a property an open object or view doesn't list has a type not known yet, and on any other type deleting one is reported. `Result` and `Fixed` (in `core/property.ya`, its name marked open) are lang items for it. *Code run while checking* (Q17.5, Q44) runs as bytecode on the interpreter, as Zig runs `comptime` code, through `types::comptime::Evaluate`, which a higher crate implements (`cyallo_eval::analyze`); with none, nothing is evaluated and values are known only when the program runs. What checking needs mid-body is checked on demand, with that body paused, then built to MIR, lowered with whatever it calls and run; each call and loop iteration costs one unit of fuel (100,000 per evaluation), calls nest at most 256 deep, and the frame area, heap and registers are limited (Q44.5). A panic, running out of fuel or memory, nesting too deeply, and a `const` whose value needs itself are reported once, where it happens or at the `const`. An integer literal nothing types runs as `core::Int`, an integer of any size, so `const BIG = 1 << 200;` keeps every digit until a use gives it a type (Q44.7). Records, enums, arrays and methods run and are read back, so `const N: usize = sum(Point { x: 3, y: 4 });` gives `[N]u8` a length. An array length or value argument written as an expression (`[N + 1]`, `Buf(2 + 2)`) runs as an anonymous `const`. Every value written in a type, a literal, `const` or parameter included, is first checked as an expression of the type its place gives, `usize` for an array's length and the parameter's type for an argument, and nothing reads a value that didn't check; one a type-building `fn` computes from its parameters, as `[N as usize]u8`, is evaluated for each call's arguments (Q44.10). A `type` is one word, a handle to a type AIR has or a description of one the body builds from its parameters, which AIR fills in with the call's arguments (Q44.8), so a type-building body that branches or runs statements (`if big { u64 } else { u8 }`) and a computed `const` declared `: type` run too; comparing a type with a generic parameter leaves the call as written. *Assumed:* a value's `#[fuel(n)]` is not read; calls are not memoized. A lifetime of an `impl` or routine becomes elided where its signature is used, since regions are not checked yet. `core` gained slice methods (`len`, `is_empty`, `get` and `iter` with its `Iter` type, in `core/slice.ya`) and `upgrade` for `weak gc` and `weak rc` (`core/pointer.ya`); a method call looks at an array as a slice last.
11. **Conversions to views** (`types/check/view.rs`). A pointer or reference to a value converts implicitly to the same kind of pointer to a `dynamic` view of it (`&Point` to `&dynamic { x: f64 }`, `gc Player` to `gc dynamic { name: bool }`), as the [conversion table](#conversions) says. Each field the view lists without `?` must be guaranteed by the source: a record's field, an object's declared field, or a field a source view lists without `?`, of exactly the view's type. The source must be `Owned`: a `dynamic` value holds no borrow, since `as?` may cast it back where no lifetime can be checked (Q45.6). Reported: a source holding a reference (`ViewOfBorrowed`), a field the record doesn't have (`MissingField`), one it has with another type (`FieldTypeMismatch`), and one the source doesn't guarantee, with the hint to mark it `?` or use `as?`; and, as a warning, a `?` field a record can never have as written. Extra source fields are hidden. *Assumed:* `&mut` converts to a `&` view, and the pointer kinds must otherwise match; `as?` to a view is not checked.
12. **Types, stage 4** (`types/check/marker.rs`, `purity.rs`, `hidden.rs`). *Markers* (Q34, Q36, Q41): `Sized`, `Plain`, `Owned`, `Send` and `Sync` are computed from a type's fields, in `core/marker.ya` and the prelude (`Sized` from a primitive's table entry, never given up, and recorded for the target of every reference type, for lowering); a type that contains itself keeps a marker unless something in it takes it away, a type's header gives one up (`record: !Plain { .. }`), and only `core` writes their `impl`s, for native types (`impl[T: Plain] Plain for Vec(T) {}`). `Copy` is declared by a type's item with no header, and held where the type is plain, has no `Drop` and every field is `Copy`: a named type's `impl` is checked, and an instance of a type-building `fn` named alone (`impl Copy for Pair {}`) is `Copy` where its fields are (Q45.7). A generic routine's bounds are checked at each use once its arguments are inferred (`` `Vec(gc P)` doesn't implement `Plain` ``). *Purity:* a `fn` body or `const` value can't read or write through `gc`, `rc` or weak pointers or into an object or view (`frozen gc` may be read, Q36.5), allocate on the collected heap, take `&mut` to data that isn't plain (given or not, so a generic `fn` that mutates a `T` needs `T: Plain`, Q29), unless the data is a parameter bounded `?Plain`, which leaves the impurity to a call that gives it data that isn't plain (Q36.8, so `Display::fmt` is a `fn` into a buffer and acts as a `proc` into a host sink), or call a `proc` it wasn't given. Which parameters each `fn` calls a routine from is found once every body is checked, through the `fn`s it hands them to, and a call that gives a `proc` there is impure (Q36.4); a call in a `fn` that hands on its own parameter is the caller's to answer for, whether directly, through a local (`let g = f;`) or inside a literal, tuple or array (`Handler{ run: f }`). A call of a trait's member that has no body may be any `impl`'s, so it counts as calling every argument. A `fn` and a `proc` are different types: a `fn` converts to a `proc` and either to an `unsafe proc`, never the other way (Q17.4). *`unsafe`:* calling an `unsafe proc` needs an `unsafe { .. }` block, in an `unsafe proc`'s body too, as in Rust 2024. *Hidden fields* (Q30): reading, writing or naming one in a literal or pattern is reported, a literal can't build a record with one or another component's record marked `_`, a pattern on such a record needs `..`, a `match` on another component's enum marked `_` needs a catch-all, and a view sees a hidden field as absent. `Step` now requires `Plain`, so `Range`'s iterator steps through `&mut` in a `fn`. Also checked: a trait `impl`'s member keeps the trait's `fn` or `proc` (a `fn` may implement a `proc` member); an operator method, or a member taking `&mut self`, may be a `proc` only on data that isn't plain, and using it in a `fn` or `const` is impure (Q35.4, Q36.8); assigning to, or taking `&mut` to, a field of a `frozen gc` object is reported (Q34.2); and an anonymous record becomes a named one only where every field is visible (Q30.3).

*Assumed:* what is analyzed once is an item written in a module, so a block's items are analyzed with their routine and an `impl`'s methods with the `impl`. An `impl` written inside a routine that nothing reaches is not seen. `core` is analyzed in full. Problems with the program as a whole (loading, duplicate names, an unresolved `use`) concern every request. With generics, what is analyzed once will have to be a declaration with its `const` arguments.

The built-in types are Rust's primitive types without `str`, plus `utf8`, `utf16`, `string` and `type` ([Strings](#strings)), and `never`. They are one enum, `Prim`, backed by one table of each one's name, class, width and sizedness (`crates/cyallo-air/src/prim.rs`, Q41), which every stage asks instead of matching on names. Visibility is checked at three levels: a path into another component finds only its `pub` names, and a path to a `priv` item works only inside the item's module. A `priv` marker on a field of an inline record is an error. The inside of `world { .. }` is not resolved. The open points are in [Q23](./open_questions.md#q23-core-and-name-resolution).

### MIR

Mid-level IR, built from AIR (`crates/cyallo-mir`). *Adapted from Rust's MIR* ([rustc dev guide](https://rustc-dev-guide.rust-lang.org/mir/index.html)).

**MIR is built only from a checked program.** If AIR reports an error (a warning doesn't count), no MIR or bytecode is built, as Rust stops after type checking: a body that doesn't type-check has no meaning to lower. The playground says so in the MIR and Bytecode tabs.

- A control-flow graph, one for each routine body, `const` value and closure.
- No nested expressions: every intermediate result lands in a local.
- Decides storage lifetime for locals (see `StorageLive` / `StorageDead` below).
- **Generic** (Q37.4): a body is built once, whatever its generic parameters are. A trait member is called as the trait's (`next(move _10)`), and a `const` parameter is a constant known per instantiation. The interpreter and the JIT specialize per type later; nothing is monomorphized while building MIR.

*The text representation below is for humans to read. Its exact syntax is not fixed.*

#### Vocabulary

- **Basic blocks**: the units of the control-flow graph. Each one consists of:
  - **statements**: actions with exactly one successor.
  - **a branch** (Rust calls it a *terminator*): an action that may have several successors. Exactly one, always at the end of the block.
- **Locals**: memory locations allocated on the "stack" (conceptually, at least), such as function arguments, local variables, and temporaries. They are identified by an index written with a leading underscore, like `_1`.
- **Places**: expressions that identify a location in memory, like `_1` or `_1.foo`. In Rust, `.foo` is always a field at a fixed offset. In Cyallo that holds only for statically typed values, whether owned, borrowed, `rc` or `gc`.

  If `_1` is an `object { .. }` or a `dynamic` value, `.foo` is not a place. It is an explicit operation that looks the property up at runtime and records feedback for the inline cache, for example `_2 = get_prop(copy _1, "foo", feedback: #3)`. A place is a pure address calculation that a backend can fold into a single load. A dynamic lookup can miss, fail, or update its cache, and it needs a feedback slot index that a place has nowhere to keep. An object's declared field is at a fixed offset, so it is a place.
- **Rvalues**: expressions that produce a value. The "R" means they appear on the right-hand side of an assignment.
- **Operands**: the arguments to an rvalue. Each is either a constant (like `22`) or a place (like `_1`).

#### Local numbering

*Assumed (follows Rust).*

| Local | Holds |
| --- | --- |
| `_0` | the return value |
| `_1` … `_argc` | the function's arguments, in order; `self` first in a method |
| `_argc+1` … `_N` | user variables and temporaries, in the order they are made, then drop flags |

A closure's `_1` is the closure itself, whose fields are its captures; its parameters follow. A `const` parameter is not an argument.

#### Statements

```text
<Place> = <Rvalue>                                  assignment
StorageLive(<Local>)                                the local's slot comes into use
StorageDead(<Local>)                                the local's slot is free; reading it again is a bug
set_prop(<Operand>, "name", <Operand>, feedback: #n)  writes a property of an object or view
```

`StorageLive` / `StorageDead` let the backends reuse stack slots. They also give the GC exact liveness for its stack maps. Poll sites need no statement of their own. They follow from the control-flow graph: every back edge (a jump to a loop header) and every `return` is a required poll site (see [Safepoints](#safepoints)). In bytecode, the same sites are backward jumps and return instructions.

```text
<Rvalue>  = <Operand>
          | & (mut)? <Place>
          | <Operand> <op> <Operand>            arithmetic, bits and comparisons on primitive types
          | -<Operand> | !<Operand>
          | <Operand> as <Type> | <Operand> as? <Type>
          | (<Operand>, ..) | [<Operand>, ..] | [<Operand>; <Operand>]
          | Type{ f: <Operand>, .. } | Variant(<Operand>)
          | discriminant(<Place>)
          | gc <Operand> | frozen gc <Operand> | rc <Operand>
          | get_prop(<Operand>, "name", feedback: #n)
          | delete_prop(<Operand>, "name", feedback: #n)
          | name::{closure#n} [<capture>: <Operand>, ..]

<Operand> = <Constant>
          | copy <Place>
          | move <Place>              (for a `gc T`, both copy the pointer)

<Place>   = _n | <Place>.field | <Place>.0 | *<Place> | <Place>[_n] | (<Place> as Variant)
```

#### Branches

```text
goto -> bbN
switch <Operand> [<value>: bbA, ..., otherwise: bbZ]
<Place> = <callee>(<Operand>, ...) -> bbN
drop(<Place>) -> bbN
return
unreachable
```

A callee is a routine, a routine value (`copy _2`), an operator's trait method (`Add::add`), an object's method looked up at runtime (`call_prop(copy _1, "m", feedback: #0)`), or what an initializer calls (`<Vec(i32) as FromList>::from_list`).

#### Building

Expressions are lowered as rustc lowers THIR: an expression is written into a place, and `if`, `match`, `loop`, blocks, `&&` and `||`, and calls make blocks as they go. A diverging expression leaves the rest of its block unreachable, and unreachable blocks are removed.

- **Operands.** Reading a place copies it if its type is `Copy` and moves out of it otherwise. A `&mut` place passed to a call, or used as a receiver, is reborrowed (`&mut _1.*`) rather than moved, as Rust does where a `&mut` is expected.
- **What HIR desugared** is lowered as AIR checked it: `for` calls `into_iter` and `next`, `?` calls `branch` and `from_residual`, and a range literal is a record of the lang item's type.
- **Methods.** The routine a method call resolves to, and how many times its receiver was dereferenced to find it, come from AIR, which keeps both for every method call and associated path (`TypeTable::resolved`); the receiver is passed by value, `&` or `&mut` as the method takes `self`. A method AIR doesn't resolve, as on an object or view, is looked up at runtime (`call_prop`).
- **Operators** on primitive types are rvalues; on other types they call the operator's trait method: arithmetic takes its operands by value, a comparison by reference, and a compound assignment takes `&mut` to its place.
- **Scopes and drops.** Each block and each statement is a scope. Leaving one, normally or by `break`, `continue` or `return`, drops what it declared that isn't `Copy`, newest first, then frees each local's storage. A temporary lives to the end of its statement, as in Rust. Assigning to a place that isn't `Copy` drops what was there first. Every such `drop` is written whether or not the value was moved; drop elaboration decides.
- **Patterns.** A pattern becomes candidates, one per alternative of its or-patterns, each a list of tests on places (a discriminant, a `bool`, an equality, a range) and a list of bindings, made only once every test passed, so a failed arm moves nothing. A `match` tries its arms in order. In a guard, a binding reads the matched place through a reference unless it is `Copy`; the arm binds for real once the guard holds, and if it doesn't, the next alternative is tried. Patterns look through references, as AIR types them: a binding under a reference is bound by value, so one that isn't `Copy` is a move out of a borrow.
- **Closures** are bodies of their own. A `proc` closure captures what its list names, in its mode; a `fn` closure copies whatever outer variable its body reads.

*Assumed:* a call never unwinds, so no block has a cleanup path yet; `match` tests arms one after another rather than through a decision tree; and a closure owns its captures and may move out of them, as a Rust `FnOnce` may.

#### Checks

1. **Exhaustiveness** (Q37.5), while building: each `match` with Rust's usefulness algorithm (Maranget's, as rustc runs it on THIR), with integer and `char` ranges split into the ranges the patterns name. A guarded arm covers nothing. A variant whose payload has no values (`Ok` of a `Result(never, E)`) needs no arm. A `let` pattern without `else`, and a parameter's, must match every value. The report names up to three patterns of values not covered: `` this `match` doesn't cover patterns `Some(Some(false))` and `Some(None)` ``.
2. **Moves** (Q37.1, step a): a dataflow over **move paths** (a local, or a field or tuple element of one; never through a reference, pointer or index) of what may be set, may not be set, and may have been moved. Reported: a variable used after a move on some path (`` `v` is used after it was moved ``), one read where it may not be set yet, and a value that isn't `Copy` moved out from behind a reference, a pointer or an index. A variant's payload is a move path of its own, so moving part of it leaves the rest of the enum set, and what is left is dropped by switching on the variant; using the enum whole afterwards is a use after a move. Only variables the user named, and a closure's captures, are reported.
3. **Drop elaboration** (Q37.3), from the same dataflow: a value set on every path to its `drop` is dropped; one set on none isn't; one set on some paths gets a **drop flag**, a `bool` local set where the value is set and cleared where it is moved, and the `drop` runs if the flag says so. A record or tuple some of whose fields were moved out is dropped field by field.
4. **Borrows** (Q37.1, step b; Q45), after drop elaboration: the rules of [Borrow checking](./borrow_check.md), written before the code. Step 1 is built: loans and the accesses that conflict with them inside a body, two-phase borrows, drop check and `mut`. So is step 2: each body is checked against its signature, with elision, written and implied facts, variance and calls, and every fact a body assumes is proven where the routine is called or made a value; a trait `impl`'s method may assume only what its trait's method gives, an `impl` chosen anywhere has its header proven against the type it was chosen for, and a `Drop` impl's header must follow from its type (B4.6), and what a closure needs of its captures is proven where it is made (B4.8). Step 3 is built too: the gc-effect rule (B5, Q34.1, Q37.2).

#### Example

As the playground's MIR tab shows it:

```text
// fn abs(x: i64) -> i64 { if x < 0 { -x } else { x } }
fn abs(_1: i64) -> i64 {
    let _2: bool;

    bb0: {
        StorageLive(_2);
        _2 = copy _1 < 0;
        switch copy _2 [0: bb1, otherwise: bb2];
    }

    bb1: {
        StorageDead(_2);
        _0 = copy _1;
        goto -> bb3;
    }

    bb2: {
        _0 = -copy _1;
        StorageDead(_2);
        goto -> bb3;
    }

    bb3: {
        StorageDead(_1);
        return;
    }
}
```

A value moved on one path only gets a drop flag (`_4`):

```text
// proc maybe(v: Vec(i32), c: bool) { if c { let w = v; } }
    bb0: {
        _4 = true;
        switch copy _2 [0: bb1, otherwise: bb2];
    }
    ...
    bb2: {
        StorageLive(_3);
        _3 = move _1;
        _4 = false;
        ...
    bb3: {
        StorageDead(_2);
        switch copy _4 [0: bb5, otherwise: bb6];
    }
    ...
    bb6: {
        drop(_1) -> bb5;
    }
```

## Not yet designed

These are named in the features above or in [Ingredients](./ingredients.md), but nothing is written about them yet:

- **Incremental analysis for editors, deferred.** Today the language server reloads and re-analyses the whole component, `core` included, on every change, which is fine for small projects and won't scale. The plan, in two steps: first, keep `core` loaded across edits, cache each file's parse and lowering by its text so an edit re-parses one file, and wait about 100 ms after the last change before analysing, dropping analyses that went stale; then, with checking bodies, per-item queries as rust-analyzer has with Salsa, so editing a routine's body re-checks only that routine unless its signature changes. Stages 1 and 2 of types already work item by item, and body checking is to be written as per-item functions that take signatures as input, so queries can be added without a rewrite.
- Bytecode instruction set and encoding
- Tiering policy above the baseline JIT: when to move code to each Cranelift tier, on-stack replacement, and deoptimization back to the interpreter
- Feedback vector and inline caches: slot kinds, shapes / hidden classes, invalidation
- The concurrent collector's implementation: span allocator, mark loop, sweeper
- Borrow checking past step 1: designed in [Borrow checking](./borrow_check.md) ([Q45](./open_questions.md#q45-borrow-checking)). Loans inside a body, signatures, trait `impl`s' facts, closure requirements and the gc-effect rule are checked now, with the limits its notes give
- Type reflection: what is reflectable and how it is represented at runtime
- Type checking past stage 4: evaluating records, enums and strings while checking ([Q26](./open_questions.md#q26-type-checking))
- How `core::panicking::catch` and `core::panicking::panic` reach the runtime, which waits for native declarations ([Q28](./open_questions.md#q28-panics-and-cleanup))
- The channel API, and the message format between processes
- Diagnostics conventions with `oxc_diagnostics`
- The few syntax points deferred, listed at the end of [Syntax](./syntax.md): naming an outer `self`, and a many-item raw pointer
- The `raw` component's API for unmanaged memory
- The `Specialize` trait behind `e.[..]` ([Q21](./open_questions.md#q21-specialize))
- Worlds in detail, and runtime loading ([Q22](./open_questions.md#q22-components-and-worlds))
