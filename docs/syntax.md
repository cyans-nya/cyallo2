# Syntax

The surface syntax the parser needs. The base is Rust's syntax; where Cyallo differs, the reason is given. Questions S1–S27 were settled by taking every suggestion of the first draft, and S4, S28 and S29 later with the [traits and generics](./design_note.md#traits-and-generics) and [components](./design_note.md#components-and-core) design, S31 and S32 with initializers, and S34 with associated-const bounds, S35 with visibility, S36 with keywords as names, S37 with Zig-style arrays, S38 with reference types as values, S39 with postfix dereference, S16 with lifetimes, and S44 with ranged integers. Their numbers are kept, so other documents can refer to them, and a new syntax question gets the next unused number (S45; S43 is kept for [Q59](./open_questions.md#q59-an-opaque-routine-type-impl-fn---i64)). The few points still open are listed at the end.

## From the rest of the design

Gathered from the [design note](./design_note.md) and the [open questions](./open_questions.md):

- **Literals are Zig-style.** `.{ .. }` takes its type from context, and `Type{ .. }` names it. Both are the language's own initializers, and a type can't change what they do ([Initializers](#initializers) are the forms it can).
- **Allocation is a prefix:** `gc .{ .. }`, `rc .{ .. }`.
- **Lifetimes are written as in Rust** (S16, Q33): `&'a T`, `&'a mut T`, with Rust's elision and `'_`. An ordinary routine or `impl` declares its lifetimes in the brackets with its inferred parameters: `fn first['a, T](xs: &'a List(T)) -> &'a T`, with outlives bounds as `['a, 'b: 'a]`. A type-building `fn` takes one as a bare parameter, `fn Parser('a, const T: type) -> type`, and a use passes one positionally, `Parser('a, i32)`. There is no `'static`. Labels use the same token.
- **Pointer types are prefix words:** `gc T`, `rc T`, `weak gc T`, `weak rc T`, `pinned gc T`, `indirect gc T`, and `frozen gc T` (Q34), a `gc` object that never changes, which tasks may share. `frozen gc value` allocates one.
- **A lasting reference into an object** is `gc ref T`, or `frozen gc ref T` into a frozen one (Q34.5): a type, and a prefix that makes one of a place, `gc ref p.pos.x` and `frozen gc ref p.*`. The prefix takes the place and its postfixes, as `gc` takes its operand.
- **Arrays and slices are written as Zig writes them** (S37): `[N]u8` is an array and `[]u8` a slice, read left to right like the pointer words, so `[3][4]f32` is three rows of four. A slice is unsized, like `utf8`, so it is written behind a reference: `&[]u8`, `&mut []u8`; a pointer is always marked with `&`. Rust's `[u8; N]` and `[u8]` are errors with a fix. An array literal is unchanged: `[1, 2]`, and `[0; 16]` repeats.
- **Where an expression starts, `[` is an array type if a type follows the brackets** (S37), so `List([4]u8)` passes a type and `List([1, 2])` a value; `[a][b]` is indexing. `(` after the brackets is a call on an array literal, and `&` starts a type.
- **A reference type can stand where a value goes** (S38), as other types can: `const Item = &'a T;`, `const Bytes = &[]u8;`. A lifetime after `&` makes it a type when parsed, since no value has one; without a lifetime, `&T` and `&mut T` parse as references, and checking reads them as types when `T` is a type.
- **Brackets right after `impl` are generics** (S37), so an `impl` for an array or slice type puts it in parentheses: `impl ([]u8) { .. }`. Written without them, it is an error with a fix.
- **A ranged integer is `T in range`** (S44, [Q61](./open_questions.md#q61-ranged-integers)): `u8 in 0..=100`, `u64 in 1..`, `i32 in -10..=10`.
  - **A written end is inclusive**, so a range has one spelling: `0..=9`, `1..`, `..=9`. `u8 in 0..10` is an error with a fix, `0..=9`. An end left out is the base type's own.
  - **After a prefix it is an error** that says to name the type. `in range` is a suffix, and every other type form is a prefix, so `&u8 in 0..=9`, `gc u8 in 0..=9` and `[4]u8 in 0..=9` don't show which of the two applies first. Write `const Digit = u8 in 0..=9;`, then `&Digit`, `gc Digit` or `[4]Digit`.
  - A bound stops where a range's end does, so `let p: u8 in 0..=100 = 5;` needs no parentheses. It stops at `|` and at a comparison too, so `fn |d: u8 in 0..=9| d` and `n as u8 in 0..=9 < m` read as they look; a bound with one of those in it goes in parentheses. As in the head of `for`, a `{` after it starts the body: `fn f() -> u64 in 1.. { .. }`.
  - It stands where a value goes, as other types do: `const Percent = u8 in 0..=100;`, `Option(u64 in 1..)`. So `x in 0..=9` is never a test of whether `x` is in the range; that is `(0..=9).contains(&x)`.
- **Shape types:** `record { a: T }`, `object { a: T }` and `dynamic { a: T, b?: U }` (closed), and `object { a: T, .. }` and `dynamic { a?: T, .. }` (open: they may have properties they don't list). A record can't be open.
- **A marker header** after `record`, `object`, `dynamic` or `enum` gives up computed markers, as a trait's header lists its supertraits: `record: !Plain { .. }`, `enum: !Send + !Sync { A, B }` (Q34.4). Only `Plain`, `Owned`, `Send` and `Sync` can be given up. A type-building `fn` that decides while it runs calls `core::marker::without(t, Plain)` on a type value instead.
- **Two kinds of routine:** `fn` (pure) and `proc` (general).
- **Parameters known during checking** are marked `const`: `fn List(const T: type) -> type`.
- **A `const` names a type:** `const Meters = f64;` is another name for `f64`, not a new type. `type` is a built-in type name, not a keyword.
- **Modules** come from explicit `mod` declarations.
- **Range literals** follow Rust's `core::range` types.
- **Lexical rules** (identifiers, numbers, strings, comments) are in the lexer. Block comments nest, as in Rust.

## Statements and blocks

- **Statements end with `;`** (S1), as in Rust. Newlines carry no meaning.
- **A block's last expression without `;` is its value** (S2). `return` leaves early. It belongs in the body of a routine or closure, and so does `?`: a `const`'s value and an expression inside a type have nothing to return from.

```rust
fn area(w: u32, h: u32) -> u32 { w * h }
```

## Declaring types

- **Every named type is a `const` item** (S3): records, enums, traits and other types alike. A type-building `fn` returns the same kind of value, so there is one way to name a type. There is no `struct`: `record` replaces it.
- **An enum variant is `Name: Type` or a bare `Name`** (S5), so a payload is exactly one type, of any kind.
- **Traits are `const` items too, and implementations are `impl` blocks** (S7), as in Rust. Methods go in `impl Point { .. }`.
- **A trait can declare associated `const` items**, such as `const Item: type;`, and each `impl` gives them a value (`const Item = u32;`).
- **Each `record { .. }` or `enum { .. }` expression is a type of its own**, named or inline; a `.{ .. }` with no destination type is an anonymous record, which may become a record type with the same fields ([Type identity](./design_note.md#type-identity)). `impl` blocks go on named types only.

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

- **`self` parameters** (S8): Rust's shorthand `self`, `&self`, `&mut self`, and the explicit form `self: T` for other receivers, such as `self: gc Self`. Using `self` in a routine without one of these is an error.
- **A trait used as a type is `dyn Trait`** (S6): `&dyn Logger`, `gc dyn Logger`. It reads like `dynamic { .. }`, its structural counterpart, and shows that calls go through a vtable.
- **A trait object may write its lifetime bound** (S41), last: `dyn A + 'a`, `&'r (dyn A + B + 'a)`. With none written, `&'a dyn A` is `&'a (dyn A + 'a)` ([B4.9](./borrow_check.md)). `&'r dyn A + 'a` needs no parentheses, unlike in Rust: it reads as `&'r (dyn A + 'a)`.
- **`<T as Trait>::Name` names one trait's associated type** (S42), as in Rust: `<R as It>::Item`, `<P as Add(u8)>::Output`, nested `<<T as It>::Item as Jt>::X`. `R::Item` alone is enough where one `impl` for `R` has an `Item`, and `T::Item` where one bound of `T` gives it; otherwise the trait has to be named. It is a type, so it stands wherever a type does, and as a value where a type is one, as in `const Item = <S as It>::Item;`.

## Generics

**There is one mechanism: `const` parameters** (S4). A routine that is generic over a type takes it as a `const` parameter. There is no `<..>`, so no `>>` to split.

- **A bound is written as the parameter's type:** `const T: Ord`, or `const T: Eq + Hash` for several. `type` is the bound with no requirements. No `where` clause. A bound is a `constraint` value, so a `const` item can name one (`const Numerical: constraint = Add + Sub;`), and `?Sized` lifts the implicit `Sized` (`[T: Display + ?Sized]`, Q41.3, Q42).
- **Inferred parameters go in brackets** after the name, explicit ones in the parentheses. `[T: Ord]` is shorthand for an inferred `const T: Ord`.
- **Explicit instantiation is `::[..]`**, Rust's turbofish with brackets, on a path or a method name. `::` means "resolved statically", and instantiation is. After a path in an expression it instantiates only when `(` follows the `]`; otherwise it is a [list initializer](#initializers) (S31).
- **Rust's `::<..>` is an error** that says to write `::[..]`. After a type, `<..>`, `::<..>` and `::[..]` are errors that say its arguments go in parentheses: `List(i32)`.
- **A plain `e[..]` is always indexing.** The parser and the checker never have to guess whether brackets instantiate.
- **An argument of a type-building call is whatever it parses as**, a type or any value known while checking (Q44.9). One that starts as only a value starts (a literal, `-`, `!`, `{`, `.{` or `$`) is a value, and a path that an operator, a field or a literal's braces follow goes on as one: `Buf(16)`, `Buf(N + 1)`, `Handle(i32, .{ shared: true, local: false })`, `Handle(i32, Options { shared: true, local: false })`. A path alone, `Buf(N)`, is resolved later, to a type or a `const`.
- **Words that can only start a type** (`record`, `enum`, `trait`, `dyn` and so on) are also allowed in expression position, as the value of a type-building `fn`.
- **A bound can constrain an associated `const`** (S34): `Iterator[Item = T]`, Rust's `Iterator<Item = T>` with brackets, the same swap as for generics. It is accepted after a path in a type, so `fn sum[I: IntoIterator[Item = i64]](xs: I)` and `const IntoIter: Iterator[Item = Self::Item];`. Brackets after a trait never mean a call, so it combines with a trait-building `fn`'s arguments: `From(T)[Item = X]`. Rejected: the call-style `Iterator(Item = T)`, which reads as a call though `Iterator` is not a `fn`, and the literal-style `Iterator .{ Item: T }`. The parser reports `Iterator(Item = T)` with an error that suggests the brackets, and reads it as the constraint it meant.
- **A trait names the traits it requires after a colon** (S30), as Rust's `trait Ord: Eq`: `const Ord = trait: Eq { .. }`, and `trait: Eq + Hash { .. }` for several.
- **Generic `impl` blocks** take their parameters the same way: `impl[T: Display] Display for List(T)`. Brackets right after `impl` are always generics (S37).

```rust
fn List(const T: type) -> type { record { len: usize, items: [16]T } }
const IntList = List(i32);

fn max[T: Ord](a: T, b: T) -> T { if a > b { a } else { b } }
max(1, 2);                     // T inferred as i32
max::[i64](1, 2);              // T given explicitly
let n = text.parse::[u32]();   // on a method
```

**`e.[..]` is specialization** (S28). On a generic routine named by its path it is `::[..]` without the call: `id.[i32]` is a `fn(i32) -> i32`. On anything else it will call the `Specialize` trait, as `e[..]` calls the indexing trait; what that trait receives is open ([Q21](./open_questions.md#q21-specialize)).

## Initializers

Two forms let a type say how it is built from what is written. Which trait or lang item they call, and with what signature, is open ([Q27](./open_questions.md#q27-user-defined-initializers)).

- **`Path::[a, b, c]` is a list initializer** (S31), such as `Vec::[1, 2, 3]` or `Vec::[]`.
- **It is told apart from instantiation by syntax alone:** with `(` after the `]`, `::[..]` instantiates a generic routine and calls it (`max::[i64](1, 2)`). Anything else is a list. To call what a list gives, put the list in parentheses: `(Vec::[a, b])()`.
- **`Path::{ .. }` is a user-defined initializer** (S32), such as `Params::{ foo: true, bar: 42u8 }`. The type handles what is in the braces and returns a value, like a function call written another way. `Path{ .. }` without `::` stays the language's own literal.
- A `{` after `::` can't start a block, so `::{ .. }` needs no parentheses in the head of `if`, `while`, `match` or `for`.
- *Assumed:* the braces of `::{ .. }` take what a literal takes, including the `foo` shorthand and `..base`. Neither form is a pattern.

## Tokens

- **`.{` is one token** (S9), made only when the two bytes are adjacent. `. {` is `.` then `{`.
- **`as?` is one token** (S10), made only when `?` directly follows `as`. `as ?` is `as` then `?`.
- **There is no `...`** (S11). It lexes as `..` then `.`.
- **`.*` is one token** (S39), made only when the two bytes are adjacent, and the longest match goes on after it: `p.*=1` assigns, `p.**q` is `(p.*) * q`, and `p.**=2` is `*=` on `p.*`. A number takes a `.` right after it, so `1.*x` multiplies the float `1.`.

## Operators

- **Precedence is Rust's** (S12). `as?` binds like `as`. The postfix `?` propagates an error, as in Rust. Comparisons don't chain: `a < b < c` is an error.
- **Dereference is written after its operand** (S39): `p.*`, as Zig writes it, not Rust's `*p`. It reads left to right with the other postfix operators, so what Rust writes `(*a).b` and `*a.b` is `a.*.b` and `a.b.*`, and `&mut p.*` reborrows. `*` stays multiplication, `*=` and the glob of `use a::*;`. A leftover `*p` is an error with a fix.
- **A postfix after a cast needs parentheses**, as in Rust: `(v as? T)?`, since `v as? T?` is an error.
- **`gc` and `rc` bind like the other prefix operators:** `gc a + b` is `(gc a) + b`.
- **`delete` is a prefix keyword that takes a field path** (S13): `delete o.score` gives `Result<Option<T>, Fixed>`. Its operand is a path and then `.name`s, never a general expression, so what follows applies to the delete: `delete o.score?` is `(delete o.score)?`. The field is written as a field, so the compiler checks it against the view. Any other operand is an error.
- **Only a place is assigned to.** A place is a variable or parameter, `p.*`, or a field, tuple field or element of a place or of what a reference or pointer refers to, so `g().x = 1` writes through a `g` that returns a `&mut` or a `gc` pointer, and is an error if `g` returns a record: the write would be lost with it. `=`, unlike `+=` and the others, also takes the value apart into a tuple, array or record of places, nested as deep as needed, with `_` for a part to leave: `(a, b) = (b, a)`, `[a, b] = pair`, `Point{ x, y: v[0], .. } = p`. A record is written as its literal is, with `..` for the fields left out, and an enum's variant is not a target, since it may not match. An array's elements must be `Copy`.
- **`|>` passes a value along** (S40): in `a |> f($)`, `$` is `a`. A chain reads left to right: `3 |> $ * 2 |> $ + 1` is 7. `|>` binds looser than every operator but assignment, so `x = a |> f($)` assigns the result and `0..n |> sum($)` pipes the range. A right side that uses no `$` must be a callee, which is called with the value: `x |> f` is `f(x)`, and so are a path with `.[..]`, a closure, or one of these in parentheses. `$` names the value of the nearest `|>` whose right side it is in, so `a |> ($ |> $ * 2)` doubles `a`. A `$` anywhere else is an error, as it is inside an item written in a right side: a nested `fn` or `const` sees no value from the code around it. `$` is a variable like any other: using a value that isn't `Copy` twice is a use after a move, and as a `let` without `mut` it can't be assigned or borrowed as `&mut`. Given to a `const` parameter, it is known while checking when the value piped in is: `N |> sieve($)` with `N` a `const`. `|>` is one token, made only when the two bytes are adjacent.
- **Pinning and indirect roots are `std` functions** (S14): `std::gc::pin(x)`, `std::gc::indirect(x)`. They need no keywords. *Built* as methods of `gc T` in `core/pointer.ya`, `x.pin()` and `x.indirect()`, until there is a `std` (Q60.6).

## Closures

**A closure says whether it is a `fn` or a `proc`** (S15), with Rust's short body. Purity is part of a routine's type, so it stays visible. Rust's bare `|x| x` is an error that says so, also right after `return` or `break`.

**Captures are explicit for `proc` closures, implicit for `fn` closures:**

- **A `fn` closure captures implicitly, by copy.** What it reads must be `Copy`, or it is an error (a `Vec` would be in the closure and in the routine at once). It can't read `gc`, `rc`, `dynamic` or `object`, or take `&mut`, so it can only capture plain data, and there's no authority in it to audit.
- **A routine value has one owner** that frees what it captured: it is moved, not copied, so a `fn` value is passed on once. Calling a `fn` value only uses it; calling a `proc` value consumes it.
- **A `proc` closure lists every capture**, each with its mode: `x` (by value), `&x`, `&mut x`, or `weak x` (for a `gc` or `rc` pointer). A variable not in the list can't be used in the body, and the list names each one once, whatever the mode. An empty list is written `[]`.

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
- **`let` in conditions:** in the condition of `if` and `while` and in a `match` guard, as in Rust, joined only with `&&`: `Some(a) if let Some(b) = a && b > 0 => ..`.
- **A `match` arm whose body starts with a block ends after it**, as a statement does, so the comma can be left out. Only `.` (also in `.*`) and `?` continue it.
- **`Path{ .. }` is not a literal in the head** of `if`, `while`, `match` and `for`, where `{` starts the body, as in Rust. Parentheses allow it there. `.{` is never ambiguous.
- **Loop labels** (S16): Rust's `'outer: loop { break 'outer; }`.
- **Patterns** (S23): Rust's bindings, `_`, literals, ranges, tuples, `Variant(p)`, `Type{ field, .. }`, `.{ field, .. }` (following the literal syntax), or-patterns, `ref` / `ref mut`, and `@` bindings.
- **What a pattern may not do**, as in Rust: bind a name twice (nor may a routine's or closure's parameters), or have alternatives that bind different names, or bind one name differently (`ref x | x`). `..` stands once in a tuple or variant pattern, and nowhere else. Only a number can be negated.

## Modules and items

- **Paths and imports** (S17): Rust's `mod foo;`, `use a::b;`, `use a::{b, c};`, `a::b::c`, and the path roots `crate::`, `super::` and `self::`. After `::`, a keyword is a plain name, so `std::gc::pin` needs no raw identifier.
- **A `use` in a block** works as in Rust: its names are visible in the whole block and in the items nested there, as the block's items are. A module can't be declared in a block.
- **A `use` must name something:** `use *;`, `use {};`, `use self;`, `use crate;` and `use super;` are errors. It imports modules, items and variants that are there: not a variant an enum doesn't have, nor an associated item.
- **Visibility** (S18): three levels. An unmarked item is visible everywhere in its own component. `pub` exports it to other components. `priv` restricts it to its module and the modules inside it. There is no `pub(crate)` or `pub(super)`. `pub` and `priv` are not allowed on trait members, trait implementations or world entries.
- **Fields take their record's visibility** (S18): a field of a named `record { .. }` or `object { .. }` is visible wherever the record is, unless marked `priv`: `record { priv bytes: Vec(u8) }`. `pub` on a field is an error, since a field can't be more visible than its record. `dynamic { .. }` fields take no marker, and neither do the fields of an inline record, which has no routines of its own to build it. An enum's variants take the enum's visibility, and `pub` or `priv` on one is an error.
- **A type that may grow** (S35) ends its members with `_`, as Zig's non-exhaustive enums do: `record { x: f64, _ }`, `object { name: Utf8, _ }`, `enum { A, B, _ }`. Other components can't build such a record with a literal, and their patterns on it need `..`; a `match` on such an enum needs a catch-all. Nothing may follow the `_`. Only a named record takes one. In `dynamic { .. }`, `_` is an error that suggests `..`, which is how a view allows more fields.
- **Attributes** (S19): Rust's `#[name(..)]` and `#[name = literal]` on items, for example for tests, native routines (`#[cyallo::runtime]`, or `#[cyallo::runtime(blocking)]` for one that may block), and lang items in `core` (`#[lang = "Range"]`), which only `core` may bind.
- **A native routine has no body:** `#[cyallo::runtime] pub fn panic(kind: PanicKind, message: Utf8) -> never;`. Only the built-in components (`core`, `std`, `raw`) may declare one.
- **Entry point** (S20): a program to be run declares `proc main()` in its entry file. The host that runs it asks for it and checks it; checking a program doesn't require one. The top level allows only declarations (`const`, `fn`, `proc`, `mod`, `use`, `impl`), not statements.
- **No `async` or `await`** (S24). Tasks are M:N, and a blocking call parks the task, as in Go, so code needs no `async` colouring.
- **`unsafe { .. }` blocks** (S25) are needed to call the `raw` component, so the dangerous places are easy to find, and a host can refuse untrusted code containing any. **A `proc` can be `unsafe proc`**, when its caller has to guarantee something the compiler can't check, and calling it then needs an `unsafe` block. The routine type says so too: `unsafe proc(..)`. *Assumed (as in Rust 2024):* the body of an `unsafe proc` still needs its own `unsafe` blocks. **A `fn` is never unsafe**, since unchecked operations are all `proc`s. `unsafe fn` and `unsafe impl` are errors, and so is an `unsafe` block in a `fn`, a `fn` closure or a `const` declaration: the innermost routine, closure or `const` decides.

- **Worlds** (S29) are `const` items: `const Extension = world { import std::io; export proc activate(..) -> ..; };`. `world`, `import`, `export` and `include` are contextual words, meaningful only inside `world { .. }`. `world` starts a world only in expression position, directly followed by `{`. A component names its world in its `cyallo.toml`, under `[world]` (Q31); `#![world(..)]` is an error with a fix that removes it. *Assumed (from old cyallo):* `import path as name;` renames an import, and `import path { fn f(..) -> T; }` lists the members the component may use.

## Keywords

**The keyword set** (S26, S27), as the lexer has it:

- **from Rust:** `as break const continue crate dyn else enum false fn for if impl in let loop match mod mut pub ref return self Self super trait true unsafe use while`;
- **Cyallo's own:** `gc rc weak pinned indirect frozen dynamic object record delete proc priv`;
- **dropped from Rust's set:** `struct` (`record` replaces it), `where` (bounds go on the parameter, S4), `extern` (native routines are `#[cyallo::runtime]`), `static` (`const` covers constants, and a `fn` reads no mutable globals), `async` and `await` (S24), `move` (capture lists replace it, S15), and `type` (a built-in type name).

- **A keyword is a name where only a name can stand** (S36): after `::`, after `.` (`v.delete()`), as a field name (`record { weak: bool }`, `.{ weak: true }`, `R { weak: w, .. }`), and after `fn` or `proc` (`fn delete(&mut self)`). A shorthand field can't be a keyword, and `self`, `Self`, `super` and `crate` are never names.
- **Raw identifiers** (S36): `r#delete` is a name anywhere, as in Rust. `r#self`, `r#Self`, `r#super`, `r#crate` and `r#_` are errors.
- **No reserved words** beyond the keywords.

`crate` and `super` stay, for name resolution. **`where` and `extern` are no longer keywords**: bounds are written as the parameter's type (S4), and a routine the runtime implements is marked `#[cyallo::runtime]`.

## Still open

- **S37, a many-item raw pointer.** Deferred: whether the `raw` component has Zig's `[*]u8`, decided with `raw`'s API and a single-item raw pointer.
- **S33, naming an outer `self`.** Deferred until something needs it. Wanted, as Kotlin's `this@<place>`: `self@place` would be the `self` of an outer scope. Nothing needs it yet, since no code sees two `self`s at once: a nested item can't see the outer one, and a closure only has its method's. It matters once something adds a second receiver while the outer one stays visible, such as a closure with its own receiver. To decide: what `place` names (a type, a method, or a label such as `'outer`), and how a capture list writes it. `@` is only used in patterns now, so `self@place` is free in expressions. *Suggestion, not decided:* design it together with whatever adds the second receiver.
