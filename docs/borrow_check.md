# Borrow checking

The rules the borrow checker enforces, written before the code ([Q45](./open_questions.md#q45-borrow-checking)). The code follows this document section by section, and each check cites the rule it enforces (`// B3.2`). A change to a rule is made here first.

The checker runs on MIR, after move checking ([MIR, Checks](./design_note.md#checks)), in the order rustc's borrow checker runs ([dev guide: the borrow checker](https://rustc-dev-guide.rust-lang.org/borrow-check.html)). The rules are Rust's (Q32, Q33), checked NLL-style inside each body (Q37.1), with two changes: one rule closes Rust's implied-bounds hole (B0), and references into `gc` objects end at the next gc effect (Q34.1, B5).

It is built in three steps (Q45.1): loans in a body (B1–B3), signatures (B4), the gc-effect rule (B5). **All three are built** (`crates/cyallo-mir/src/borrows/`), with the limits the notes below give.

## What it guarantees

In code with no `unsafe`, once a body passes:

- **G1.** No reference is used after what it points to is freed, moved out of, or overwritten.
- **G2.** While a `&mut` may still be used, its place is reached through nothing else; while a `&` may still be used, its place isn't changed.
- **G3.** No reference into a mutable `gc` or `rc` object is used after a gc effect (B5.1), and none leaves the routine that made it (B5.4). None into a `gc` or `frozen gc` object outlives its statement, and the object lives as long (B5.5).
- **G4.** No local is changed that isn't declared `mut`, except by its first assignment.

Moves and initialization, a use after a move and a read before a set, are already checked ([MIR, Checks](./design_note.md#checks)).

## B0. Nothing assumed goes unchecked

**Every fact a body is allowed to assume about lifetimes is proven by whoever uses the body.** A fact is an outlives relation, `'b: 'a` or `T: 'a`. A body assumes the facts its signature *writes* (`['a, 'b: 'a]`) and the facts it *implies* (B4.3). Each place that uses the routine proves all of them:

- a call (B4.4);
- making a routine value, or coercing one routine type to another (B4.5);
- choosing a trait `impl` (B4.6).

Why this rule: Rust lets a body assume the facts its parameter types imply, but forgets them when a routine becomes a function pointer. [rust-lang/rust#25860](https://github.com/rust-lang/rust/issues/25860) turns `&'short T` into `&'long T` that way, and [cve-rs](https://github.com/Speykious/cve-rs) builds memory corruption in safe Rust on it. Under B0, a fact can't be forgotten, since none is ever assumed without being proven where it is used. Rust's planned fix is the same idea. Of the options considered (Q45.3), this was chosen as the simplest that is sound and that the compiler enforces by itself: nobody has to write the facts.

## Terms

- **Point.** A position in a body's control-flow graph: a statement, or a block's terminator.
- **Region.** A set of points, plus, for each lifetime from the signature, a marker `end('a)` meaning "past the end of this body, for as long as `'a`".
- **Universal region.** A lifetime the body doesn't choose: one from the signature or the `impl` (B4.1), and `'body`, the body's own end (B1.4). Each contains every point of the body and its own `end`.
- **Region variable.** A region the checker solves for: one per reference position in a local's type (B1.1).
- **Loan.** What `&P` or `&mut P` creates: the place `P`, its kind (shared, mutable, or two-phase B2.6), and the region of the reference made.
- **Live.** A local is live at a point if some path from it reads the local before setting it again (B1.3).

## B1. Regions in a body

**B1.1. Renumbering.** Every region in the type of every local, temporary and constant gets a fresh region variable, as rustc's `replace_regions_in_mir` does. AIR types a body's references as `Region::Elided`, so this is where they get regions.

The regions renumbered are:

- `'r` in `&'r T` and `&'r mut T`;
- each lifetime argument of a type-building call, such as `Parser('r, T)`.

A routine type's own elided lifetimes stay bound (B4.5).

*Built:* each local's regions are laid out as its type is, one variable per position, with a built type's arguments as its parts. MIR doesn't type every temporary yet (an automatic `&self` has no type): a temporary with no type is a reference if `&` or another reference sets it, and what it points to has the type of the borrowed place. A type MIR doesn't know, or that only a later stage can tell (`T::Item` in a body), is **opaque**: one variable for all its regions, related both ways to everything it meets. That only adds constraints, so it rejects more, never less. A generic `T` holds no region inside the body; its regions are its callers'.

**B1.2. Constraints from types.** Wherever a value of type `S` flows into a place of type `T`, `S` must be a subtype of `T`. This applies to an assignment, an argument, a return value, a field of a record literal, and a capture. Relating the two types gives outlives constraints `'x: 'y`, by variance (B4.7):

- covariant: `'s: 't`;
- contravariant: `'t: 's`;
- invariant: both.

**B1.3. Liveness.** If a local is live at a point, every region in its type contains that point. This is what makes lifetimes non-lexical: a reference's region ends at its last use, not at the end of its scope.

**B1.4. String literals and `'body`.** A string literal's reference has region `'body`. `'body` contains every point of the body, outlives no signature lifetime, and is outlived by none. Code that returns or stores the literal is rejected, as Q32.5 decided.

**B1.5. Reborrows.** `&'r q.*`, where `q: &'q T` or `&'q mut T`, adds `'q: 'r`. The same applies through each dereference in the borrowed place, outermost first, as far as the first `&` (not `&mut`), as in [NLL's reborrow constraints](https://rust-lang.github.io/rfcs/2094-nll.html#reborrow-constraints): what is behind a `&` can be copied out, so the path to it doesn't matter. Dereferencing a `gc` or `rc` pointer adds none; B5 covers those.

**B1.6. Solving.** Each region variable's value is the smallest set that satisfies:

- its liveness (B1.3);
- the regions it must outlive.

`'x: 'y` means the value of `'x` contains the value of `'y`. Computing it through strongly connected components, as rustc does, is an implementation choice, not a rule.

**B1.7. Universal regions.** After solving, a universal region `'a` that must contain `end('b)` is an error unless `'a: 'b` is a known fact (B4.3): "lifetime may not live long enough". Besides the facts of B4.3, every region from outside the body is known to outlive `'body`, since each holds every point of it.

**B1.8. Calls with no signature.** A call goes through its callee's signature (B4.4), or a routine value's type (B4.5). One whose signature isn't known (an operator's method, an object's method, `Type::[..]`) is taken at its worst: the result may hold anything any argument holds, and a `&mut` argument may come to hold, and give, anything any other argument holds.

*Step 1's rule,* which trusted signatures it didn't check, is gone: `proc f(out: &mut Vec(&i64), x: &i64) { out.push(x) }` is rejected (B1.7).

## B2. Loans and accesses

**B2.1. Loans in scope.** A loan is in scope at a point if some path reaches the point from the borrow, and on that path:

- the point stays in the loan's region;
- the borrowed place isn't overwritten.

Overwriting a local `p` ends the loans whose place goes through `p.*` (`p = &y` ends a loan of `p.*`), except a gc loan (B5.1): another `gc` or `rc` pointer, or the one written again, may still reach the object, so `g = g; let m = &mut g.*;` conflicts with a reference made into `g.*` before. This is a forward dataflow like the ones moves use (`dataflow.rs`).

**B2.2. Accesses.** Each MIR statement and terminator accesses places:

| Access | Made by |
| --- | --- |
| **read** | `copy P`, `discriminant(P)`, a `match` test, `&P` |
| **write** | `P = ..`, `&mut P`, a two-phase loan's activation (B2.6) |
| **move** | `move P` |
| **storage end** | `StorageDead(x)`, and `return` for every local |
| **drop** | `drop(P)`, if its type has a destructor (B3) |

A **deep** access touches everything reachable from the place: what its references point to, not only the place itself. Shallow accesses are:

- an assignment to the place;
- a copy of a `gc` pointer, whose object isn't part of it: `t.kids.push(t)` borrows `t.kids`'s object and only copies `t`;
- a storage end of a local holding only references, whose targets live on.

**B2.3. Conflicts.** An access to place `A` conflicts with a loan in scope of place `L` when the two places overlap (B2.4), and the pair is one of these:

- a write, move, storage end or drop, against any loan;
- a read, against a mutable loan.

A read against a shared loan doesn't conflict. Each conflict is an error, reported with the borrow, the access and the loan's later use.

**B2.4. Overlap.** Two places overlap unless they begin at different locals, or they differ first at:

- two different fields of a record or tuple;
- two different variants of an enum.

Two indexes always overlap, since their values aren't known. A shallow access overlaps only the place itself and the places inside it, not what is behind a reference in it.

**B2.5. Mutability.** These are errors:

- A write to a local not declared `mut`, other than its first assignment on every path.
- `&mut` to a local not declared `mut`.
- Any write through `r.*` where `r: &T`, or `&mut r.*` there. This holds however the reference is reached: in a variable, in a temporary (`p.me().set()`), or in a closure's body, where a `&x` capture is a `&T` and a captured value has the type it has outside. A dereference of something whose type isn't known counts as one of a `&`, which only rejects more.

`a[i]` that goes through a trait borrows `a` as `&mut`, through `IndexMut`, where the element is written or lent as `&mut`, and as `&` through `Index` elsewhere (Q35.9). An array whose method is one of `[]T` is borrowed itself, as a `&[]T`: that is no dereference, so the reference lives no longer than the array.

A `mut` binding that is never written is not an error (a lint may come later). `self` taken by value isn't checked: there is no `mut self` to write (the syntax has `self`, `&self` and `&mut self` only), so it counts as `mut`. A closure's captures are its own to change. A `|>`'s `$` is a local never declared `mut` (S40).

**B2.6. Two-phase borrows** (Q45.2, as Rust). These `&mut` borrows are two-phase:

- the automatic `&mut` of a method receiver;
- the `&mut` a compound assignment operator's method takes.

From the borrow to its first use, the **activation**, the loan is **reserved** and conflicts only as a shared loan would. At the activation it is checked as a write. So `v.push(v.len())` is accepted: `v.len()` reads `v` while the `&mut v` is only reserved. Only the borrow's single use activates it ([dev guide: two-phase borrows](https://rustc-dev-guide.rust-lang.org/borrow-check/two-phase-borrows.html)).

**B2.7. What this rejects that Polonius would accept.** A borrow returned on one branch and not the other ([NLL problem case #3](https://rust-lang.github.io/rfcs/2094-nll.html#problem-case-3-conditional-control-flow-across-functions)) is rejected, as in Rust today. Q37.1 chose NLL, and Polonius-style checking can come later without changing what is accepted now, only adding to it.

## B3. Drops

**B3.1.** A `drop(P)` frees what `P` owns, so it is a deep write to `P`, unless dropping its type does nothing: a `Copy` value, a reference, a `gc` pointer, a `fn` value, or a tuple, array, record or enum of those with no `Drop` impl. So a `Vec` can't be dropped while it is borrowed.

**B3.2.** If `P`'s type has a destructor anywhere inside it (a `Drop` impl on it, on a field, on an item it owns, or a type not known), the drop also **uses** every reference `P` holds: its regions contain the drop's point. A destructor (`Drop::drop`, a `proc`) may read anything reachable from the value. There is no `#[may_dangle]`: a destructor is assumed to use every reference it holds.

**B3.3.** Without a destructor inside, a drop uses none of the references the value holds: a `Vec(&T)` may be dropped after what its items point to, as Rust allows through `#[may_dangle]` on its own `Vec`. `gc` values have no destructors (Q28); a `proc` value may be a closure that owns what it captured, so it counts as having one.

## B4. Signatures

Step 2 (Q45.1).

**B4.1. A body's universal regions:**

- the lifetimes in its brackets;
- those of its `impl`;
- one per elided or `'_` lifetime in its parameter types, after elision (B4.2);
- `'body`.

A closure's are its creator's plus its own (B4.8).

**B4.2. Elision.** Rust's three rules (Q33.3):

1. Each elided lifetime in a parameter is its own lifetime.
2. With exactly one input lifetime, an elided output lifetime is that one.
3. With `&self` or `&mut self`, an elided output lifetime is `self`'s.

Anything else elided in an output is an error that asks for a name.

A `fn` or `proc` type's capture bound, what the closure it holds may borrow (Q32.4), is an elided lifetime too (Q45.5): in a parameter it is its own, in a result it follows rules 2 and 3, and where elision gives none (a field, or a result with several input lifetimes) the closure may borrow nothing. A reference in a field must name its lifetime, as in Rust: elision is for signatures, so `const S = record { r: &i64 }` (or `&'_ i64`) is an error, reported while types are checked; a type that holds a reference takes a lifetime parameter (Q33.2). Inside a routine type, the elided lifetimes are bound in it (B4.5).

A lifetime is declared before it is used (there is no `'static`). Inside a closure, the lifetimes of the routine around it are regions from outside, as its captures' are (B4.8). A type the checker infers carries none of another declaration's lifetime names, only what the body writes (Q52).

**B4.3. Known facts.** A body knows:

- **written** facts: `'b: 'a` in brackets, and a lifetime outlives itself;
- **implied** facts: what each parameter type and the return type need to be well-formed.

The implied facts are:

- `&'a T` and `&'a mut T` need `T: 'a`;
- a type-building call `F('a, T)` needs the facts its body's fields need, computed as Rust infers outlives requirements for a struct;
- `T: 'a`, for a type with regions, means each region in it outlives `'a`;
- `T: Owned` holds `T: 'a` for every `'a`, since it holds no references (Q33.4);
- a generic `T` with no `Owned` bound has only the facts above.

In a body, `T` therefore borrows something of its own that nothing else is known to outlive, and so do `Self` and every associated type the body can't see into. A value of such a type can't go where only its own lifetimes may, such as a closure that borrows nothing, or a `dyn Trait + 'a` without `T: 'a`.

An associated type that isn't normalized, such as `T::Item`, implies nothing. Rust's bugs [#100051](https://github.com/rust-lang/rust/issues/100051) and [#84591](https://github.com/rust-lang/rust/issues/84591) came from facts implied through projections and `impl` headers.

**B4.4. Calls.** A call gives each of the callee's universal lifetimes a fresh region variable. Then:

- each argument must be a subtype of its parameter (B1.2);
- the return type must be a subtype of the destination;
- every known fact of the callee, written and implied, becomes a constraint at the call (B0).

The callee's generic parameters take their regions from the arguments: each is given fresh variables shaped like the first value it meets, and every value it meets is related to them. What only a later stage can tell (`Self::Item`) holds regions only of the types the call is given and of its named lifetimes, so it is related both ways to all of those: an `impl` can't put in an associated type a lifetime that its header doesn't name.

**B4.5. Routine values.** When a routine becomes a value (`copy _2`, or passing `f` where a `fn(A) -> R` is expected), its lifetimes split into two kinds:

- **Fixed** lifetimes: each one a known fact names (B4.3) is given a region variable there, and that fact is proven there.
- **Bound** lifetimes: the others stay bound in the routine type, which is generic over them.

A routine type `fn(A) -> R` therefore carries no facts, and its bound lifetimes are ones no fact names. Coercing `fn(A) -> R` to `fn(A') -> R'` needs:

- each `A'` a subtype of `A` (parameters are contravariant);
- `R` a subtype of `R'`.

Relating two routine types makes the bound lifetimes of the supertype placeholders, universal regions no fact names, and those of the subtype fresh variables, as rustc does for higher-ranked subtyping. A call through a routine value gives its bound lifetimes fresh variables, with no facts. Where a declaration wrote the value's type (a parameter, a field, a result), the call's result holds exactly the regions the type names (Q48), so `f(v)` with `f: fn(&i64) -> &i64` borrows from `v` alone; a value whose type was inferred may give back what it captured too. A bound lifetime stands for any lifetime, so it may not flow into a region chosen outside the routine type: `fn(&i64) -> &'a i64` can't be given a routine that returns its argument. Since no fact names a bound lifetime, no fact can be lost by the coercion. cve-rs's function, `fn['a, 'b, T](&'a &'b (), &'b T) -> &'a T`, implies `'b: 'a`, so both lifetimes are fixed and the fact is proven when the value is made. Rust's early- and late-bound split is the same, except Rust leaves implied facts out of it.

**B4.6. Trait impls.**
- An `impl`'s method may assume only the facts the trait's method gives, with the `impl`'s types in place. A method that needs more is rejected. Its own implied facts don't count beyond the trait's.
- Choosing an `impl` proves the facts its header implies, wherever it is chosen.

*Built:* a trait `impl`'s method knows the facts its header writes and its self type implies, and the facts the trait's method writes and implies, with the `impl`'s types in place of `Self` and the trait's parameters. The two signatures are lined up position by position; a lifetime of the trait's that lines up with none of the method's gives nothing. A fact the method writes that doesn't follow is reported (`` this `impl`'s method assumes `'b` outlives `'a`, which its trait's method doesn't give ``), and then assumed, so the body isn't blamed for it twice. A call to a member of an `impl`, and making one a value, proves what the header writes and what its self type implies. An `impl` chosen through a generic bound is proven where the bound is met: AIR matches an `impl` to a bound without lifetimes, which it doesn't know, and records which `impl` met each bound of a generic routine named by a path (`TypeTable::chosen`), with the `impl`s that met that `impl`'s own bounds in turn. A chosen `impl` is proven against the whole bound: its trait's arguments are those the routine's or the outer `impl`'s bound asks for, so `impl[T] From(T) for T` makes `U` and `T` in `U: From(T)` one type, even where no argument names `U`. The arguments of a trait object's traits and of supertraits are proven the same way (B4.9). MIR keeps the list with the routine. The borrow checker lays out the `impl`'s self type, each type parameter whose bound an `impl` met laid out as that `impl`'s, and proves what every header writes and the whole self type implies:
- at a call, against the type the call gives the parameter, with its lifetimes. So `run(p)`, with `run[T: Flush]`, `p: Pair('l, 's)` and `impl['a, 'b: 'a] Flush for Pair('a, 'b)`, needs `'s: 'l`, and so does `run(w)` with `w: Wrap(Pair('l, 's))` and `impl[T: Flush] Flush for Wrap(T)`;
- where a generic routine is made a value (B4.5): the parameter is that layout, its lifetimes fixed there, rather than one opaque variable, so `let f = run; f(p)` needs `'s: 'l` and no more.

Every place AIR chooses an `impl` records it the same way, and the borrow checker proves it against the type it was chosen for:
- a method's own type parameters, called as a method (`u.go(p)`) or by its path (`Unit::go(&u, p)`), and the `impl` the method belongs to, with the `impl`s its header's bounds needed (`w.go()`, with `impl[T: Flush] Wrap(T)`);
- a trait's member called by path, `Flush::flush(p)`, and the lang items behind `for` (`IntoIterator::into_iter`, `Iterator::next`) and `?`: the `impl` chosen for `Self`. The call is checked as a call to that `impl`'s member of the same name, so its signature, not the trait's, relates the arguments and the result;
- an operator (`-p`, `p[i]`, `a + b`, `a += b`, comparisons): the `impl` chosen for the receiver's type, by value or behind its references, which, like an argument, may be seen at a subtype;
- a bound's supertraits: meeting `T: Sub` also chooses `Base`'s `impl` for `T`, since the body may call `Base`'s members.

**`Drop`.** A value is dropped wherever it ends, including inside code generic over it, where nothing can prove a header. So a `Drop` impl's header must follow from its self type, as Rust's E0367 requires: `impl['a, 'b: 'a] Drop for Two('a, 'b)` is rejected (`` this `Drop` impl assumes `'b` outlives `'a`, which its type doesn't imply ``) unless `Two('a, 'b)` implies `'b: 'a`, as a field `&'a &'b i64` does. Its `drop` method knows the header, which then holds at every drop.

**No proof needed.**
- The computed markers (`Sized`, `Plain`, `Owned`, `Send`, `Sync`): only `core` writes their `impl`s (Q36.2), with no lifetime facts in their headers.
- `Copy`: a copy runs no code, so a fact in a `Copy` impl's header would guard nothing, so a `Copy` `impl` takes no header at all (Q45.7): `impl Copy for Pair {}` makes `Pair(T)` `Copy` for each instance whose fields are.
- An associated type reached through an `impl` (`T::Item`, `Self::Output`): a value of it comes from a call to a member of that `impl`, which proves the header.
- An associated const: reading `T::C` calls nothing, but the const's initializer is checked knowing no fact of the `impl`'s header, so its value relies on none.
- `as? dyn Trait` on `dynamic`: a `dynamic` value can't hold a borrowed lifetime (Q45.6), so an `impl` found for it at runtime has no lifetime of the caller's to prove. AIR enforces it where a value becomes a view: its type must be `Owned` (`` `H('a)` holds a reference, so it can't be seen as `dynamic` ``).
- A witness table across components: it is chosen statically, the same way, where the generic code is called.

**A coercion to `dyn Trait`.** `&p` seen as `&dyn Flush` chooses `Flush`'s `impl` for `p`'s type, and each supertrait's; AIR records them on the coerced expression. Once the type is erased nothing is left to prove the header, and a call through `dyn` needs no proof of its own, so the borrow checker proves each `impl`'s header at the coercion, against the coerced value's type: with `p: Pair('l, 's)` and `impl['a, 'b: 'a] Flush for Pair('a, 'b)`, the coercion is rejected unless `'s: 'l` is known. The trait's arguments the header writes are those of the object (B4.9). Beyond that, the coercion relates only the reference itself and makes every lifetime of the value outlive the object's bound. So an `impl` with no header fact asks nothing of `Pair`'s lifetimes, as in Rust. `d as? &P` on a trait object finds the type again only for an `Owned` `P` (AIR): the object erased `P`'s lifetimes, and `Owned` stands where Rust's `Any` asks for `'static`. This is separate from `as? dyn Trait` on `dynamic`, above.

A method whose trait could not be found keeps its own facts, as an inherent method does.

**B4.9. Trait arguments.** A trait object is laid out as its own lifetime bound, then each of its traits and their supertraits with its arguments (Q50):

- The bound is covariant and the arguments are invariant.
- `&'a dyn A` with no bound written is `&'a (dyn A + 'a)` (S41). Elsewhere an unwritten bound is elided as a routine value's capture bound is (Q45.5).
- Lifetimes elided in the arguments follow B4.2, as anywhere in a signature.
- The bound alone decides what `T: 'a` needs of a trait object; its arguments need nothing.
- A coercion makes every lifetime of the value outlive the bound, and proves each chosen `impl` with the object's arguments. Behind `&mut` the value is taken at exactly its own type, since a call can write into it.

A trait member's signature is generic over its trait's parameters. A call gives them the arguments of the trait it goes through: the receiver's, for a trait object, or else the bound of the generic parameter it was found on, the `impl`'s bounds included, and inside a closure the routine's around it. A bound asks for its supertraits with their arguments too, so an `impl` chosen for a supertrait is proven against them.

**B4.10. Associated types.** `I::Item` and `Self::Item` in a signature are what they mean there (Q55):

- A type the `impl` or a bound gives (`It[Item = &'a i64]`) is laid out as that type, with its lifetimes.
- One the body can't see into holds no region it can name, as a type parameter does, so `fn keep[I: It](x: I::Item) -> I::Item { x }` is accepted.
- A bound's constraint, `I: It[Item = &'a i64]`, its own or a supertrait's, holds at every call: a member's `Self::Item`, through a method or a path, and another routine's `J::Item` for this `I` are that type, with its lifetimes, as an argument as much as a result.
- At a call, the same base and name in the arguments and the result are the same type. What it holds may also be anything the other arguments and lifetimes of the call hold, since it comes from the `impl` for its base, which isn't followed.
- Whoever uses a routine with such a bound proves it: the type given for the parameter gives that `const` with those lifetimes, whether its own bound says so or its `impl` does (B0).
  *Not built:* where neither an argument nor the result is of the parameter's type, the constraint's lifetimes must borrow nothing.
  *Not built:* a routine made a value doesn't take a bound's constraint into account, and no trait object fixes one, since a trait with an associated `const` makes none.

**B4.7. Variance.** Computed from structure, as Rust computes it ([dev guide: variance](https://rustc-dev-guide.rust-lang.org/variance.html)), for each parameter of a type-building `fn`:

| Type | Variance |
| --- | --- |
| `&'a T` | covariant in `'a` and `T` |
| `&'a mut T` | covariant in `'a`, invariant in `T` |
| `fn(A) -> R`, `proc(A) -> R` | contravariant in `A`, covariant in `R` |
| `gc T`, `rc T`, `weak`, objects, `dynamic` | invariant: they can be written through any pointer (Q34.1) |
| `frozen gc T` | covariant: it never changes (Q34.2) |
| raw pointers | invariant |
| records, tuples, arrays, enums | each parameter's variance combined over the fields; a parameter used in no field is invariant |

**B4.8. Closures.** A closure's body is checked on its own:

- its captures' regions are universal regions for it;
- each fact it needs between them, and can't prove, is a **requirement** passed up and proven where the closure is made ([dev guide: closure constraints](https://rustc-dev-guide.rust-lang.org/borrow-check/region-inference/closure-constraints.html));
- a closure coerced to a routine type proves its requirements there (B0).

A `proc` closure's `&x` and `&mut x` captures are loans made where it is written. A `fn` closure copies plain data, so it holds references only if it copies one.

*Built:* a closure's body is checked before the body it is written in. Each capture is laid out as its type, read where the closure is made (a `&` or `&mut` capture as a reference to the place's type), with every region a universal region of its own, knowing what that layout implies; a capture whose type isn't known is one region. That one region of a capture must outlive another is a requirement, named by each region's position in its capture's layout, and where the closure is made it is proven between the regions at those positions in the captures' layouts there, or between all of them if the layouts don't line up. So `proc [out, y] || { out.push(y) }` needs only `y` to outlive what `out`'s vector holds. Its parameters' lifetimes are its callers', so one that must outlive a capture is still rejected, as in Rust. Its result is an ordinary local, and what flows into it goes with the closure value (Q48): a parameter its body returns is one lifetime with the result, whatever the closure's type says, and each region of a capture it returns must outlive every region a declared type's result holds, or a generic result, such as `U` in `f: proc() -> U`. So a closure that returns what its type leaves out is rejected where it is given that type, as Rust checks a closure's body against its signature. A closure's result can't borrow from what the closure holds by value, its captures included, or from its own locals: its type doesn't tie the result to the closure's life, so those end where its body returns. Requirements are proven where the closure is made, before any coercion, which covers B0's case of a closure coerced to a routine type.

## B5. The gc-effect rule

Step 3 (Q45.1), with Q34.1's rule as decided.

**B5.1. Gc loans and effects.** A **gc loan** is a loan whose place goes through a dereference of a `gc` or `rc` pointer that isn't `frozen`. A **gc effect** is any of:

- a call to a `proc`;
- a call through a `proc` routine value;
- a call to a `fn` that is given a `&mut` to data that isn't `Plain`, or a `proc`, and so acts as a `proc` (Q29, Q36.4, Q36.8);
- an object's method looked up at runtime (`call_prop`);
- a write through a `gc` or `rc` pointer, or a `&mut` borrow through one;
- `set_prop` and `delete_prop`;
- a drop of a value that isn't `Plain`.

Any other call to a `fn` is not a gc effect: a `fn` can't read `gc` (Q17).

A call to a **native routine of `core`** is none either, `fn` or `proc`, unless it takes a routine to call, as `catch` does. It runs no code of the program's and writes only what its arguments refer to, and a `&mut` it is given into an object was a gc effect where it was borrowed. So `v.push(gc Node{ .. })` on a `gc Vec(gc Node)` and `w.upgrade()` end no other loan. A native routine that dropped a value of the program's would run its `Drop`, so `core` has none.

**B5.2.** A gc effect is a deep write to every gc loan in scope: it conflicts with each one whose region contains the effect's point. This covers passing such a reference to a `proc`, since the argument's region contains the call. It is the same machinery as B2.3, with one more kind of access (Q37.2).

**B5.3.** References into a `frozen gc` object are not gc loans: its fields never change (Q34.2), so no gc effect ends one. The object may still be freed, so B5.5 applies.

**B5.4. A gc loan ends with its routine.** A gc loan still in scope where the body returns is an error: the reference has left through the result, a `&mut` parameter or a capture. The caller sees only a lifetime in a signature, not that the reference points into a `gc` object, so no gc effect there would end it. This is the design's rule that such a reference is frame-local ([References into `gc` objects](./design_note.md#references-into-gc-objects)). To hand out what is inside an object, return a copy, or the pointer. For a `gc` object B5.5 rejects it first; for an `rc` object this is the rule.

**B5.5. A reference into a `gc` object is a loan for one statement, which holds the object** (Q34.1, revised). `&g.x`, with `g: gc T` or `frozen gc T`, copies the pointer into a local of its own and borrows through that: `_h = copy g; _r = &_h.*.x`. The **hold** `_h` lives as a temporary does, to the end of the statement, and keeps the object alive until then, whatever `g` is set to and whenever the collector runs. A loan still in scope where its hold ends is an error.

- **Why it is held.** The collector looks inside a `Vec`'s buffer or a `Box` only for `gc` pointers, so a reference kept there doesn't keep its object alive. A short life alone isn't enough: in `f(Box::new(&make().x), gc P{ .. })` the second argument may run the collector while only the `Box` has the reference.
- **Why one statement.** A borrow has one hold, so it may not be made again while an earlier reference from it is in use, as in a loop that pushes `&g.x` to a `Vec`. A statement doesn't run twice before its temporaries end.
- **What is one statement.** As for temporaries: a `match` is one, arms included, so `match g.items.get(0) { Some(p) => .. }` works. What a desugaring binds (`for`'s iterator, `|>`'s `$`) holds as long as its binding, since the user wrote one expression.
- **An undeclared property** (`o.foo` on a `gc object`) is read as a reference into the object, so it follows the same rule.

**B5.6. A receiver in a `gc` object is borrowed after the arguments.** In `v.push(make())`, with `v: gc Vec(T)`, the hold is made first, then the arguments are evaluated, then `&mut _h.*` is taken. So an argument may be a gc effect, though it could change the very object: nothing is borrowed yet, and the hold says which object the method gets. This applies to an automatic `&self` or `&mut self` of an object or a field in one; a receiver behind something the object owns, which an argument could replace, is borrowed first as any other is (B2.6).

**B5.7. A borrow through a `frozen gc ref` lasts while the reference stays** (Q34.5). With `r: frozen gc ref T`, `&r.x` borrows `r.*`, whose fields never change, so it is no gc loan and takes no hold. It is a loan of `r` as a reference through a `Box` is of the `Box`: writing `r`, or `r` going out of scope, while the borrow is in use is an error, and nothing else ends it, so it may cross statements and `proc` calls and be kept in a `Vec`.

- **What keeps the object** is `r` itself, so MIR keeps a local borrowed through this way live for as long as the body runs.
- **Only a reference that nothing else can write.** `r` must be reached through nothing but references and other `frozen gc ref`s. Through a `gc`, `frozen gc` or `rc` pointer or a `gc ref` it is someone else's to replace or free, and the borrow is held for one statement (B5.5).
- **A `gc ref`** is borrowed through as a `gc` pointer is: B5.1 to B5.6 apply to it.

*Built* (`borrows/gc.rs`, holds in `build/hold.rs`), with these choices:

- **What is dereferenced.** A dereference of a type MIR doesn't know counts as one of a `gc` pointer, except the first of a temporary a borrow set, which is a reference. `weak`, `pinned` and `indirect` pointers count as `gc` and `rc` ones do.
- **A `&mut` through a `gc` or `rc` pointer is a gc effect**, as a write through one is: what it changes later is changed through a reference, not a `gc` pointer, so the borrow stands for the write. So `g.bump()`, with `proc bump(&mut self)`, ends every gc loan at the borrow of its receiver.
- **Two `gc` pointers may name one object**, so a read through one conflicts with a mutable gc loan through another, whatever locals the two places start at: `let m = &mut g.x; let r = &h.x; m.* = 2;` is rejected. A write through either is a gc effect, so it needs no such rule.
- **Which calls are to a `fn`:** a routine whose signature says `fn`, the member of the `impl` chosen for `Self` where one was (B4.6), and a routine value whose type is a `fn` type. A trait's `fn` member called through a bound counts as a `proc` if it takes `self` or `&mut self`, since an `impl` on data that isn't plain may make it one (Q35.4, Q36.8); only `&self` holds it to `fn`. An operator, `Type::[..]` and `Type::{ .. }` call a `proc` unless the `impl` chosen for them has only `fn` members. A call whose callee isn't known counts as a `proc`.
- **A `fn` given a `proc`** counts whether or not it calls it. AIR knows which parameters a `fn` calls from and MIR doesn't, so this rejects more than Q36.4 does. A generic value may hold a `proc`.
- **A capture in a closure's body** is typed from where the closure is made.
- **What is plain** is computed from structure as AIR computes `Plain`: no `gc` or `rc` pointer, object or `proc` value inside, and no header that gives `Plain` up. A type not known, or known only through its bounds, isn't plain. A drop is a gc effect only if it does something (B3.1): dropping a `gc` pointer doesn't, and dropping an `rc` pointer does.
- **The error** is reported at the effect, named for what the effect is: `` reference into a `gc` object used after a `proc` call ``, `` … after a `fn` call that acts as a `proc` ``, `` … after a write through a `gc` or `rc` pointer ``, `` … after a `&mut` borrow through a `gc` or `rc` pointer ``, `… after a change to an object's properties` and `… after a drop of a value that isn't plain`.

- **An undeclared property** (`o.foo` in an open object or view) is read as a `&dynamic` into the object, so the read is a gc loan too. The borrow checker names every rvalue when it looks for loans, so a new one that makes a reference can't be left out.
- **A reference kept in a `gc` object** and reborrowed there (`&g.r.*`, with `r: &'a T`) is a gc loan, though what it refers to is outside the object, so it can't leave its routine. Copying it out first (`g.r`) is accepted. That only rejects more.

*Tested* by every combination of where the pointer is held, how it is borrowed from and how the reference leaves (`tests/soundness/escape.rs` in `cyallo-run`): the checker must reject each one, and shadow mode must find each one that can be built unsound when run anyway. The fuzzer puts the same ones in its programs.

## Diagnostics

Rust's wording and labels, as moves already use (`` `v` is used after it was moved ``):

- `` cannot borrow `v` as mutable because it is also borrowed as shared ``
- `` cannot assign to `x` because it is borrowed ``
- `` `x` does not live long enough ``
- `lifetime may not live long enough`
- `` reference into a `gc` object used after a `proc` call ``, and the other gc effects (B5)
- `` reference into a `gc` or `rc` object can't leave the routine that made it ``, at the borrow (B5.4)
- `` reference into a `gc` object lasts only until the end of its statement ``, at the borrow (B5.5)

A lifetime error names the regions as Rust does: a written lifetime by its name, an elided one by its position among the parameters (`'1`, `'2`). Its variants: `` a text literal lives only as long as this body, so it can't outlive `'a` `` (B1.4), `` `'1` would have to outlive every lifetime: a `fn` or `proc` value here may borrow nothing `` (Q45.5), `this routine isn't general enough for its type` (B4.5), and `missing lifetime` (B4.2). It is shown at the code that made the one region outlive the other.

Each comes with three labels where they apply: where the loan was made, the conflicting access, and the loan's later use. *Built:* the error records all three (`MirError::Borrowed`'s `borrowed` and `later`), and is shown at the access, except "doesn't live long enough", which is shown at the borrow, as in Rust; the other two aren't drawn yet, as a move error's second place isn't. A place is named as written (`p.a`, `r.*`); one with no name is "a temporary value". Mutability (B2.5) is reported as `` `x` is assigned twice, but isn't declared `mut` ``, `` `p.a` can't be assigned: `p` isn't declared `mut` `` and `` `r.*` can't be assigned: it is behind a `&` reference ``.

## Assurance

Chosen with the rules (Q45.4):

1. **Known-hole suite.** Rust's soundness bugs in borrows, variance and lifetimes, ported to Cyallo as tests that must be rejected:
   - cve-rs and #25860;
   - #84591 and #100051 (implied facts through `impl` headers and projections);
   - two-phase misuse;
   - drop check;
   - closure requirements;
   - gc-effect cases.

   Beside them, a suite that must be accepted: NLL's problem cases #1 and #2, and `v.push(v.len())`. Each test names the rule it exercises. *Step 1's,* in `crates/cyallo-mir/tests/mir/borrows.rs`: conflicts, overlap, storage ends, closures, drop check, two-phase misuse and `mut`; and every body of `core` checks clean. *Step 2's,* in `crates/cyallo-mir/tests/mir/signatures.rs`: cve-rs and #25860 by a call, a routine value and a coercion; a body checked against its signature; written and implied facts; elision; variance from fields; Q45.5; closures and their requirements; an `impl`'s method held to its trait's facts (#84591). *Step 3's,* in `borrows.rs` too: each kind of gc effect (a `fn` acting as a `proc` among them), passing a reference into a `gc` object to a `proc`, two `gc` pointers to one object, and what is accepted: a `fn` call, passing one to a `fn`, a drop of plain data, and a `frozen gc` object. #100051's form needs a trait method whose signature names the `impl`'s lifetimes through `Self`, which the tests don't reach yet.
2. **Rules first.** This document. Each rule has an id; the code cites it, and a test names it.
3. **Runtime cross-check.** A debug mode of the interpreter that tracks loans as they run, in the manner of Miri's stacked borrows. Programs the checker accepts are fuzzed under it, and any violation it finds is a checker bug. It needs its own short design: MIR's loans have to reach the bytecode as debug instructions. It is built after step 1.
