//! The programs the fuzzer makes: statements over typed variables.
//!
//! A statement says what to do and picks what to do it with by a *selector*,
//! a small number that [`render`](super::render) turns into one of the
//! variables or expressions in scope there, by its position among them. So
//! every program is well typed however it is made or shrunk, and a failure
//! shrinks to fewer statements and smaller selectors, which read as
//! "the first thing in scope".
//!
//! Nothing here knows what the borrow checker accepts. The statements
//! borrow, reborrow, move, reassign and use at random, and the checker
//! decides which programs are to be run.

use proptest::prelude::*;

/// Picks one of the things in scope.
pub type Sel = u8;

/// How many statements a body has, at most, and how deeply they nest.
const MIN_STATEMENTS: usize = 4;
const MAX_STATEMENTS: usize = 16;
const MAX_NESTING: u32 = 3;

/// One statement of `main`'s body.
#[derive(Clone, Debug)]
pub enum Stmt {
    /// `let mut x: i64 = k;`
    LetInt(i8),
    /// `let mut p = Pair { a, b };`
    LetPair(i8, i8),
    /// A `Vec(i64)` with these items.
    LetVec(Vec<i8>),
    /// An empty `Vec(&i64)`.
    LetVecRef,
    /// A `Holder` of a shared reference to an `i64`.
    LetHolder(Sel),
    /// `let mut r = &x;`, `&mut x`, a field's, or a reborrow of a reference
    /// in scope: of the kind `to` picks.
    LetRef { mutable: bool, to: Sel, from: Sel },
    /// `let w = x;`
    Move(Sel),
    /// `r = &y;`: a reference variable takes a new value.
    Reassign { var: Sel, from: Sel },
    /// `h.r = &y;`
    SetHolder { var: Sel, from: Sel },
    /// `acc += <an i64 in scope>;`
    Read(Sel),
    /// `x = k;`, or through a `&mut`.
    Write { dst: Sel, k: i8 },
    /// `v.push(k);`
    Push { vec: Sel, k: i8 },
    /// `vs.push(&x);`
    PushRef { vec: Sel, from: Sel },
    /// `acc += v.len();`
    Len(Sel),
    /// `match v.get(0) { Some(p) => acc += p.*, None => {} }`
    Get(Sel),
    /// `match v.pop() { .. }`
    Pop(Sel),
    /// A call of a helper function, whose signature the helper picks.
    Call { helper: Sel, args: [Sel; 3] },
    /// `let d: &dyn Get(&i64) = &h; let r = d.get();`
    Dyn(Sel),
    /// `let f = proc [r] || r;`: a closure that holds a reference.
    LetClosure(Sel),
    /// `let r = f();`: calls a closure made by `LetClosure`, once.
    CallClosure(Sel),
    /// `{ .. }`
    Block(Vec<Stmt>),
    /// `if c { .. } else { .. }`
    If(Sel, Vec<Stmt>, Vec<Stmt>),
    /// A loop that runs this many times.
    Loop(u8, Vec<Stmt>),
    /// `let mut g = gc Pair { a, b };`: an object the collector traces
    /// (Q60).
    LetGc(i8, i8),
    /// `let mut f = frozen gc Pair { a, b };`
    LetFrozen(i8, i8),
    /// `match &g.a { r => { .. } }`: a reference into a `gc` object, which
    /// may only be bound so (B5.5), in use while the body runs.
    Lend {
        mutable: bool,
        whole: bool,
        from: Sel,
        body: Vec<Stmt>,
    },
    /// `acc += unbox(Box::new(&made(k).a), ..);`: nothing but the
    /// reference, in heap memory, holds the object while the second
    /// argument allocates.
    LendBoxed { frozen: bool, k: i8 },
    /// `g = h;`: a `gc` variable points elsewhere, so what it pointed to
    /// may be garbage, unless a reference into it holds it.
    GcAssign { var: Sel, from: Sel },
    /// `let w: weak gc Pair = g;`
    LetWeak(Sel),
    /// `match w.upgrade() { Some(g) => acc += g.a, None => {} }`
    Upgrade(Sel),
    /// `change(g);`: writes to the object `g` points to, in a routine of
    /// its own, so nothing here says which object changed.
    Change(Sel),
    /// A call of a routine or closure that lets a reference into a `gc`
    /// object out, the one [`Escape::nth`](super::escape::Escape::nth)
    /// gives for `which`. The checker must reject it.
    Escape { which: u16, from: Sel },
    /// `let mut v: gc Vec(i64) = gc Vec::new();` with these items: a
    /// buffer that is freed when a push outgrows it, whoever holds a
    /// reference into it.
    LetGcVec(Vec<i8>),
    /// `let mut v: gc Vec(gc Pair) = gc Vec::new();` with this object, or
    /// a new one, in it: a buffer that is itself collected.
    LetGcPairs(Sel),
    /// `v = w;`, two `gc Vec(i64)`s.
    GcVecAssign { var: Sel, from: Sel },
    /// `match v.get(0) { Some(r) => { .. } }`: a reference into a `Vec`'s
    /// buffer, on the `gc` heap or not, in use while the body runs.
    LendItem { vec: Sel, body: Vec<Stmt> },
    /// `v.push(made(k));`: the item is made by a call, which may do
    /// anything to `v`.
    PushPair { vec: Sel, k: i8 },
    /// `match v.pop() { Some(g) => { .. } }`: the object, held by nothing
    /// but the variable.
    PopPair { vec: Sel, body: Vec<Stmt> },
    /// `churn();`: allocates what nothing holds, so the collector runs.
    Churn,
}

