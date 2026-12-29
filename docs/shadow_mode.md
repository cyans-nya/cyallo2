# Shadow mode

A way to test the borrow checker from what programs *do*. The interpreter runs the bytecode with a second state beside the first: for every register and every byte of memory, whether it holds a value, was moved out of, or is dead, and for every reference, which borrow it is. A program the checker accepts must never use a value after it moved, a reference after its storage ended or after another access took its place, or write through a shared reference. If an accepted program does, the checker is unsound, and the interpreter stops with `Trap::Unsound` saying which.

The oracle never reads the checker's regions, loans or errors. It works out the violations from what executes, as Miri does for Rust. So a bug in the checker and a bug in the oracle can't hide each other, and a disagreement is worth a look in either.

- [Running it](#running-it)
- [The instructions](#the-instructions)
- [The state and its rules](#the-state-and-its-rules)
- [Testing the checker with it](#testing-the-checker-with-it)
- [The fuzzer](#the-fuzzer)
- [Limits](#limits)

## Running it

- `cyallo_run::run` with `Limits { shadow: true, .. }` lowers `main` for shadow mode and runs it on the shadow interpreter. A program MIR rejects is not run, as in any mode.
- `cyallo_run::run_rejected` is the same, but runs a program even if MIR's borrow and move checks rejected it. This is how the checker is tested by the programs it should have stopped, and the only way to run one. An error before MIR (a parse or type error) still stops it.
- Below that, `cyallo_bytecode::lower::lower_shadow` and `cyallo_interp::Vm::with_shadow`. A module lowered for shadow mode runs the same on the plain interpreter, where the `shadow.*` instructions do nothing.

A violation is `Trap::Unsound(why)`, and `Vm::trap_location` says which instruction raised it, as for any trap. It is a trap for one run, not an error in the program's own terms: a program doing it has no defined behaviour.

Shadow mode is slow, a few times the plain interpreter at least, and meant for tests.

## The instructions

Seven instructions, emitted only by shadow lowering. Each says what the instructions around it don't:

| Instruction | Meaning |
| --- | --- |
| `shadow.borrow ptr, size, mode` | Register `ptr` now holds a new reference to the `size` bytes it points to. `mode` is shared, mutable or two-phase. |
| `shadow.borrow.n ptr, len, stride, mode` | The same for a slice: `len` items of `stride` bytes; `len` is a register. |
| `shadow.move ptr, offset, size` | The `size` bytes at `ptr + offset` were moved out of. |
| `shadow.move.reg first, count` | The `count` registers from `first` were moved out of. |
| `shadow.dead ptr, offset, size` | The storage of the bytes ended. |
| `shadow.dead.reg first, count` | The storage of the registers ended. |
| `shadow.tag reg` | The register holds a copy of part of an enum's payload, read only to tell which variant the value is. |

Lowering emits them from MIR, where the facts are:

- `shadow.borrow` after each `Rvalue::Ref`, in the mode it has (`two_phase` is B2.6's);
- a move after each `Operand::Move` that was read, and after a `Drop` terminator that ran glue; for a call's arguments before `br.call`, which is when the callee takes them; and not for a place the statement's destination overlaps, which holds a new value after it;
- `shadow.dead` at each `StorageDead`;
- `shadow.tag` where a `Rvalue::Discriminant` reads an enum without a tag of its own ([Q61](./open_questions.md#q61-ranged-integers)). MIR asks which variant a value is after its payload was moved out of, to know what is left to drop, and that is no use of the payload: the copy is live again, while the payload stays moved.

Shadow lowering also turns off what would hide a value from them: inlining (`try_inline`), virtual references (`promotable`) and the peephole (`asm.optimize`), and a block of nothing but storage markers is no longer skipped, since `StorageDead` is an instruction now.

## The state and its rules

The rules are a simplified Stacked Borrows.

**Liveness.** Each register and each byte is *live* (it holds a value, or was never touched), *moved* or *dead*. A write makes it live. A register is keyed by its index in the register stack, since call windows overlap, and a frame's memory by its offset in the frame block, since the block moves when it grows.

**Tags.** A reference carries a tag, in a register or in the eight bytes of the memory it was stored to. A copy takes the tag along; an address computed from a reference (`addr.offset`, `addr.elem`, ..) keeps it; `shadow.borrow` gives the register a new tag derived from the one it held. An address with no tag, from `addr.frame` or a raw heap pointer, is the *owner*: direct naming of a local.

**Stacks.** Each byte has a stack of the tags allowed to use it, the owner at the bottom. A `shadow.borrow` is an access by its parent over the bytes it covers (a write for `&mut`, a read otherwise), then pushes its own item: shared, mutable, or reserved for a two-phase borrow.

| Access | Needs | Does to the stack |
| --- | --- | --- |
| write through a tag | its item is mutable, or reserved (the write starts it) | drops every item above it |
| write by the owner | nothing | drops every item |
| read through a tag | its item is there | drops the mutable items above it |
| read by the owner | nothing | drops the mutable items |

Shared items and reserved two-phase ones stay through reads, so `v.push(v.len())` runs: the reserved `&mut v` lives through the read of `v` in its argument, and the write that starts it drops what is above.

**What is a violation:**

- **Use after move**: a register that was moved out of is used (not just copied: an address, an operand, a branch's condition), a value is moved twice, or a reference is made to bytes that are all moved out of. A move is a write to the borrows of what moves, so a reference to it is invalidated, and using it after is the next kind.
- **Use after storage ends**: a reference reads or writes bytes that are all dead; a callee's frame area ends at `br.ret`, so a reference it returned to a local is found where it is used.
- **Use after free**: any access to a heap block that `heap.free` or `heap.resize` ended.
- **Use of an invalidated borrow**: the tag isn't on the stack.
- **Write through a shared reference**.

`br.ret` ends its frame's area; `heap.free` and `heap.resize` end their blocks (and `heap.resize`'s new one keeps what the old one had). A frame's area that begins is fresh: live, with no borrow.

**Poison is copied, not used.** A copy of a register or of bytes that were moved out of or ended gives a register or bytes in the same state, and no violation: lowering copies whole values, an enum's unused payload included, and that is no use. Using the register, or borrowing it, is. Storing it to memory makes the bytes live again, for the same reason.

**`gc` objects.** `gc.alloc` registers its block as `heap.alloc` does, and first frees every block the collector has swept since, so a reference into a freed object used again is a use after free: a root the collector missed. `gc.barrier`, `gc.pin`, `gc.unpin` and `gc.root.free` use their operand.

**What it can't follow is an error.** An intrinsic or a runtime routine that shadow mode has no rule for stops the run with `Unsound::Unmodelled`, never a pass. The `core::int` ones, the text and float ones and `debug::write` have rules.

## Testing the checker with it

Tests need programs the checker rejects, run anyway, to see that what the checker stopped is what the oracle calls unsound, and the other way round.

- `crates/cyallo-run/tests/run/shadow.rs`: for each violation, a program MIR rejects that the shadow interpreter stops with the right `Unsound`, and a similar program MIR accepts that runs clean.
- `crates/cyallo-interp/tests/run/shadow.rs`: the instructions themselves, where a trap is located, and what isn't followed.
- the rules on their own: unit tests in `crates/cyallo-interp/src/shadow/state.rs`.

## The fuzzer

`crates/cyallo-run/tests/soundness.rs` makes programs at random with `proptest`, runs the ones the checker accepts in shadow mode, and fails if one is unsound. A failing program is shrunk to a small one, and its seed saved to `proptest-regressions/soundness.txt`.

The programs (`tests/soundness/`) are statements over typed variables: `i64`s, a record, a `Vec(i64)`, a `Vec(&i64)`, a record that holds a reference; `&` and `&mut`, of a variable, a field or a reference (a reborrow); moves; reassigning a reference; writing and reading through them; `push`, `get` and `pop`; nested blocks, `if` and bounded loops; and calls of helper functions with different lifetime signatures: lifetimes tied to one parameter or another, bounds between them (`'b: 'a`), generics (`refid['a, T]`), a generic bound by a trait with a lifetime argument (`T: Get(&'a i64)`), a trait object (`&dyn Get(&'x i64)`, `+ 'b`), and closures: helpers that take a `fn` or `proc` closure giving back a parameter, a captured reference or a `Vec` it owns, and a closure kept in a variable that holds a reference and is called later. And `gc` values (Q60): a `gc` record read, written and borrowed into, a `gc` variable pointed elsewhere, weak pointers taken and upgraded, a `gc Vec(i64)` pushed to while a reference into its buffer is in use, a `gc Vec` of `gc` records, and garbage made by a `proc`, all run collecting at every `gc` allocation, so a reference the collector misses is found the first time its object could be freed. A block the collector frees is dead in shadow mode, so a use of it traps as a use after free. `change` writes to an object in a routine of its own, and an *escape* is a routine or closure that lets a reference into a `gc` object, or to what a closure holds, get out (`tests/soundness/escape.rs`): one of every way to hold the object, borrow from it and hand the reference on. A helper's definition is in a program only if it calls it, and some helpers are wrong on purpose (a body that doesn't keep its signature): a program calling one is rejected unless the checker is wrong.

A statement picks what it works on by a *selector*, which the renderer turns into one of the variables or expressions in scope, so every program types, however it is shrunk. Small selectors pick what was made last, so statements conflict.

What the run checks:

- an accepted program that runs clean passes;
- an accepted program that is unsound fails the run: that is a bug in the borrow checker, or in the model;
- an accepted program that doesn't lower, or traps for any other reason, fails too, since a program that isn't run proves nothing;
- the share of programs accepted is printed (`--nocapture`), and the run fails if it is too low, since a generator whose programs are all rejected finds nothing;
- every escape, one by one, must be rejected, and found unsound when run past the rejection;
- another test runs the same programs past the checker's rejections (`run_rejected`), and fails unless it finds one that is unsound.

### The gc model fuzzer

The soundness fuzzer asks whether what the checker accepts is sound. `crates/cyallo-run/tests/gc_model.rs` asks whether the collector, and what lowering tells it, are right. Its programs build and change graphs of `gc` objects at random: records, `gc string`s, a `gc Vec` of each kind of item (`gc`, `weak gc`, an `Option` or tuple of one, a `Vec`, a `Box`, an `rc` value), and a plain `Vec` of what may be in one, over blocks, branches, loops and calls. The borrow checker accepts all of them.

Every line a program prints is worked out beforehand on a model of the heap that never frees anything (`gc_model/model.rs`), and the two must agree:

- What a strong pointer leads to is printed whole, so an object freed or overwritten too early shows.
- A weak pointer must give its target if a variable used later still leads to it. Otherwise it may give nothing, but what it does give must be right.

Each program runs plainly, collecting at every allocation, that in shadow mode, and with the JIT, many times over, plainly and collecting at every allocation; and marking a slice at a time, plainly and with the JIT, where a write with no barrier fails the run. In a stress mode, no block may be left at the end. `PROPTEST_CASES` and `PROPTEST_RNG_SEED` work as for the soundness fuzzer.

### When a property fails

The failure says what is needed to make it again:

```
A property failed: unsound: a reference was used after another access invalidated it
seed: 42 (PROPTEST_RNG_SEED=42), program number 0 of the run
to make it again: cargo run -p cyallo-run --example soundness -- source 42 0
to run it:        cargo run -p cyallo-run --example soundness -- check target/soundness/failure-42.ya
the shrunk source is in target/soundness/failure-42.ya
```

Every run has a seed, a `u64` (what `PROPTEST_RNG_SEED` takes), printed with the report: the one in the environment, or else a new one. The same seed makes the same programs in the same order, in the test and in the command line. The shrunk program's source is kept in `target/soundness/failure-<seed>.ya`.

The command line is `crates/cyallo-run/examples/soundness.rs`:

| Command | What it does |
| --- | --- |
| `soundness source <seed> <n>` | prints program number `n` (from 0) that the seed makes, as it was before shrinking |
| `soundness run <cases> [seed]` | makes and runs that many programs, with a new seed if none is given, and keeps and prints the first that fails |
| `soundness check <file> [--through]` | runs a source in shadow mode; `--through` runs it past the checker's rejections |
| `soundness check --seed <seed>` | the same for the source a failure of that seed kept |
| `soundness escape <n>` | prints the program of escape number `n` |

The last test, which runs past the checker's rejections, fails on purpose: it is the practice of a failing property, and what it reports is what a real failure reports.

```
just test                                              # 48 programs
PROPTEST_CASES=100000 cargo test --release -p cyallo-run --test soundness -- --nocapture
PROPTEST_CASES=25000 PROPTEST_RNG_SEED=7 ...           # one of several runs side by side
```

## Limits

- **Only executed paths are checked.** A violation on a branch the run doesn't take, or in a loop's later rounds that the bound cuts off, isn't seen. The fuzzer makes up for it by making many programs; a program is not proven sound by running once.
- **A temporary without a `StorageDead` isn't caught.** What MIR makes for a call's argument or a block's value and gives no `StorageDead` has no end of storage for a reference to outlive.
- **A reference made inside native code has no tag of its own.** `Vec::get` and the other methods lowering writes itself make no `shadow.borrow`, so a reference to an item is the owner's: it is found when the block is freed or resized, but not when a write to the `Vec` should have ended it and the block stays.
- **Memory shadow mode doesn't follow isn't checked**: the module's read-only data and the digits of a big `Int`. Only blocks that `heap.alloc` and `heap.resize` made are followed.
- **A trait object's reference keeps the tag it was made from**: the concrete size is the vtable's, so a reborrow through `&dyn` isn't a new borrow.
- **Registers hold no bytes of their own**: a value that lives in registers is moved or ended as a whole, and a partly moved one is not told from one not moved at all unless every register is.
- **A failure may be a flaw in the model.** Stacked Borrows is stricter than a borrow checker needs in places, and what lowering does with values (copying an enum's whole payload, say) can look like a use. The rules above are where those were met; a new one is a reason to look at the model first, then at the checker. The first question of a failing program is whether it is undefined behaviour in the language's own terms.
