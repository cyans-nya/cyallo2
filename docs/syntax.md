# Syntax

The surface syntax the parser needs. The base is Rust's syntax; where Cyallo differs, the reason is given. Questions S1–S27 were settled by taking every suggestion of the first draft. Their numbers are kept, so other documents can refer to them, and a new syntax question gets the next unused number (S28). The few points still open are listed at the end.

## From the rest of the design

Gathered from the [design note](./design_note.md) and the [open questions](./open_questions.md):

- **Literals are Zig-style.** `.{ .. }` takes its type from context, and `Type{ .. }` names it.
- **Allocation is a prefix:** `gc .{ .. }`, `rc .{ .. }`.
- **Pointer types are prefix words:** `gc T`, `rc T`, `weak gc T`, `weak rc T`, `pinned gc T`, `indirect gc T`.
- **Shape types:** `record { a: T }`, `object { a: T }`, `dynamic { a: T, b?: U }` (closed) and `dynamic { a?: T, .. }` (open).
- **Two kinds of routine:** `fn` (pure) and `proc` (general).
- **Parameters known during checking** are marked `const`: `fn List(const T: type) -> type`.
- **Type aliases are `const` items:** `const Meters = f64;`. `type` is a built-in type name, not a keyword.
- **Modules** come from explicit `mod` declarations.
- **Range literals** follow Rust's `core::range` types.
- **Lexical rules** (identifiers, numbers, strings, comments) are in the lexer.

## Statements and blocks

- **Statements end with `;`** (S1), as in Rust. Newlines carry no meaning.
- **A block's last expression without `;` is its value** (S2). `return` leaves early.

```rust
fn area(w: u32, h: u32) -> u32 { w * h }
```

## Declaring types

- **Every named type is a `const` item** (S3): records, enums, traits and aliases alike. A type-building `fn` returns the same kind of value, so there is one way to name a type. There is no `struct`: `record` replaces it.
- **An enum variant is `Name: Type` or a bare `Name`** (S5), so a payload is exactly one type, of any kind.
- **Traits are `const` items too, and implementations are `impl` blocks** (S7), as in Rust. Methods go in `impl Point { .. }`.

```rust
const Point = record { x: f64, y: f64 };
const Shape = enum {
    Point,
    Circle: f64,
    Rect: record { w: f64, h: f64 },
};
const Logger = trait {
    proc info(&mut self, message: string);
};

impl Point {
    fn length_squared(&self) -> f64 { self.x * self.x + self.y * self.y }
}
impl Logger for Console {
    proc info(&mut self, message: string) { std::io::print(message); }
}
```

- **`self` parameters** (S8): Rust's shorthand `self`, `&self`, `&mut self`, and the explicit form `self: T` for other receivers, such as `self: gc Self`.
- **A trait used as a type is `dyn Trait`** (S6): `&dyn Logger`, `gc dyn Logger`. It reads like `dynamic { .. }`, its structural counterpart, and shows that calls go through a vtable.

## Generics

**There is one mechanism: `const` parameters** (S4). A routine that is generic over a type takes it as a `const T: type` parameter, and a parameter can be marked as inferred from the other arguments, so call sites stay as short as in Rust. There is no `<..>` in expressions, so no turbofish (`f::<T>()`), and the parser never splits `>>`.

```rust
fn List(const T: type) -> type { record { len: usize, items: [T; 16] } }
const IntList = List(i32);

fn max(const T: type = infer, a: T, b: T) -> T { .. }   // marker syntax still open
max(1, 2);                                             // T inferred as i32
```

The syntax for marking an inferred parameter, and for trait bounds on `const T: type`, is still open (see the end).

## Tokens

- **`.{` is one token** (S9), made only when the two bytes are adjacent. `. {` is `.` then `{`.
- **`as?` is one token** (S10), made only when `?` directly follows `as`. `as ?` is `as` then `?`.
- **There is no `...`** (S11). It lexes as `..` then `.`.

## Operators

- **Precedence is Rust's** (S12). `as?` binds like `as`. The postfix `?` propagates an error, as in Rust. Comparisons don't chain: `a < b < c` is an error.
- **`delete` is a prefix keyword** (S13): `delete o.score` gives `Result<Option<T>, Fixed>`. The field is written as a field, so the compiler checks it against the view.
- **Pinning and indirect roots are `std` functions** (S14): `std::gc::pin(x)`, `std::gc::indirect(x)`. They need no keywords.

