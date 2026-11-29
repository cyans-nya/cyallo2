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

"Referenced" is decided **before running**, by following references transitively from the entry point, as Zig does. Every declaration the program could reach is type-checked, and its errors are reported before anything runs.

## Values and memory

Two questions are independent of each other:

- **Storage**: where a value lives and who frees it.
- **Typing**: whether its shape is known statically or is dynamic.

`gc` does not imply dynamic, and dynamic does not imply `gc`.

### Storage

| Form | Meaning |
| --- | --- |
| `T` | An owned value, like in Rust. The owner decides where it lives: a local on the stack (conceptually; the JIT may place it elsewhere as long as the program can't tell), a field of another value, and so on |
| `&T`, `&mut T` | A borrowed reference. *Assumed (follows Rust)* |
| `rc T` | A reference-counted pointer to a `T` |
| `gc T` | A pointer to a garbage-collected `T`. Think of it as a smart pointer whose target the collector frees |
| `weak rc T` | Does not keep the target alive. Downgrading from `rc T` is **explicit**, because it increments the weak count. Upgrading gives an `rc T`, or nothing if the target is gone. Like Rust's `Weak<T>` |
| `weak gc T` | Does not keep the target alive. Downgrading from `gc T` is **implicit**, because it can't fail and has no side effect. Upgrading is explicit and gives a `gc T`, or nothing. The collector clears it when the target dies, and updates it when the target moves |

- *Assumed (from old cyallo):* `gc <expr>` and `rc <expr>` allocate, for example `let p: gc Point = gc Point{ x: 1.0, y: 2.0 };`.
- *Assumed (follows JS references):* copying a `gc T` copies the pointer. Both copies refer to the same object.
- **Weak pointers are identity wrappers**: a `weak gc T` has the same bits as a `gc T`, and a `weak rc T` the same bits as an `rc T`. The difference is in the type, and in how the slot is treated. The collector knows every slot exactly, and trace maps and stack maps mark weak ones: the collector doesn't mark through them, gathers them while marking, and afterwards clears those whose target died. Unlike Java's `WeakReference`, no separate object or indirection is needed.

**Why `gc` is a marker of its own.** The collector is **concurrent**. It needs explicit compiler support: stack maps saying which slots hold `gc` pointers, and safepoints where a thread can be stopped. So the compiler must be able to see every `gc` pointer. A `gc` pointer cannot hide inside a type that doesn't say `gc` somewhere. A concurrent collector also needs barriers (see [Barriers](#barriers)).

`gc` is planned but may not be implemented yet. We still declare safepoints now, so a collector can be added later without reworking the IR or the execution tiers (see [Safepoints](#safepoints)).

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

The heap is shared between tasks ([Concurrency](#concurrency)), so a `gc` pointer *can* cross between tasks, and so can an `Outer`. The restriction that spreads is about storage: a value containing a plain `gc` pointer can't be stored in non-gc memory (see [`gc` pointers in non-gc memory](#gc-pointers-in-non-gc-memory)).

| Where the `gc` pointer is | Example | How the collector finds it |
| --- | --- | --- |
| Directly in a local | `let p: gc Node` | Stack map at the safepoint |
| Inside an owned value on the stack | `let pair: (gc Node, i64)` | Stack map (which slot) + the type's trace map (where inside it) |
| Inside a `gc` object | a `Tree` record with a field `left: gc Tree`, itself behind a `gc` | The collector traces the object with its trace map |
| Inside non-gc heap memory | `rc Pair` where `Pair` holds a `gc Node`; the buffer of a `Vec<gc Node>` | Not allowed as plain `gc T`. Use `pinned gc T` or `indirect gc T`, both registered roots (see [`gc` pointers in non-gc memory](#gc-pointers-in-non-gc-memory)) |
| A reference *into* a `gc` object | `let r = &p.x` where `p: gc Point` | Allowed only on the stack, as a derived pointer (see [References into `gc` objects](#references-into-gc-objects)) |
| A `weak gc T` | anywhere a `gc T` can be | Same as a `gc T` in that location, but marked weak: the collector updates it, or clears it if the target died, without keeping the target alive |
| Held by native (Rust) runtime code | a std function holding a `gc` pointer across an allocation | Handles in a V8-style `HandleScope` (see [Native runtime code](#native-runtime-code)) |

#### `gc` pointers in non-gc memory

No stack map or trace map describes non-gc heap memory (inside an `rc`, a `Vec` buffer, and so on). A plain `gc T` is not allowed there. The compiler rejects storing a type that contains a plain `gc T` into such memory. Instead there are two kinds of **registered root**. Each is registered when created and unregistered when dropped:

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

`let r = &p.x` with `p: gc Point` is a reference into the middle of a `gc` object. Such a reference is allowed, with two rules:

- **Frame-local, and not transferable.** It lives in the frame where it was created: in locals, and in values held in that frame (an `Option`, a tuple). It can't leave the frame: not stored in the heap, not returned, not handed to another task. Anywhere else, no stack map pairs it with its base, so it could no longer be updated. Lifetimes alone don't prevent this, because a lifetime limits *how long* a reference lives, not *where* it is stored. A value that contains an interior reference is frame-local too, and so is anything containing that value.
- **Not passable as an argument.** The caller can't guarantee what the callee does with it, and the callee's frame would hold it without its base. To pass the field, copy it out (`let x = p.x; f(&x)`), or pass `p` itself.
- **Derived pointer.** At each safepoint, the stack map records `r` together with its base, as (base `p`, offset of `x`). After moving `p`, the collector sets `r` to the new base plus the same offset.

In the native tiers, the simplest way to implement this is to keep the *base* in the stack map, and to recompute the interior address from it after each safepoint rather than keeping it live across one. Cranelift's stack-map API, as documented, takes plain values and has no notion of a derived pointer.

#### Native runtime code

Rust code in the runtime and std has no stack maps, because rustc doesn't produce them. So native code can't hold a raw `gc` pointer across anything that may collect. It uses handles in a **V8-style `HandleScope`**:

- Opening a scope marks the top of a per-carrier handle stack. Each handle created inside the scope is a slot on that stack: a root the collector scans and updates when objects move.
- Closing the scope pops all of its handles at once. To return a handle out of a scope, escape it explicitly; V8's `EscapableHandleScope` copies it into the parent scope.
- Native code reaches an object through its handle, at the cost of one extra load, and never keeps a raw pointer across a possible collection.
- In Rust, a scoped handle is a **`Local<'s, T>`**, which borrows the lifetime of its `HandleScope`, as in `rusty_v8`, V8's Rust binding. The compiler rejects using a local handle after its scope has closed. To keep an object beyond the scope, native code uses an `Indirect<T>` (or a `Pinned<T>` when it needs a stable address).

Using a handle after its scope has closed is caught by the compiler; other misuse is caught at runtime (debug checks). Nova's handles were considered and set aside. Their lifetimes are tied to every point where a collection can happen, which needs `bind` / `unbind` boilerplate, and the author says the cleaner variant isn't sound yet. `Local<'s, T>` ties its lifetime only to the scope.

Because native code holds only handles, a thread running native code doesn't have to stop for the collector. It checks for a pending safepoint when it returns to Cyallo code (see [Safepoints](#safepoints)). HotSpot treats threads in JNI code the same way.

Cranelift note: `declare_value_needs_stack_map` covers SSA values. An owned struct that Cranelift keeps in memory, in an explicit stack slot, is not an SSA value. It needs our own frame metadata, or its `gc` fields must be kept as separate SSA values.

### Static and dynamic types

`dynamic { .. }`, `object { .. }` and traits are explicit types. Each one says that a value's shape may only be known at runtime. Operations on such a value are checked at runtime, and the JIT tiers optimize them with feedback vectors and inline caches (see [Bytecode](#bytecode)).

| Type | What it is | Member access |
| --- | --- | --- |
| A trait used as a type | A **nominal view**: any value whose type implements the trait | Method slot known statically; the target comes from the vtable |
| `dynamic { .. }` | A **structural view** (an interface) of any value | Lookup through the value's type descriptor or shape, with inline caches |
| `object { .. }` | An **extensible record**: fixed declared fields, plus properties added at runtime | Declared fields like a record's; added properties through its shape, with inline caches |

All three are **unsized**, so each always sits behind a pointer:

- **Traits and `dynamic`** are views of some other value, through a fat pointer: a data pointer plus a vtable, or plus the value's type descriptor.
- **An `object`'s size isn't known statically**, because properties can be added on any branch. **Only `gc` can own an object** for now (`gc object { .. }`), and it can be borrowed as `&object` / `&mut object`. There is no `rc object` yet: `rc` memory can't hold plain `gc` pointers, but a property of any type can be added at runtime, and objects tend to form cycles. It can be added later if a real need appears.

#### `object`: declared fields are fixed

The fields listed in an object's type are its **declared fields**, as in `object { name: string }`. They work like Python's `__slots__`: their existence and type are part of the type, and they can never be deleted or retyped. Properties added at runtime are not declared. They can be deleted and retyped.

```rust
let o: gc object { name: string } = gc .{ name: "Ada" };
o.score = 10;            // adds a property
delete o.score;          // ok: score was added, not declared
delete o.name;           // ❌ compile error: name is a declared field
```

A delete or retype that comes through a less specific type, such as a `dynamic` view or a `gc object {}` alias, can't be rejected at compile time. It **fails at runtime** instead. The object's shape marks each declared slot as fixed, set once when the object is created. (Unlike Python's `__slots__` without `__dict__`, a Cyallo object can still gain new properties.)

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
   ·                     ╰── `gc object {}` does not declare `a`, so `a` can be deleted or retyped
   ╰────
  help: mark it optional: `a?: i32`, and handle the `Option` when you read it
  note: only record fields and an object's declared fields are guaranteed to exist
```

#### Conversions

A conversion that can't fail is implicit. One that needs a runtime check is written with `as?` and gives an `Option`. This is the same rule as for `gc` → `weak gc`, and as Kotlin's upcasts and `as?`.

| Conversion | Checked | Written |
| --- | --- | --- |
| To a view whose fields all have `?` | Never fails | Implicit |
| To a view with a field without `?`, when the source's static type guarantees it (a record field, a declared object field) | At compile time | Implicit |
| The same, when the static type can't show it, for example from `gc object {}` | At runtime, using the fixed flag in the shape. That is sound because fixed flags never change | `o as? gc dynamic { name: string }` |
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

Any view may delete the fields it can name: a closed view its listed `?` fields, and an open view any field it doesn't list without `?`. Those fields may be missing anyway, so a delete breaks nothing the view promised. A field listed without `?` is guaranteed, so deleting it through a view is a compile error.

**So no field access through a view fails silently.** A guaranteed field can't fail, and a `?` field returns an `Option`. The inline cache keeps both fast. For a `?` field, a cache hit (same shape as last time) also means "present, with this type". Only a changed shape takes the slow path and looks the field up again.

- **Views of records need no guard at all.** A record's descriptor never changes, so once the JIT knows a view points at a record, it can drop the check.
- **Shapes can change in any direction** for added properties, including removal. When a shape changes, the inline caches that saw it miss and update. They don't become wrong.
- **Tasks run in parallel**, so one task may change an object's shape while another reads through a view. Changing the shape must be atomic (for example, swap in the new shape pointer only after its slots are ready), so a reader sees either the old shape or the new one, never a half-built one.

**Every type has a descriptor** that can answer "where is field `name`, what type is it, and is it fixed?". A `dynamic` view of a record finds a field through the record's descriptor, and the inline cache remembers the answer for each descriptor. Type reflection needs the same information, so one mechanism serves both.

**A fat `gc` pointer** (for example a `gc dynamic { .. }`) is a `gc` pointer in its data half only. Stack maps and trace maps must record the data half and skip the descriptor or vtable half.

**Traits as types** work like Rust's `dyn Trait`. The JIT may still call the implementation directly when only one type is possible. It can know this statically, when only one type implements the trait, or from feedback, when a call site has only ever seen one type. In the feedback case the direct call is guarded by a check, with deoptimization if another type shows up. The JVM does the static version with class hierarchy analysis, and deoptimizes when a new implementation is loaded.

**Literals are Zig-style.** `.{ .. }` takes its type from context, and `Type{ .. }` names it. Neither clashes with a block.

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

## Functions and procedures

Cyallo has two kinds of routine. **`proc` is the general function** of most languages, like `fn` in Rust or Go's `func`: it may do anything. **`fn` is a pure function**, as in functional languages. Both can return a value.

```rust
fn area(w: u32, h: u32) -> Option<u32> { w.checked_mul(h) }   // pure
proc main() { std::io::print(area(3, 4)); }                   // may do anything
```

### What a `fn` may not do

A `fn`'s result depends only on its arguments, so the same call always gives the same answer. A `fn` may not:

- **read through `gc`, `rc`, `dynamic` or `object`.** Any of these can be changed through another pointer, so reading them wouldn't give the same answer every time;
- **allocate `gc` values.** A new object's identity can be observed, for example with `weak` pointers. Owned allocation (`Vec`, `String`) is allowed: running out of memory is the boundary's problem (below);
- **take `&mut` parameters.** It may change only its own locals;
- **call a `proc`.** A `proc` may call a `fn`.

**A `fn` may panic.** Integer overflow panics, inside a `fn` as everywhere else, and a panic can be caught. A panic doesn't break purity: the same arguments panic the same way every time. Checked forms that return an `Option` or a `Result` (`checked_add`, `get`) are there for code that wants to handle the failure itself. How a panic is caught is not designed yet.

**Running out isn't a `fn`'s concern.** Proving that a function stops is impossible in general, so a `fn` may in principle run forever, and any code can run out of memory. Neither is visible inside a `fn`. Running out stops the whole computation at its boundary, and the code at that boundary decides what happens next: the [resource group](#resource-groups) at runtime, or the type checker during checking. Haskell treats these the same way: pure code can't catch `HeapOverflow` or `StackOverflow`, only `IO` code can.

**Whether a routine is a `fn` or a `proc` is part of its type** (*probably*; see [Q17](./open_questions.md#q17-fn-and-proc-details)). A `fn` can be used wherever a `proc` is expected, but not the other way round. A trait method declares which one it is, and every implementation must keep to it. A `dynamic` field holding a routine needs no special rule inside a `fn`, because a `fn` can't read through `dynamic` at all.

### Types built by functions

Because a `fn` is pure, it can build types, as Zig does. A parameter that must be known during checking is marked **`const`**, as Rust marks const generic parameters (`struct Buf<const N: usize>`). It's the same idea as a `const` item, which is also evaluated before the program runs. Zig's word, `comptime`, doesn't fit, because Cyallo has no compile step:

```rust
fn List(const T: type) -> type {
    record { len: usize, items: [T; 16] }
}
const IntList = List(i32);                // evaluated once, during checking
```

`List(i32)` must give the same type every time, or two values of type `List(i32)` wouldn't match. Purity is what guarantees it: the checker runs each call once and caches the result by its arguments. These calls run while AIR is checked, before the program starts, and only for declarations that are reachable ([When errors are reported](#when-errors-are-reported)).

**Running code during checking uses fuel, counted as Zig counts it**: each function call and each loop iteration costs one. Zig counts backward branches, with a default quota of 1,000 that code can raise with `@setEvalBranchQuota`. A call that runs out is a type error at the call site. The default, whether code can raise it, and any memory limit are open ([Q17](./open_questions.md#q17-fn-and-proc-details)).

**A type alias is a `const` item**, as in Zig: `const Meters = f64;`. There is no Rust-style `type Meters = f64;`, so `type` isn't a keyword. `type`, the type of types in `const T: type`, is a built-in type name like `i32`, as in Zig.

Purity also helps the JIT: two identical calls can be merged, a call whose result is unused can be dropped, a call can move out of a loop, a `fn` can be inlined without keeping a frame, and a call with constant arguments can be computed during compilation.

**Changes from old cyallo.** Few: old `fn` was also pure, and could also panic and allocate. Old `proc` is the same as now.

## Traits and generics

Generics have one mechanism, `const` parameters ([Types built by functions](#types-built-by-functions)). This section says how they are bounded, inferred and checked, and how traits and `impl`s work with them. The syntax is in [Syntax](./syntax.md#generics).

### Checking

**A generic body is checked once, against its bounds**, as in Rust, not once per instantiation as in Zig. Inside the body, a `T` can only be used as its bounds allow. The reason is components: when one component calls a generic routine another exports, a type error must be reported in the component that wrote the body, not in a caller who never saw it. Zig can check each instantiation because it has no component boundary.

A type-building `fn` is checked once like any other `fn`. Its calls are cached by their arguments ([Types built by functions](#types-built-by-functions)), so `const` arguments must be comparable and hashable.

### Bounds and inferred parameters

**A bound is written where the parameter's type goes**: `const T: Ord` is a type that implements `Ord`, and `const T: Eq + Hash` one that implements both. `type` is the bound with no requirements, so `const T: type` keeps its meaning. A bare trait name can't mean anything else there, because a value whose type is a trait is written `dyn Ord`. No `where` clause is needed.

**Inferred parameters go in brackets** after the routine's name; explicit ones stay in the parentheses. Brackets are shorthand for "inferred `const` parameter", so there is still one mechanism:

```rust
fn max[T: Ord](a: T, b: T) -> T { if a > b { a } else { b } }
max(1, 2);                      // T inferred as i32
max::[i64](1, 2);               // T given explicitly
x.parse::[i32]();               // on a method
impl[T: Display] Display for List(T) { .. }
```

**Explicit instantiation is `::[..]`.** `::` already means "resolved statically" (in old cyallo, `::` resolves at link time and `.` is a value or runtime lookup), and instantiation is static. A plain `e[..]` is always indexing, whatever `e` is, so a callable or indexable value never makes `e[..]` ambiguous.

**`e.[..]` is dynamic specialization**, through a `Specialize` trait, as `e[..]` is indexing through an indexing trait. It is the runtime counterpart of `::[..]`, for values whose specialization is only known at runtime. Its signature and details are open ([Q21](./open_questions.md#q21-specialize)).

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

**A record is nominal when it is named**: a record that is the value of a `const` item, or the result of a type-building `fn`, is a new type. Its identity is the instance that declared it, the declaration, and the `const` arguments of the call that built it, so `List(i32)` is the same type every time. **A record written inline**, for example in a signature (`fn f(p: record { x: f64 })`), **is structural**: field names and field types. A nominal record converts to a structural one with the same fields.

This keeps old cyallo's useful split: plain data crosses isolated instances as a structural record, while a named record stays with the instance that declared it and can keep its invariants.

**`impl`s go on nominal types only.** A structural record belongs to no component, so under the orphan rule below no component could own an `impl` for it, and `impl Trait for record { .. }` is rejected.

### `impl`s and coherence

**Rust's orphan rule, applied per component:** an `impl` must be in the component that declares the trait or the one that declares the type. Otherwise two components could each implement a foreign trait for a foreign type, and loading both would conflict.

- **Default method bodies** in traits are allowed, as in Rust.
- **Calling through `dyn`** follows Rust's rules: a method with `const` parameters, or one that returns `Self`, isn't in the vtable. A trait method declares whether it is a `fn` or a `proc` ([Functions and procedures](#functions-and-procedures)).
- **Supertraits** (`Ord` requires `Eq`) are wanted, but their syntax is open ([Syntax](./syntax.md#still-open)).
- *Suggestion, not decided:* **`dynamic { .. }` names no traits.** It is structural and traits are nominal. Several traits together are `dyn A + B`, and whether a `dynamic` value implements a trait is checked at runtime with `as? dyn Logger`, which the value's type descriptor can answer.

### How generic code runs

**Each instantiation gets its own code** (monomorphization): its own AIR, MIR and bytecode. Trace maps already belong to each instantiation ([Finding every `gc` pointer](#finding-every-gc-pointer)), and AIR runs only for reachable declarations, so the extra code stays small. **Later, possibly:** Swift-style witness tables (size, alignment, copy, trace map, methods) passed at runtime, so one body serves every instantiation, with the JIT specializing hot ones.

**Changes from old cyallo.** Old cyallo wrote generics Rust's way (`Result<T, E>`, `view<T>`); now they are `const` parameters, `[T: Ord]` and `::[..]`. Old anonymous records were structural even when bound to a name; now a named record is nominal.

## Components and `core`

A **component** is one module tree, found from an entry file by following explicit `mod` declarations ([Finding the files](#pipeline-overview)). It is the unit that is loaded, isolated and limited: a [resource group](#resource-groups) is typically a loaded component and every task it starts. Old cyallo made the file tree the module tree, found by probing for files; Cyallo keeps explicit `mod`.

### `core`, `std` and `unsafe`

- **`core` is given to every component**, as Rust's `core` is. It is what old cyallo called the pure std modules: option, result, string, char, num, array, collections, cell, any, object, reflect, generator, gc, rc, mem, channel, and so on. A pure module affects only values passed to it or created by it, so it grants no authority.
- **`std` holds the authority:** fs, net, io, time, random, task, runtime and module. A component gets these only through what its host binds or its world imports. A module that would mix pure and authority-bearing operations is split between the two.
- **Unmanaged memory and other unchecked operations are a dedicated `unsafe` component**, given only to the init guest (the root component that `cyallo run` or an embedder starts). It replaces old cyallo's `mem::manual`. The init guest can pass it on, but a component never has it unless it was handed over. `unsafe { .. }` blocks ([Syntax](./syntax.md#modules-and-items)) still mark where it is called.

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
- **A component names its world with an attribute**: `#![world(host_sdk::Extension)]` at the top of its entry file. *Assumed:* an inner attribute (Rust's `#![..]`), since it applies to the whole module tree rather than to one item.
- The rest of old cyallo's world design is the starting point but isn't reviewed yet: SDK packages, generated `W::Env` and `W::Exports`, opaque types, versioning and the load handshake ([Q22](./open_questions.md#q22-components-and-worlds)).

### Loading

Loading a component at runtime is needed, but not immediately. The place it goes is old cyallo's last revision: `std::module::load(loader.entry("lib.ya"), bindings)`, where a loader supplies the files and the bindings are the only names the child gets beyond `core` and its own files. A child can only receive bindings its parent holds, so authority only shrinks. See [Q22](./open_questions.md#q22-components-and-worlds).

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

### Blocking native code

A task blocked inside native code would hold its carrier and stop the other tasks on it. Two mechanisms prevent that:

- **Async-aware native APIs, where the OS supports them**: network I/O, timers, and file I/O through io_uring where available. The operation registers with an event loop (epoll, kqueue, io_uring) and parks the task, and the carrier moves on to other tasks. This is how Go's network poller and Tokio work. It costs no extra thread.
- **Hand-off for everything else**, as Go does for system calls and cgo. The thread making the call keeps its task, but gives its *scheduling slot* (the right to run tasks) to another OS thread, which runs the other tasks. When the call returns, the thread tries to get a slot back. The task stays put because native code runs on the carrier's own stack, and a thread in native code already counts as at a safepoint.
  - **Native functions declare whether they may block.** A call to one that may block hands off immediately.
  - **A monitor thread hands off any other native call that runs too long.**
  - **Foreign functions with no declaration count as possibly blocking.**

### Native code and task stacks

Native code runs on the carrier's own stack. Two facts shape the rules: while native code runs, the task's stack may still move (if a callback into Cyallo grows it), and the task can't be suspended (its native frame is on the carrier's stack).

**Rust runtime code refers into a task's stack by handle and offset**, never by raw address. A `StackRef<T>` holds a handle to the task, plus the value's offset measured from the **top** (high end) of the task's stack. Stacks grow downward, and copying to a bigger block adds space at the low end, so frames keep their distance from the top and the offset stays valid after a move. Go copies stacks the same way.

- Resolving a `StackRef` (current stack top − offset) gives a short-lived `&T`. That reference borrows a scope token, and calling back into Cyallo borrows the token mutably, so the compiler rejects keeping a resolved reference across a callback. It is the same idea as `Local<'s, T>`.
- The cost: one subtraction per resolve, and re-resolving after each callback.

**Foreign (C) code gets raw pointers only to memory that never moves**:

- **Unmanaged memory** from the [`unsafe` component](#core-std-and-unsafe), which is allocated and freed explicitly; or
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

**Isolation inside a process has limits.** It is only as strong as the interpreter and the JIT tiers, so untrusted code must never get the [`unsafe` component](#core-std-and-unsafe) or foreign functions. It also doesn't stop side channels: Spectre-style attacks let hostile JIT code read other memory in the same process, which is why V8 isolates hostile sites in separate processes. So code that is *untrusted but not hostile* can share a process, and *hostile* code needs a process of its own.

**So tasks and processes talk through channels**, with the same channel working within a process and across processes. What a message may carry is not decided. *Suggestion, not decided:*

- **between tasks in the same group:** owned values are moved, as with Rust's `Send`;
- **across an isolation boundary**, between groups or processes: data is copied, and no `gc` pointer crosses. A capability crosses as a handle, and the receiver calls it through the channel;
- **references:** Erlang (separate heaps, messages copied), JavaScript's `postMessage` (structured cloning), Cap'n Proto RPC (capabilities across processes).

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

The first collector is **non-moving**: concurrent mark-sweep, as Go does. Because the rules are already enforced, adding moving later won't break any code, and the first collector is the simplest one that is correct. How Go, V8 and the JVM do it, and why this plan follows mostly Go, is in [the collector comparison](./gc_comparison.md).

- **Spans per resource group.** Each [resource group](#resource-groups) allocates from its own spans, so its live bytes are known after each marking cycle.
- **Heap layout: Go-style spans.** Size-segregated, aligned spans, with mark bits kept per span ("seen" and "scanned" for each object). Green Tea-style marking (scanning a whole span at a time, Go 1.26) can then be added later as a change to the mark loop alone.
- **Moving, later: evacuate fragmented spans during a pause**, as V8 does for its old generation. Objects move only while tasks are stopped, so no read barrier is needed. Moving objects while tasks run (ZGC, Shenandoah) would need load barriers in every tier, and is not planned.
- **Generational, later:** a copying young generation, with old-to-young pointers kept in per-span remembered sets (V8) or a card table (G1). Either fits behind the `gc` store operation below.

#### Barriers

While marking, the collector colours objects *white* (not reached yet), *grey* (reached, fields not yet scanned) and *black* (reached and scanned). If a task stores a pointer to a white object into a black one, and removes the only other path to it, the collector would free a live object. A **write barrier** at each pointer store tells the collector about it. Stores into stack slots get none, because stacks are scanned instead.

**Go's hybrid write barrier** records both the old value being overwritten and the new value being stored. Go introduced it in 1.8, so that stacks could be scanned one at a time while other goroutines keep running, with no final stop-the-world rescan of every stack. That is Cyallo's situation too, with many M:N task stacks. A Dijkstra barrier (V8) needs that final rescan. Snapshot-at-the-beginning (G1, Shenandoah) needs every stack captured at the moment marking starts.

- **Only active while marking.** Otherwise a barrier is a single check of a flag, which lives next to the carrier's poll word. Objects allocated during marking are born black.
- **Placement in MIR, mechanism per tier**, as for safepoints. MIR has a distinct **`gc` store** operation, inserted where AIR's types show a `gc` pointer is being stored into the gc heap. It also has a distinct **`gc` load** operation, which does nothing today; it is where a read barrier would go if one is ever needed, so MIR won't have to change.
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
- **Feedback vector**: each function has one. A bytecode instruction that benefits from runtime feedback carries a slot index into it. Examples are a property access on a dynamic value, a call, and arithmetic on dynamic operands. The interpreter and the baseline JIT record what they see in those slots, and the Cranelift tiers read them to specialize. Inline cache state lives here too.
- **Plain three-operand instructions** (`r3 = add r1, r2`), with no accumulator, as in JSC's LLInt.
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

When code moves from one tier to the next (thresholds, on-stack replacement, deoptimization) is not designed yet.

### Safepoints

A safepoint is a place where a running thread can stop for the collector, with a stack map saying which of its slots hold `gc` pointers. Because task stacks move ([Task stacks move](#task-stacks-move)), the same maps also record every other reference.

| Tier | How it gets stack maps |
| --- | --- |
| Interpreter | Ours: it knows which registers hold `gc` pointers and other references at each safepoint |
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

*Native code is already at a safepoint.* It holds only `HandleScope` handles, so the collector never needs to stop it. On returning to Cyallo code, it checks for a pending safepoint and waits if one is in progress.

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
- **Strings end on the line they start on.** A text or byte string, and a char, that reaches a line break (`\n` or `\r`) before its closing quote is an unterminated literal, so a missing quote only spoils its own line. That keeps error recovery local, which matters for editors, where a quote is often half typed. A text string continues on the next line only with a backslash right before the line break. Raw strings may span lines, since only their closing quote and hashes end them. A separate multi-line literal (Zig-style `\\` lines) may be added later.
- Techniques borrowed from pierre's highlighter, and the reasoning behind these choices, are in the [lexer reference](./lexer_reference.md).

#### To AST

- Use spans to refer to source code. Don't allocate new strings.
- **Identifiers are interned.** Each distinct name is stored once and given a small integer symbol, so comparing two names is one integer comparison. Tokens and AST nodes still keep spans for diagnostics. Files are processed in parallel, so the interner must be safe to share between threads (for example sharded, or lock-free).
- Nodes are arena-allocated and refer to each other by index, for example a typed index such as `ExprId(u32)` rather than a bare `usize`.
- **The parser is written by hand**: recursive descent for items and statements, and Pratt parsing (precedence climbing) for expressions, as rustc, rust-analyzer and Zig do. It follows [Syntax](./syntax.md).
- **It builds a typed AST**, not a lossless syntax tree. The lexer keeps whitespace and comments as tokens, so a lossless tree for editors or a formatter can be added later without changing the lexer.
- **It recovers from errors.** Syntax errors are reported for every file up front, and the language server needs a tree for broken code. On an error the parser records a typed diagnostic, skips to a safe token (`;`, `}`, or the start of the next item), and leaves an `Error` node in the tree.
- **It is built in three steps**, each reviewed on its own: expressions, types and patterns; then statements and blocks; then items (`const`, `fn` and `proc`, `impl`, `mod`, `use`, attributes).
- **Tests compare a printed tree with expected text**, and `proptest` checks that on any input the parser never panics and always finishes.

### HIR

High-level IR

*per file* · *parallelizable*

Desugaring: high-level syntax sugar is lowered into its underlying form.

Because HIR is built per file, desugaring cannot depend on name resolution or on other files. Generated code therefore refers to core items as **lang items**: fixed items the compiler knows directly, not identifiers to be looked up. A user's own `IntoIterator` or `Range` can't change what a `for` loop or range literal means.

Below, a lang item is written `<lang Range>`. Tools that display HIR (pretty printers, diagnostics) may show it simply as `Range`, but it is never resolved by name.

**Rules for every desugaring**

- `<_n>` stands for a compiler-generated binding. It is hygienic: user code cannot name it or collide with it.
- Every generated node keeps the span of the source construct it came from, plus a marker of which desugaring produced it (for example `Desugaring::ForLoop`). Diagnostics then point at, and talk about, the code the user actually wrote.
- Names of lang items below follow Rust's until Cyallo's `core` is designed. Each is bound by a `#[lang = ".."]` attribute on its item in `core` ([Components and `core`](#core-std-and-unsafe)).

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

`if let` itself is **not** desugared: it stays an `if` whose condition is a `let`, as in rustc's HIR. That form also covers `let` chains (`if let A = a && let B = b`).

#### Range literals

| Literal | Desugars to |
| --- | --- |
| `a..b` | `<lang Range> { start: a, end: b }` |
| `a..=b` | `<lang RangeInclusive> { start: a, last: b }` |
| `a..` | `<lang RangeFrom> { start: a }` |
| `..b` | `<lang RangeTo> { end: b }` |
| `..=b` | `<lang RangeToInclusive> { last: b }` |
| `..` | `<lang RangeFull>` |

The set and the field names follow Rust's new `core::range` types, which use `last` for an inclusive end.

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

### Analyzed IR

or **AIR**

HIR together with type information. AIR keeps HIR's tree shape. Building the control-flow graph (MIR) comes after it, because MIR's decisions need types: whether an operand is `copy` or `move`, and whether `.foo` is a fixed-offset field or a dynamic property lookup.

AIR is built before running, for every declaration reachable from the entry point. This is where type errors are found.

**What is built so far** (`crates/cyallo-air`), everything before type checking:

1. **Loading.** A component's module tree is read through a loader (in memory, or a directory), following `mod` items from the entry file, one level of the tree at a time. The files of one level are lexed, parsed and lowered to HIR in parallel, one thread per core, and then added in declaration order, so ids don't depend on timing. All files share one interner. `core` is embedded and loaded first, and bound under the name `core`.
2. **Module scopes.** *Assumed (follows from S3):* one namespace per module, since every named type is a `const` item. `use` items are resolved together, repeating until no more resolve, so their order doesn't matter. An explicit item or import shadows a glob import. A path starts at `crate`, `self`, `super`, `Self`, a name in the module, another component bound by name (`core`), or a built-in type.
3. **Names in items.** *Assumed (follows Rust):* a `let` binding is visible after its statement, a match arm's bindings in its guard and body, an `if let`'s bindings in its `then` block. A bare name in a pattern that names a `const` is a path pattern. Generic and `const` parameters are locals. `Shape::Rect` resolves to the variant when `Shape` is a `const` item whose value is an `enum`. A path that goes on into something only types can show (`T::Item`, `Self::Some`, `i64::MIN`) is kept for type checking. Method and field names, and labels, are not resolved.
4. **Lang items.** Items in `core` marked `#[lang = "Name"]` are bound to the lang items HIR generates. *Assumed:* a lang item that is a member (`Iterator::next`, `Option`'s `Some`) is found by name inside the marked item, since variants and trait members can't carry attributes.
5. **Reachability.** The declarations referenced from `proc main()`, transitively, including lang items that desugared code names. An `impl` is reached when the item its self type names is reached (and its trait, for a trait `impl`); until types resolve method calls, all of its methods are kept.
6. **Jumps.** Each `break` and `continue` is matched to the loop or labeled block it leaves, with Rust's rules checked (see [Q24](./open_questions.md#q24-provisional-choices-in-the-front-end)). Loops are recognised in HIR's desugared form by their markers.

The built-in types are, *assumed*, Rust's primitive types plus `string` and `type`. Visibility is not checked yet, and the inside of `world { .. }` is not resolved. The open points are in [Q23](./open_questions.md#q23-core-and-name-resolution).

### MIR

Mid-level IR, built from AIR. *Adapted from Rust's MIR* ([rustc dev guide](https://rustc-dev-guide.rust-lang.org/mir/index.html)).

- A control-flow graph.
- No nested expressions: every intermediate result lands in a local.
- Decides storage lifetime for locals (see `StorageLive` / `StorageDead` below).

*The text representation below is for humans to read. Its exact syntax is not fixed.*

#### Vocabulary

- **Basic blocks**: the units of the control-flow graph. Each one consists of:
  - **statements**: actions with exactly one successor.
  - **a branch** (Rust calls it a *terminator*): an action that may have several successors. Exactly one, always at the end of the block.
- **Locals**: memory locations allocated on the "stack" (conceptually, at least), such as function arguments, local variables, and temporaries. They are identified by an index written with a leading underscore, like `_1`.
- **Places**: expressions that identify a location in memory, like `_1` or `_1.foo`. In Rust, `.foo` is always a field at a fixed offset. In Cyallo that holds only for statically typed values, whether owned, borrowed, `rc` or `gc`.

  If `_1` is an `object { .. }` or a `dynamic` value, `.foo` is not a place. It is an explicit operation that looks the property up at runtime and records feedback for the inline cache, for example `_2 = get_prop(copy _1, "foo", feedback: #3)`. A place is a pure address calculation that a backend can fold into a single load. A dynamic lookup can miss, fail, or update its cache, and it needs a feedback slot index that a place has nowhere to keep.
- **Rvalues**: expressions that produce a value. The "R" means they appear on the right-hand side of an assignment.
- **Operands**: the arguments to an rvalue. Each is either a constant (like `22`) or a place (like `_1`).

#### Local numbering

*Assumed (follows Rust).*

| Local | Holds |
| --- | --- |
| `_0` | the return value |
| `_1` … `_argc` | the function's arguments, in order |
| `_argc+1` … `_N` | user variables, then temporaries |

#### Statements

*Draft starting set.*

```text
<Place> = <Rvalue>        assignment
StorageLive(<Local>)      the local's slot comes into use
StorageDead(<Local>)      the local's slot is free; reading it again is a bug
```

`StorageLive` / `StorageDead` let the backends reuse stack slots. They also give the GC exact liveness for its stack maps. Poll sites need no statement of their own. They follow from the control-flow graph: every back edge (a jump to a loop header) and every `return` is a required poll site (see [Safepoints](#safepoints)). In bytecode, the same sites are backward jumps and return instructions.

```text
<Rvalue>  = <Operand>
          | & (mut)? <Place>
          | <Operand> + <Operand>
          | <Operand> - <Operand>
          | ...                       (TODO: remaining binary ops, unary ops, casts, aggregates)

<Operand> = <Constant>
          | copy <Place>
          | move <Place>              (for a `gc T`, both copy the pointer)
```

#### Branches

*Draft starting set.*

```text
goto -> bbN
switch <Operand> [<value>: bbA, ..., otherwise: bbZ]
call <Operand>(<Operand>, ...) -> <Place>, return: bbN
return
unreachable
```

#### Example

Illustrative only:

```text
// fn abs(x: i64) -> i64 { if x < 0 { -x } else { x } }
fn abs(_1: i64) -> i64 {
    bb0: {
        StorageLive(_2);
        _2 = copy _1 < 0;
        switch move _2 [true: bb1, otherwise: bb2];
    }
    bb1: {
        StorageDead(_2);
        _0 = -copy _1;
        goto -> bb3;
    }
    bb2: {
        StorageDead(_2);
        _0 = copy _1;
        goto -> bb3;
    }
    bb3: {
        return;
    }
}
```

## Not yet designed

These are named in the features above or in [Ingredients](./ingredients.md), but nothing is written about them yet:

- Bytecode instruction set and encoding
- Tiering policy: when to move code from the interpreter to each JIT tier, on-stack replacement, and deoptimization back to the interpreter
- Feedback vector and inline caches: slot kinds, shapes / hidden classes, invalidation
- The concurrent collector's implementation: span allocator, mark loop, sweeper
- Borrow rules for `&` / `&mut`. The rules above about *where* a reference may be stored (frame-local interior references, stack references kept in their own stack) are checked in AIR. Whether Rust-like aliasing and lifetime rules exist as well is not decided
- Type reflection: what is reflectable and how it is represented at runtime
- Name resolution: the prelude, what a private item is visible to, and how the variants of a type built by a `fn` are named ([Q23](./open_questions.md#q23-core-and-name-resolution))
- Type checking (AIR's second half)
- Error handling: `Result`, which types implement the `Try` lang items behind `?`, and how panics are caught. Panics are catchable, including a panic that starts in a `fn`
- The channel API, and the message format between processes
- Diagnostics conventions with `oxc_diagnostics`
- The few syntax points still open, listed at the end of [Syntax](./syntax.md): supertraits, lifetimes and nested comments
- The `unsafe` component's API for unmanaged memory
- The `Specialize` trait behind `e.[..]` ([Q21](./open_questions.md#q21-specialize))
- Worlds in detail, and runtime loading ([Q22](./open_questions.md#q22-components-and-worlds))
