//! The helper functions programs call, each with a signature of its own:
//! lifetimes tied to different parameters, bounds between them, generics,
//! a generic bound by a trait with a lifetime argument, and a trait object.
//!
//! A helper's definition is in a program only if the program calls it, so
//! one the checker rejects (a body that doesn't keep its signature) only
//! rejects the programs that call it. Those are in the menu on purpose:
//! a checker that wrongly lets one through is found by what its callers
//! do.

/// What every program starts with: `Vec`, `Option`, a record of two
/// numbers, a record that holds a reference, a trait with a lifetime in
/// its argument that the second implements, `churn`, which allocates `gc`
/// garbage so the collector runs, `change`, which writes to an object the
/// caller may hold a reference into, and what the routines of
/// [`escape`](super::escape) and the programs of [`keep`](super::keep)
/// use.
pub const START: &str = "use core::collections::Vec; use core::option::Option; use core::boxed::Box;
const Pair = record { a: i64, b: i64 };
fn Get(const T: type) -> constraint { trait { fn get(&self) -> T; } }
fn Holder('a) -> type { record { r: &'a i64 } }
impl['a] Get(&'a i64) for Holder('a) { fn get(&self) -> &'a i64 { self.r } }
impl Pair {
    fn a_ref(&self) -> &i64 { &self.a }
    fn a_mut(&mut self) -> &mut i64 { &mut self.a }
    fn take(&mut self, other: &i64) { self.b = other.*; }
}
proc churn() { let mut i: i64 = 0; while i < 64 { let g = gc Pair { a: i, b: i }; let w: weak gc Pair = g; i += 1; } }
proc change(g: gc Pair) { g.a = 9; }
const Keeper = record { p: gc Pair };
fn pair_part['a](p: &'a Pair) -> &'a i64 { &p.a }
proc made(a: i64) -> gc Pair { gc Pair { a: a, b: 4 } }
proc made_frozen(a: i64) -> frozen gc Pair { frozen gc Pair { a: a, b: 4 } }
fn unbox(b: Box(&i64), n: i64) -> i64 { b.get().*.* + n }
fn add(r: &i64, n: i64) -> i64 { r.* + n }
";

/// Allocates in the body it is in: no gc effect, but the collector may
/// run. Gives 1.
pub const ALLOCATE: &str = "{ let t = gc Pair { a: 100, b: 1 }; let w: weak gc Pair = t; t.b }";

/// How a call of a helper is written, and what it gives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// `f(&i64, &i64) -> &i64`
    IntRefs2,
    /// `f(&i64, &i64, bool) -> &i64`
    IntRefs2Bool,
    /// `f(&mut i64) -> &mut i64`
    MutToMut,
    /// `f(&mut i64, &mut i64)`
    Mut2,
    /// `f(&T) -> &T`, for a `T` the program picks.
    Same,
    /// `f(&T, &T, bool) -> &T`
    Same2Bool,
    /// `f(&Pair) -> &i64`
    PairA,
    /// `f(&mut Pair) -> &mut i64`
    PairBMut,
    /// `f(&Vec(i64)) -> Option(&i64)`
    VecFirst,
    /// `f(&mut Vec(i64), i64)`
    Store,
    /// `f(Vec(i64)) -> i64`
    Consume,
    /// `f(&mut Vec(&i64), &i64)`
    PushRef,
    /// `f(&Holder) -> &i64`
    OfHolder,
    /// `f(&Holder) -> &dyn Get(&i64)`
    Keep,
    /// `f(&i64) -> Holder`
    Hold,
    /// `f(&&i64) -> &i64`
    Inner,
    /// `f(&mut &i64, &mut &i64)`
    SwapRef,
    /// `p.f() -> &i64`, a method of `Pair`, `&self`
    MethodRef,
    /// `p.f() -> &mut i64`, `&mut self`
    MethodMut,
    /// `p.f(&i64)`, `&mut self`
    MethodTake,
    /// `f(fn |x, y| .., &i64, &i64) -> &i64`: a closure that gives back
    /// one of its two parameters
    FnTwo,
    /// `f(proc [r] || r) -> &i64`: a closure that holds a reference
    ProcRef,
    /// `f(proc [v] || v.len()) -> usize`: a closure that owns a `Vec`
    ProcVec,
    /// `f(fn || n) -> i64`: a closure that copied an `i64`
    FnCopy,
}

/// One helper: its name, its definition (none for a method, which `START`
/// has), and how it is called.
pub struct Helper {
    pub name: &'static str,
    pub def: &'static str,
    pub shape: Shape,
}

macro_rules! helper {
    ($shape:ident, $name:literal, $def:literal) => {
        Helper {
            name: $name,
            def: $def,
            shape: Shape::$shape,
        }
    };
}