## Closures

**A closure says whether it is a `fn` or a `proc`** (S15), with Rust's short body. Purity is part of a routine's type, so it stays visible.

**Captures are explicit for `proc` closures, implicit for `fn` closures:**

- **A `fn` closure captures implicitly, by copy.** It can't read `gc`, `rc`, `dynamic` or `object`, or take `&mut`, so it can only capture plain data, and there's no authority in it to audit.
- **A `proc` closure lists every capture**, each with its mode: `x` (by value), `&x`, `&mut x`, or `weak x` (for a `gc` or `rc` pointer). A variable not in the list can't be used in the body. An empty list is written `[]`.

```rust
let factor = 3;
let scaled = xs.map(fn |x| x * factor);                 // `factor` copied implicitly

proc [&log, buf] |msg| { log.write(buf, msg); }       // borrows `log`, owns `buf`
proc [weak self] |ev| { if let Some(s) = self.upgrade() { s.handle(ev); } }
```

Why: a `proc` closure is a capability. Whatever it captures, it can use (a file handle, a `gc` object, the host's API), so the list shows its authority in one line. It also shows a captured `&x` where the closure is written: such a closure can't be stored on the heap or given to another task, since stack references stay in their stack. And `weak` breaks the cycle when a closure is stored inside an object it refers to through `rc`, as Swift's `[weak self]` does. The list replaces Rust's `move`, so `move` isn't a keyword.

## Control flow, bindings and patterns

- **Bindings** (S21): Rust's `let x = ..;`, `let mut x = ..;`, `let .. else`, `if let` and `while let`.
- **Control flow** (S22): Rust's `if`, `match` (with guards and or-patterns), `loop`, `while` and `for x in ..`. All are expressions.
- **Loop labels** (S16): Rust's `'outer: loop { break 'outer; }`.
- **Patterns** (S23): Rust's bindings, `_`, literals, ranges, tuples, `Variant(p)`, `Type{ field, .. }`, `.{ field, .. }` (following the literal syntax), or-patterns, `ref` / `ref mut`, and `@` bindings.

## Modules and items

- **Paths and imports** (S17): Rust's `mod foo;`, `use a::b;`, `use a::{b, c};`, `a::b::c`, and the path roots `crate::`, `super::` and `self::`.
- **Visibility** (S18): `pub` only. No `pub(crate)` or `pub(super)`.
- **Attributes** (S19): Rust's `#[name(..)]` on items, for example for tests, native declarations, and whether a native function may block.
- **Entry point** (S20): the entry file declares `proc main()`. The top level allows only declarations (`const`, `fn`, `proc`, `mod`, `use`, `impl`), not statements.
- **No `async` or `await`** (S24). Tasks are M:N, and a blocking call parks the task, as in Go, so code needs no `async` colouring.
- **`unsafe { .. }` blocks** (S25) are needed to call `std::unsafe`, so the dangerous places are easy to find, and a host can refuse untrusted code containing any.

## Keywords

**The keyword set** (S26, S27), as the lexer has it:

- **from Rust:** `as break const continue crate dyn else enum extern false fn for if impl in let loop match mod mut pub ref return self Self super trait true unsafe use where while`;
- **Cyallo's own:** `gc rc weak pinned indirect dynamic object record delete proc`;
- **dropped from Rust's set:** `struct` (`record` replaces it), `static` (`const` covers constants, and a `fn` reads no mutable globals), `async` and `await` (S24), `move` (capture lists replace it, S15), and `type` (a built-in type name).

`extern`, `where`, `crate` and `super` stay for now. Each goes if the decision that would need it doesn't: native declarations (`extern`), trait bounds (`where`), and name resolution (`crate`, `super`).

## Still open

- **S4, inferred parameters and bounds.** How a `const T: type` parameter is marked as inferred (`= infer` above is illustrative), and how a trait bound is written on it (for example `const T: type impl Ord`, or a `where` clause).
- **S16, lifetimes.** Whether Cyallo has lifetimes (`'a`) at all depends on the borrow rules, which aren't designed yet. Labels use the same token either way.
- **Nested block comments.** The lexer nests `/* */` comments as Rust does, and this is still marked provisional in `trivia.rs`.