/// A program: the body of `main`.
#[derive(Clone, Debug)]
pub struct Program {
    pub body: Vec<Stmt>,
}

/// A selector. Small ones are likelier, and a small one picks what was
/// made last, so statements work on the same few variables and conflict.
fn sel() -> impl Strategy<Value = Sel> {
    prop_oneof![
        6 => 0..2u8,
        3 => 0..4u8,
        1 => any::<Sel>(),
    ]
}

/// A small number to compute with.
fn small() -> impl Strategy<Value = i8> {
    -9i8..=9
}

/// A statement that holds no others.
fn leaf() -> impl Strategy<Value = Stmt> {
    prop_oneof![
        3 => small().prop_map(Stmt::LetInt),
        2 => (small(), small()).prop_map(|(a, b)| Stmt::LetPair(a, b)),
        2 => prop::collection::vec(small(), 0..3).prop_map(Stmt::LetVec),
        1 => Just(Stmt::LetVecRef),
        2 => sel().prop_map(Stmt::LetHolder),
        12 => (any::<bool>(), sel(), sel())
            .prop_map(|(mutable, to, from)| Stmt::LetRef { mutable, to, from }),
        2 => sel().prop_map(Stmt::Move),
        5 => (sel(), sel()).prop_map(|(var, from)| Stmt::Reassign { var, from }),
        2 => (sel(), sel()).prop_map(|(var, from)| Stmt::SetHolder { var, from }),
        8 => sel().prop_map(Stmt::Read),
        6 => (sel(), small()).prop_map(|(dst, k)| Stmt::Write { dst, k }),
        2 => (sel(), small()).prop_map(|(vec, k)| Stmt::Push { vec, k }),
        2 => (sel(), sel()).prop_map(|(vec, from)| Stmt::PushRef { vec, from }),
        1 => sel().prop_map(Stmt::Len),
        2 => sel().prop_map(Stmt::Get),
        1 => sel().prop_map(Stmt::Pop),
        8 => (sel(), [sel(), sel(), sel()]).prop_map(|(helper, args)| Stmt::Call { helper, args }),
        2 => sel().prop_map(Stmt::Dyn),
        3 => sel().prop_map(Stmt::LetClosure),
        3 => sel().prop_map(Stmt::CallClosure),
        3 => (small(), small()).prop_map(|(a, b)| Stmt::LetGc(a, b)),
        1 => (small(), small()).prop_map(|(a, b)| Stmt::LetFrozen(a, b)),
        1 => (any::<bool>(), small()).prop_map(|(frozen, k)| Stmt::LendBoxed { frozen, k }),
        2 => (sel(), sel()).prop_map(|(var, from)| Stmt::GcAssign { var, from }),
        1 => sel().prop_map(Stmt::LetWeak),
        1 => sel().prop_map(Stmt::Upgrade),
        2 => sel().prop_map(Stmt::Change),
        1 => (any::<u16>(), sel()).prop_map(|(which, from)| Stmt::Escape { which, from }),
        2 => prop::collection::vec(small(), 0..5).prop_map(Stmt::LetGcVec),
        2 => sel().prop_map(Stmt::LetGcPairs),
        1 => (sel(), sel()).prop_map(|(var, from)| Stmt::GcVecAssign { var, from }),
        2 => (sel(), small()).prop_map(|(vec, k)| Stmt::PushPair { vec, k }),
        2 => Just(Stmt::Churn),
    ]
}

/// A statement that may hold others, as deep as `depth` more allows.
fn stmt(depth: u32) -> BoxedStrategy<Stmt> {
    if depth == 0 {
        return leaf().boxed();
    }
    let body = || prop::collection::vec(stmt(depth - 1), 1..4);
    prop_oneof![
        12 => leaf(),
        1 => body().prop_map(Stmt::Block),
        1 => (sel(), body(), body()).prop_map(|(c, a, b)| Stmt::If(c, a, b)),
        1 => (1u8..=3, body()).prop_map(|(n, b)| Stmt::Loop(n, b)),
        2 => (any::<bool>(), any::<bool>(), sel(), body())
            .prop_map(|(mutable, whole, from, body)| Stmt::Lend { mutable, whole, from, body }),
        2 => (sel(), body()).prop_map(|(vec, body)| Stmt::LendItem { vec, body }),
        1 => (sel(), body()).prop_map(|(vec, body)| Stmt::PopPair { vec, body }),
    ]
    .boxed()
}

/// Programs.
pub fn program() -> impl Strategy<Value = Program> {
    prop::collection::vec(stmt(MAX_NESTING), MIN_STATEMENTS..MAX_STATEMENTS)
        .prop_map(|body| Program { body })
}