/// Every helper, in the order selectors pick them.
pub const HELPERS: &[Helper] = &[
    helper!(
        IntRefs2,
        "pick_x",
        "fn pick_x['a, 'b](x: &'a i64, y: &'b i64) -> &'a i64 { x }"
    ),
    helper!(
        IntRefs2,
        "pick_y",
        "fn pick_y['a, 'b: 'a](x: &'a i64, y: &'b i64) -> &'a i64 { y }"
    ),
    helper!(
        IntRefs2,
        "pick_bad",
        "fn pick_bad['a, 'b](x: &'a i64, y: &'b i64) -> &'a i64 { y }"
    ),
    helper!(
        IntRefs2,
        "leak",
        "fn leak['a, 'b](x: &'a i64, y: &'b i64) -> &'b i64 { x }"
    ),
    helper!(
        IntRefs2Bool,
        "pick_one",
        "fn pick_one['a](x: &'a i64, y: &'a i64, c: bool) -> &'a i64 { if c { x } else { y } }"
    ),
    helper!(
        MutToMut,
        "reborrow",
        "fn reborrow['a](x: &'a mut i64) -> &'a mut i64 { x }"
    ),
    helper!(
        Mut2,
        "set2",
        "fn set2(x: &mut i64, y: &mut i64) { x.* = 1; y.* = 2; }"
    ),
    helper!(Same, "refid", "fn refid['a, T](x: &'a T) -> &'a T { x }"),
    helper!(
        Same2Bool,
        "choose",
        "fn choose['a, T](x: &'a T, y: &'a T, c: bool) -> &'a T { if c { x } else { y } }"
    ),
    helper!(
        PairA,
        "pair_a",
        "fn pair_a['a](p: &'a Pair) -> &'a i64 { &p.a }"
    ),
    helper!(
        PairBMut,
        "pair_b_mut",
        "fn pair_b_mut['a](p: &'a mut Pair) -> &'a mut i64 { &mut p.b }"
    ),
    helper!(
        VecFirst,
        "first",
        "fn first['a](v: &'a Vec(i64)) -> Option(&'a i64) { v.get(0usize) }"
    ),
    helper!(
        Store,
        "store",
        "fn store(v: &mut Vec(i64), k: i64) { v.push(k); }"
    ),
    helper!(
        Consume,
        "consume",
        "fn consume(v: Vec(i64)) -> i64 { let n: i64 = v.len().truncate_into(); n }"
    ),
    helper!(
        PushRef,
        "push_ref",
        "fn push_ref['a](v: &mut Vec(&'a i64), x: &'a i64) { v.push(x); }"
    ),
    helper!(
        OfHolder,
        "read_get",
        "fn read_get['a, T: Get(&'a i64)](t: &T) -> &'a i64 { t.get() }"
    ),
    helper!(
        OfHolder,
        "read_dyn",
        "fn read_dyn['x](g: &dyn Get(&'x i64)) -> &'x i64 { g.get() }"
    ),
    helper!(
        OfHolder,
        "read_short",
        "fn read_short['a, 'b: 'a](g: &'a Holder('b)) -> &'a i64 { g.r }"
    ),
    helper!(
        OfHolder,
        "read_long",
        "fn read_long['a, 'b](g: &'a Holder('b)) -> &'b i64 { g.r }"
    ),
    helper!(
        Keep,
        "keep",
        "fn keep['a, 'b](p: &'a Holder('b)) -> &'a (dyn Get(&'b i64) + 'b) { p }"
    ),
    helper!(
        Keep,
        "lose",
        "fn lose['a, 'b, 'c](p: &'a Holder('b)) -> &'a (dyn Get(&'b i64) + 'c) { p }"
    ),
    helper!(
        Hold,
        "hold",
        "fn hold['a](x: &'a i64) -> Holder('a) { Holder { r: x } }"
    ),
    helper!(
        Inner,
        "inner",
        "fn inner['a, 'b](x: &'a &'b i64) -> &'a i64 { x.* }"
    ),
    helper!(
        Inner,
        "inner_long",
        "fn inner_long['a, 'b](x: &'a &'b i64) -> &'b i64 { x.* }"
    ),
    helper!(MethodRef, "a_ref", ""),
    helper!(MethodMut, "a_mut", ""),
    helper!(MethodTake, "take", ""),
    helper!(
        FnTwo,
        "apply_fn",
        "fn apply_fn['a](f: fn(&'a i64, &i64) -> &'a i64, x: &'a i64, y: &i64) -> &'a i64 { f(x, y) }"
    ),
    helper!(
        ProcRef,
        "apply_proc",
        "proc apply_proc['a](f: proc() -> &'a i64) -> &'a i64 { f() }"
    ),
    helper!(
        ProcRef,
        "apply_gen",
        "proc apply_gen[U](f: proc() -> U) -> U { f() }"
    ),
    helper!(
        ProcVec,
        "run_vec",
        "proc run_vec(f: proc() -> usize) -> usize { f() }"
    ),
    helper!(
        FnCopy,
        "apply_copy",
        "fn apply_copy(f: fn() -> i64) -> i64 { f() }"
    ),
    helper!(
        SwapRef,
        "swap_ref",
        "fn swap_ref['a](a: &mut &'a i64, b: &mut &'a i64) { let t = a.*; a.* = b.*; b.* = t; }"
    ),
];
