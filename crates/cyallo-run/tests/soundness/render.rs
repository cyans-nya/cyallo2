//! Writing a [`Program`] as source: each selector becomes one of the
//! variables or expressions in scope, so what is written always types.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use super::escape::Escape;
use super::prelude::{HELPERS, START, Shape};
use super::program::{Program, Sel, Stmt};

/// What a reference points to, or what a variable holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pointee {
    Int,
    Pair,
    Vec,
    VecRef,
    Holder,
    /// A `&i64` itself: a reference to a reference.
    IntRef,
}

/// What a reference can point to, in the order a selector picks.
const POINTEES: [Pointee; 6] = [
    Pointee::Int,
    Pointee::Pair,
    Pointee::Vec,
    Pointee::VecRef,
    Pointee::Holder,
    Pointee::IntRef,
];

/// A variable's type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ty {
    /// A value of its own.
    Own(Pointee),
    /// A reference, mutable or not.
    Ref { mutable: bool, to: Pointee },
    /// A `proc` closure that gives back a reference to an `i64`.
    Closure,
    /// `gc Pair`.
    Gc,
    /// `frozen gc Pair`.
    Frozen,
    /// `weak gc Pair`.
    Weak,
    /// `gc Vec(i64)`.
    GcVec,
    /// `gc Vec(gc Pair)`.
    GcPairs,
}

#[derive(Debug)]
struct Var {
    name: String,
    ty: Ty,
    moved: bool,
}

/// The variables in scope, and what is written so far.
struct Env {
    vars: Vec<Var>,
    next: usize,
    /// What a move may not take from: variables made before the loop
    /// being written, which would be moved again by its next round.
    movable_from: usize,
    helpers: BTreeSet<&'static str>,
    /// The definitions of the escaping routines called.
    escapes: BTreeSet<String>,
    out: String,
}

/// The source of `program`.
pub fn render(program: &Program) -> String {
    let mut env = Env {
        vars: Vec::new(),
        next: 0,
        movable_from: 0,
        helpers: BTreeSet::new(),
        escapes: BTreeSet::new(),
        out: String::new(),
    };
    env.preamble();
    env.block(&program.body);
    let mut source = String::from(START);
    for helper in HELPERS
        .iter()
        .filter(|h| !h.def.is_empty() && env.helpers.contains(h.name))
    {
        source.push_str(helper.def);
        source.push('\n');
    }
    source.extend(env.escapes);
    let _ = write!(
        source,
        "proc main() -> i64 {{\nlet mut acc: i64 = 0;\n{}acc\n}}\n",
        env.out
    );
    source
}

/// Picks among `items` by a selector: 0 is the last, the one made last.
fn pick<T>(items: &[T], sel: Sel) -> Option<&T> {
    let last = items.len().checked_sub(1)?;
    Some(&items[last - usize::from(sel) % items.len()])
}

impl Env {
    /// A variable of each kind to begin with, so a statement has something
    /// to work on, and a `Holder` that borrows one of the numbers.
    fn preamble(&mut self) {
        let lines = [
            ("let mut n1: i64 = 1;", "n1", Ty::Own(Pointee::Int)),
            ("let mut n2: i64 = 2;", "n2", Ty::Own(Pointee::Int)),
            (
                "let mut p1 = Pair { a: 3, b: 4 };",
                "p1",
                Ty::Own(Pointee::Pair),
            ),
            (
                "let mut l1: Vec(i64) = Vec::new(); l1.push(5);",
                "l1",
                Ty::Own(Pointee::Vec),
            ),
            (
                "let mut s1: Vec(&i64) = Vec::new();",
                "s1",
                Ty::Own(Pointee::VecRef),
            ),
            (
                "let mut h1 = Holder { r: &n1 };",
                "h1",
                Ty::Own(Pointee::Holder),
            ),
        ];
        for (line, name, ty) in lines {
            let _ = writeln!(self.out, "{line}");
            self.declare(name.to_owned(), ty);
        }
    }

    /// A name no variable has.
    fn fresh(&mut self) -> String {
        self.next += 1;
        format!("v{}", self.next)
    }

    /// Declares a variable.
    fn declare(&mut self, name: String, ty: Ty) {
        self.vars.push(Var {
            name,
            ty,
            moved: false,
        });
    }

    /// The variables not moved out of.
    fn live(&self) -> impl Iterator<Item = &Var> {
        self.vars.iter().filter(|v| !v.moved)
    }

    /// Writes `statements` in a scope of their own.
    fn scoped(&mut self, statements: &[Stmt], loop_floor: bool) {
        let (mark, floor) = (self.vars.len(), self.movable_from);
        if loop_floor {
            self.movable_from = mark;
        }
        self.block(statements);
        self.vars.truncate(mark);
        self.movable_from = floor;
    }

    fn block(&mut self, statements: &[Stmt]) {
        for statement in statements {
            self.statement(statement);
        }
    }

    /// Expressions that are a reference to a `to`, mutable if asked: a new
    /// borrow of what is in scope, or a reference in scope, reborrowed.
    fn refs(&self, mutable: bool, to: Pointee) -> Vec<String> {
        let borrow = if mutable { "&mut " } else { "&" };
        let mut found = Vec::new();
        for var in self.live() {
            let name = &var.name;
            match var.ty {
                Ty::Own(p) if p == to => found.push(format!("{borrow}{name}")),
                Ty::Own(Pointee::Pair) if to == Pointee::Int => {
                    found.push(format!("{borrow}{name}.a"));
                    found.push(format!("{borrow}{name}.b"));
                }
                Ty::Ref {
                    mutable: false,
                    to: Pointee::Int,
                } if to == Pointee::IntRef => {
                    found.push(format!("{borrow}{name}"));
                }
                Ty::Ref { mutable: m, to: p } if p == to && (m || !mutable) => {
                    if m {
                        found.push(format!("{borrow}{name}.*"));
                    } else {
                        found.push(name.clone());
                    }
                }
                Ty::Ref {
                    mutable: m,
                    to: Pointee::Pair,
                } if to == Pointee::Int && (m || !mutable) => {
                    found.push(format!("{borrow}{name}.*.a"));
                }
                // A reference into a `gc` object: it ends with its statement
                // (B5.5), and at the next gc effect (B5.2).
                Ty::Gc if to == Pointee::Int => {
                    found.push(format!("{borrow}{name}.a"));
                    found.push(format!("{borrow}{name}.b"));
                }
                Ty::Gc if to == Pointee::Pair => found.push(format!("{borrow}{name}.*")),
                Ty::GcVec if to == Pointee::Vec => found.push(format!("{borrow}{name}.*")),
                Ty::Frozen if to == Pointee::Int && !mutable => found.push(format!("&{name}.a")),
                Ty::Frozen if to == Pointee::Pair && !mutable => found.push(format!("&{name}.*")),
                _ => {}
            }
        }
        found
    }

    /// The names of the variables that are a shared reference to an `i64`.
    fn shared_ints(&self) -> Vec<String> {
        self.live()
            .filter(|v| {
                v.ty == Ty::Ref {
                    mutable: false,
                    to: Pointee::Int,
                }
            })
            .map(|v| v.name.clone())
            .collect()
    }

    /// An expression for a reference as picked.
    fn reference(&self, mutable: bool, to: Pointee, sel: Sel) -> Option<String> {
        pick(&self.refs(mutable, to), sel).cloned()
    }

    /// The `i64`s that can be read.
    fn ints(&self) -> Vec<String> {
        let mut found = Vec::new();
        for var in self.live() {
            let name = &var.name;
            match var.ty {
                Ty::Own(Pointee::Int) => found.push(name.clone()),
                Ty::Own(Pointee::Pair) => {
                    found.push(format!("{name}.a"));
                    found.push(format!("{name}.b"));
                }
                Ty::Own(Pointee::Holder) => found.push(format!("{name}.r.*")),
                Ty::Ref {
                    to: Pointee::Int, ..
                } => found.push(format!("{name}.*")),
                Ty::Ref {
                    to: Pointee::Pair, ..
                } => found.push(format!("{name}.*.a")),
                Ty::Ref {
                    to: Pointee::Holder,
                    ..
                } => found.push(format!("{name}.*.r.*")),
                Ty::Ref {
                    to: Pointee::IntRef,
                    ..
                } => found.push(format!("{name}.*.*")),
                Ty::Gc | Ty::Frozen => {
                    found.push(format!("{name}.a"));
                    found.push(format!("{name}.b"));
                }
                _ => {}
            }
        }
        found
    }

    /// The places an `i64` can be written to.
    fn int_places(&self) -> Vec<String> {
        let mut found = Vec::new();
        for var in self.live() {
            let name = &var.name;
            match var.ty {
                Ty::Own(Pointee::Int) => found.push(name.clone()),
                Ty::Own(Pointee::Pair) => found.push(format!("{name}.a")),
                Ty::Ref {
                    mutable: true,
                    to: Pointee::Int,
                } => found.push(format!("{name}.*")),
                Ty::Ref {
                    mutable: true,
                    to: Pointee::Pair,
                } => found.push(format!("{name}.*.b")),
                Ty::Gc => found.push(format!("{name}.b")),
                _ => {}
            }
        }
        found
    }

    /// The variables of a type, as a path that names a `Vec` of `to`, to
    /// call a method on: the variable, or the one it refers to.
    fn vecs(&self, to: Pointee, mutable: bool) -> Vec<String> {
        let mut found = Vec::new();
        for var in self.live() {
            match var.ty {
                Ty::Own(p) if p == to => found.push(var.name.clone()),
                Ty::GcVec if to == Pointee::Vec => found.push(var.name.clone()),
                Ty::Ref { mutable: m, to: p } if p == to && (m || !mutable) => {
                    found.push(format!("{}.*", var.name));
                }
                _ => {}
            }
        }
        found
    }

    /// Variables of a type that can be moved.
    fn owners(&self, to: Pointee) -> Vec<usize> {
        (self.movable_from..self.vars.len())
            .filter(|&i| !self.vars[i].moved && self.vars[i].ty == Ty::Own(to))
            .collect()
    }

    /// The names of the live variables of type `ty`.
    fn of(&self, ty: Ty) -> Vec<String> {
        self.live()
            .filter(|v| v.ty == ty)
            .map(|v| v.name.clone())
            .collect()
    }

    /// `acc += <expr>;`
    fn add(&mut self, expr: &str) {
        let _ = writeln!(self.out, "acc += {expr};");
    }

    fn statement(&mut self, statement: &Stmt) {
        match statement {
            Stmt::LetInt(k) => {
                let name = self.fresh();
                let _ = writeln!(self.out, "let mut {name}: i64 = {k};");
                self.declare(name, Ty::Own(Pointee::Int));
            }
            Stmt::LetPair(a, b) => {
                let name = self.fresh();
                let _ = writeln!(self.out, "let mut {name} = Pair {{ a: {a}, b: {b} }};");
                self.declare(name, Ty::Own(Pointee::Pair));
            }
            Stmt::LetVec(items) => {
                let name = self.fresh();
                let _ = writeln!(self.out, "let mut {name}: Vec(i64) = Vec::new();");
                for item in items {
                    let _ = writeln!(self.out, "{name}.push({item});");
                }
                self.declare(name, Ty::Own(Pointee::Vec));
            }
            Stmt::LetVecRef => {
                let name = self.fresh();
                let _ = writeln!(self.out, "let mut {name}: Vec(&i64) = Vec::new();");
                self.declare(name, Ty::Own(Pointee::VecRef));
            }
            Stmt::LetHolder(from) => {
                if let Some(r) = self.reference(false, Pointee::Int, *from) {
                    let name = self.fresh();
                    let _ = writeln!(self.out, "let mut {name} = Holder {{ r: {r} }};");
                    self.declare(name, Ty::Own(Pointee::Holder));
                }
            }
            Stmt::LetRef { mutable, to, from } => {
                let to = POINTEES[usize::from(*to) % POINTEES.len()];
                if let Some(r) = self.reference(*mutable, to, *from) {
                    let name = self.fresh();
                    let _ = writeln!(self.out, "let mut {name} = {r};");
                    self.declare(
                        name,
                        Ty::Ref {
                            mutable: *mutable,
                            to,
                        },
                    );
                }
            }
            Stmt::Move(from) => self.moves(*from),
            Stmt::Reassign { var, from } => {
                // What can be assigned a reference: a reference variable,
                // and what a `&mut &i64` variable refers to.
                let mut places = Vec::new();
                for v in self.live() {
                    if let Ty::Ref { mutable, to } = v.ty {
                        places.push((v.name.clone(), mutable, to));
                        if mutable && to == Pointee::IntRef {
                            places.push((format!("{}.*", v.name), false, Pointee::Int));
                        }
                    }
                }
                let Some((place, mutable, to)) = pick(&places, *var).cloned() else {
                    return;
                };
                if let Some(r) = self.reference(mutable, to, *from) {
                    let _ = writeln!(self.out, "{place} = {r};");
                }
            }
            Stmt::SetHolder { var, from } => {
                let holders = self.vecs(Pointee::Holder, true);
                if let (Some(h), Some(r)) = (
                    pick(&holders, *var).cloned(),
                    self.reference(false, Pointee::Int, *from),
                ) {
                    let _ = writeln!(self.out, "{h}.r = {r};");
                }
            }
            Stmt::Read(sel) => {
                if let Some(expr) = pick(&self.ints(), *sel).cloned() {
                    self.add(&expr);
                }
            }
            Stmt::Write { dst, k } => {
                if let Some(place) = pick(&self.int_places(), *dst).cloned() {
                    let _ = writeln!(self.out, "{place} = {k};");
                }
            }
            Stmt::Push { vec, k } => {
                if let Some(v) = pick(&self.vecs(Pointee::Vec, true), *vec).cloned() {
                    let _ = writeln!(self.out, "{v}.push({k});");
                }
            }
            Stmt::PushRef { vec, from } => {
                let vecs = self.vecs(Pointee::VecRef, true);
                if let (Some(v), Some(r)) = (
                    pick(&vecs, *vec).cloned(),
                    self.reference(false, Pointee::Int, *from),
                ) {
                    let _ = writeln!(self.out, "{v}.push({r});");
                }
            }
            Stmt::Len(sel) => {
                if let Some(v) = pick(&self.vecs(Pointee::Vec, false), *sel).cloned() {
                    let name = self.fresh();
                    let _ = writeln!(self.out, "let {name}: i64 = {v}.len().truncate_into();");
                    self.add(&name);
                }
            }
            Stmt::Get(sel) => {
                if let Some(v) = pick(&self.vecs(Pointee::Vec, false), *sel).cloned() {
                    let _ = writeln!(
                        self.out,
                        "match {v}.get(0usize) {{ Option::Some(p) => acc += p.*, Option::None => {{}} }}"
                    );
                }
            }
            Stmt::Pop(sel) => {
                // Both a `Vec(i64)` and a `Vec(&i64)` have items to take.
                let ints = self.vecs(Pointee::Vec, true);
                let refs = self.vecs(Pointee::VecRef, true);
                let (v, deref) = match (pick(&ints, *sel), pick(&refs, *sel)) {
                    (Some(v), _) if *sel % 2 == 0 => (v.clone(), ""),
                    (_, Some(v)) => (v.clone(), ".*"),
                    (Some(v), None) => (v.clone(), ""),
                    (None, None) => return,
                };
                let _ = writeln!(
                    self.out,
                    "match {v}.pop() {{ Option::Some(p) => acc += p{deref}, Option::None => {{}} }}"
                );
            }
            Stmt::Call { helper, args } => self.call(*helper, *args),
            Stmt::Dyn(sel) => {
                let holders = self.refs(false, Pointee::Holder);
                if let Some(h) = pick(&holders, *sel).cloned() {
                    let (d, r) = (self.fresh(), self.fresh());
                    let _ = writeln!(
                        self.out,
                        "let {d}: &dyn Get(&i64) = {h}; let mut {r} = {d}.get();"
                    );
                    self.declare(
                        r,
                        Ty::Ref {
                            mutable: false,
                            to: Pointee::Int,
                        },
                    );
                }
            }
            Stmt::LetClosure(sel) => {
                let shared = self.shared_ints();
                if let Some(r) = pick(&shared, *sel).cloned() {
                    let f = self.fresh();
                    let _ = writeln!(self.out, "let {f} = proc [{r}] || {r};");
                    self.declare(f, Ty::Closure);
                }
            }
            Stmt::CallClosure(sel) => {
                let closures: Vec<usize> = (0..self.vars.len())
                    .filter(|&i| self.vars[i].ty == Ty::Closure && !self.vars[i].moved)
                    .collect();
                if let Some(&i) = pick(&closures, *sel) {
                    self.vars[i].moved = true;
                    let (f, r) = (self.vars[i].name.clone(), self.fresh());
                    let _ = writeln!(self.out, "let mut {r} = {f}();");
                    self.declare(
                        r,
                        Ty::Ref {
                            mutable: false,
                            to: Pointee::Int,
                        },
                    );
                }
            }
            Stmt::Block(body) => {
                self.out.push_str("{\n");
                self.scoped(body, false);
                self.out.push_str("}\n");
            }
            Stmt::If(sel, then, otherwise) => {
                let _ = writeln!(self.out, "if acc < {} {{", i16::from(*sel % 8) - 2);
                self.scoped(then, false);
                self.out.push_str("} else {\n");
                self.scoped(otherwise, false);
                self.out.push_str("}\n");
            }
            Stmt::LetGc(a, b) => {
                let name = self.fresh();
                let _ = writeln!(self.out, "let mut {name} = gc Pair {{ a: {a}, b: {b} }};");
                self.declare(name, Ty::Gc);
            }
            Stmt::LetFrozen(a, b) => {
                let name = self.fresh();
                let _ = writeln!(
                    self.out,
                    "let mut {name} = frozen gc Pair {{ a: {a}, b: {b} }};"
                );
                self.declare(name, Ty::Frozen);
            }
            Stmt::Lend {
                mutable,
                whole,
                from,
                body,
            } => {
                let mut objects = self.of(Ty::Gc);
                if !mutable {
                    objects.extend(self.of(Ty::Frozen));
                }
                let Some(g) = pick(&objects, *from).cloned() else {
                    return;
                };
                let borrow = if *mutable { "&mut " } else { "&" };
                let (to, part) = if *whole {
                    (Pointee::Pair, "*")
                } else {
                    (Pointee::Int, "a")
                };
                let name = self.fresh();
                let _ = writeln!(self.out, "match {borrow}{g}.{part} {{ {name} => {{");
                // Declared for the body alone.
                let mark = self.vars.len();
                self.declare(
                    name,
                    Ty::Ref {
                        mutable: *mutable,
                        to,
                    },
                );
                self.scoped(body, false);
                self.vars.truncate(mark);
                self.out.push_str("} }\n");
            }
            Stmt::LendBoxed { frozen, k } => {
                let make = if *frozen { "made_frozen" } else { "made" };
                let allocate = super::prelude::ALLOCATE;
                self.add(&format!("unbox(Box::new(&{make}({k}).a), {allocate})"));
            }
            Stmt::GcAssign { var, from } => {
                let gcs = self.of(Ty::Gc);
                if let (Some(dst), Some(src)) = (pick(&gcs, *var), pick(&gcs, *from)) {
                    let _ = writeln!(self.out, "{dst} = {src};");
                }
            }
            Stmt::LetWeak(sel) => {
                if let Some(g) = pick(&self.of(Ty::Gc), *sel).cloned() {
                    let name = self.fresh();
                    let _ = writeln!(self.out, "let mut {name}: weak gc Pair = {g};");
                    self.declare(name, Ty::Weak);
                }
            }
            Stmt::Upgrade(sel) => {
                if let Some(w) = pick(&self.of(Ty::Weak), *sel).cloned() {
                    let _ = writeln!(
                        self.out,
                        "match {w}.upgrade() {{ Option::Some(g) => acc += g.a, Option::None => {{}} }}"
                    );
                }
            }
            Stmt::Change(sel) => {
                if let Some(g) = pick(&self.of(Ty::Gc), *sel).cloned() {
                    let _ = writeln!(self.out, "change({g});");
                }
            }
            Stmt::Escape { which, from } => {
                if let Some(g) = pick(&self.of(Ty::Gc), *from).cloned() {
                    let escape = Escape::nth(usize::from(*which));
                    let name = self.fresh();
                    let _ = writeln!(self.out, "{}", escape.statements(&g, &name));
                    self.escapes.extend(escape.definition());
                    self.declare(
                        name,
                        Ty::Ref {
                            mutable: false,
                            to: Pointee::Int,
                        },
                    );
                }
            }
            Stmt::LetGcVec(items) => {
                let name = self.fresh();
                let _ = writeln!(self.out, "let mut {name}: gc Vec(i64) = gc Vec::new();");
                for item in items {
                    let _ = writeln!(self.out, "{name}.push({item});");
                }
                self.declare(name, Ty::GcVec);
            }
            Stmt::LetGcPairs(from) => {
                let name = self.fresh();
                let first = pick(&self.of(Ty::Gc), *from)
                    .cloned()
                    .unwrap_or_else(|| "made(6)".to_owned());
                let _ = writeln!(
                    self.out,
                    "let mut {name}: gc Vec(gc Pair) = gc Vec::new(); {name}.push({first});"
                );
                self.declare(name, Ty::GcPairs);
            }
            Stmt::GcVecAssign { var, from } => {
                let vecs = self.of(Ty::GcVec);
                if let (Some(dst), Some(src)) = (pick(&vecs, *var), pick(&vecs, *from)) {
                    let _ = writeln!(self.out, "{dst} = {src};");
                }
            }
            Stmt::LendItem { vec, body } => {
                let Some(v) = pick(&self.vecs(Pointee::Vec, false), *vec).cloned() else {
                    return;
                };
                let name = self.fresh();
                let to = Ty::Ref {
                    mutable: false,
                    to: Pointee::Int,
                };
                self.arm(&format!("{v}.get(0usize)"), name, to, body);
            }
            Stmt::PushPair { vec, k } => {
                if let Some(v) = pick(&self.of(Ty::GcPairs), *vec).cloned() {
                    let _ = writeln!(self.out, "{v}.push(made({k}));");
                }
            }
            Stmt::PopPair { vec, body } => {
                let Some(v) = pick(&self.of(Ty::GcPairs), *vec).cloned() else {
                    return;
                };
                let name = self.fresh();
                self.arm(&format!("{v}.pop()"), name, Ty::Gc, body);
            }
            Stmt::Churn => self.out.push_str("churn();\n"),
            Stmt::Loop(times, body) => {
                let counter = self.fresh();
                let _ = writeln!(
                    self.out,
                    "let mut {counter}: i64 = 0;\nwhile {counter} < {times} {{"
                );
                self.scoped(body, true);
                let _ = writeln!(self.out, "{counter} += 1;\n}}");
            }
        }
    }

    /// `match option { Some(name) => { .. }, None => {} }`, with `name`, of
    /// type `ty`, in scope in the body alone.
    fn arm(&mut self, option: &str, name: String, ty: Ty, body: &[Stmt]) {
        let _ = writeln!(
            self.out,
            "match {option} {{ Option::None => {{}}, Option::Some({name}) => {{"
        );
        let mark = self.vars.len();
        self.declare(name, ty);
        self.scoped(body, false);
        self.vars.truncate(mark);
        self.out.push_str("} }\n");
    }

    /// `let w = x;`: a move of what isn't `Copy`, a copy of what is.
    fn moves(&mut self, from: Sel) {
        let all: Vec<usize> = POINTEES.iter().flat_map(|&p| self.owners(p)).collect();
        let Some(&i) = pick(&all, from) else { return };
        let (name, ty) = (self.vars[i].name.clone(), self.vars[i].ty);
        let new = self.fresh();
        let _ = writeln!(self.out, "let mut {new} = {name};");
        self.vars[i].moved = true;
        self.declare(new, ty);
    }

    /// A `Pair`, or a reference to one, to call a method on: a `&mut self`
    /// method needs a variable of its own or a `&mut`.
    fn receiver(&self, mutable: bool, sel: Sel) -> Option<String> {
        let found: Vec<String> = self
            .live()
            .filter_map(|v| match v.ty {
                Ty::Own(Pointee::Pair) => Some(v.name.clone()),
                Ty::Ref {
                    mutable: m,
                    to: Pointee::Pair,
                } if m || !mutable => Some(v.name.clone()),
                _ => None,
            })
            .collect();
        pick(&found, sel).cloned()
    }

    /// A call of the helper `sel` picks.
    fn call(&mut self, helper: Sel, args: [Sel; 3]) {
        let Some(helper) = pick(HELPERS, helper) else {
            return;
        };
        let [a, b, c] = args;
        let shared_int = |env: &Env, s| env.reference(false, Pointee::Int, s);
        let name = helper.name;
        // The result is bound to a variable of this type, or used up.
        let (call, result): (String, Option<Ty>) = match helper.shape {
            Shape::IntRefs2 => {
                let (Some(x), Some(y)) = (shared_int(self, a), shared_int(self, b)) else {
                    return;
                };
                (
                    format!("{name}({x}, {y})"),
                    Some(Ty::Ref {
                        mutable: false,
                        to: Pointee::Int,
                    }),
                )
            }
            Shape::IntRefs2Bool => {
                let (Some(x), Some(y)) = (shared_int(self, a), shared_int(self, b)) else {
                    return;
                };
                (
                    format!("{name}({x}, {y}, {})", c % 2 == 0),
                    Some(Ty::Ref {
                        mutable: false,
                        to: Pointee::Int,
                    }),
                )
            }
            Shape::MutToMut => {
                let Some(x) = self.reference(true, Pointee::Int, a) else {
                    return;
                };
                (
                    format!("{name}({x})"),
                    Some(Ty::Ref {
                        mutable: true,
                        to: Pointee::Int,
                    }),
                )
            }
            Shape::Mut2 => {
                let (Some(x), Some(y)) = (
                    self.reference(true, Pointee::Int, a),
                    self.reference(true, Pointee::Int, b),
                ) else {
                    return;
                };
                let _ = writeln!(self.out, "{name}({x}, {y});");
                self.helpers.insert(helper.name);
                return;
            }
            Shape::Same => {
                let to = POINTEES[usize::from(c) % POINTEES.len()];
                let Some(x) = self.reference(false, to, a) else {
                    return;
                };
                (format!("{name}({x})"), Some(Ty::Ref { mutable: false, to }))
            }
            Shape::Same2Bool => {
                let to = POINTEES[usize::from(c) % POINTEES.len()];
                let (Some(x), Some(y)) =
                    (self.reference(false, to, a), self.reference(false, to, b))
                else {
                    return;
                };
                (
                    format!("{name}({x}, {y}, {})", c % 3 == 0),
                    Some(Ty::Ref { mutable: false, to }),
                )
            }
            Shape::PairA => {
                let Some(x) = self.reference(false, Pointee::Pair, a) else {
                    return;
                };
                (
                    format!("{name}({x})"),
                    Some(Ty::Ref {
                        mutable: false,
                        to: Pointee::Int,
                    }),
                )
            }
            Shape::PairBMut => {
                let Some(x) = self.reference(true, Pointee::Pair, a) else {
                    return;
                };
                (
                    format!("{name}({x})"),
                    Some(Ty::Ref {
                        mutable: true,
                        to: Pointee::Int,
                    }),
                )
            }
            Shape::VecFirst => {
                let Some(x) = self.reference(false, Pointee::Vec, a) else {
                    return;
                };
                self.helpers.insert(helper.name);
                let _ = writeln!(
                    self.out,
                    "match {name}({x}) {{ Option::Some(p) => acc += p.*, Option::None => {{}} }}"
                );
                return;
            }
            Shape::Store => {
                let Some(x) = self.reference(true, Pointee::Vec, a) else {
                    return;
                };
                let _ = writeln!(self.out, "{name}({x}, {});", i16::from(b % 9));
                self.helpers.insert(helper.name);
                return;
            }
            Shape::Consume => {
                let owners = self.owners(Pointee::Vec);
                let Some(&i) = pick(&owners, a) else { return };
                self.vars[i].moved = true;
                let moved = self.vars[i].name.clone();
                self.helpers.insert(helper.name);
                let _ = writeln!(self.out, "acc += {name}({moved});");
                return;
            }
            Shape::PushRef => {
                let (Some(v), Some(x)) = (
                    self.reference(true, Pointee::VecRef, a),
                    shared_int(self, b),
                ) else {
                    return;
                };
                let _ = writeln!(self.out, "{name}({v}, {x});");
                self.helpers.insert(helper.name);
                return;
            }
            Shape::OfHolder => {
                let Some(x) = self.reference(false, Pointee::Holder, a) else {
                    return;
                };
                (
                    format!("{name}({x})"),
                    Some(Ty::Ref {
                        mutable: false,
                        to: Pointee::Int,
                    }),
                )
            }
            Shape::Keep => {
                let Some(x) = self.reference(false, Pointee::Holder, a) else {
                    return;
                };
                let (d, r) = (self.fresh(), self.fresh());
                self.helpers.insert(helper.name);
                let _ = writeln!(self.out, "let {d} = {name}({x}); let mut {r} = {d}.get();");
                self.declare(
                    r,
                    Ty::Ref {
                        mutable: false,
                        to: Pointee::Int,
                    },
                );
                return;
            }
            Shape::Hold => {
                let Some(x) = shared_int(self, a) else { return };
                (format!("{name}({x})"), Some(Ty::Own(Pointee::Holder)))
            }
            Shape::Inner => {
                let shared: Vec<&Var> = self
                    .live()
                    .filter(|v| {
                        v.ty == Ty::Ref {
                            mutable: false,
                            to: Pointee::Int,
                        }
                    })
                    .collect();
                let Some(v) = pick(&shared, a) else { return };
                (
                    format!("{name}(&{})", v.name),
                    Some(Ty::Ref {
                        mutable: false,
                        to: Pointee::Int,
                    }),
                )
            }
            Shape::MethodRef => {
                let Some(recv) = self.receiver(false, a) else {
                    return;
                };
                (
                    format!("{recv}.{name}()"),
                    Some(Ty::Ref {
                        mutable: false,
                        to: Pointee::Int,
                    }),
                )
            }
            Shape::MethodMut => {
                let Some(recv) = self.receiver(true, a) else {
                    return;
                };
                (
                    format!("{recv}.{name}()"),
                    Some(Ty::Ref {
                        mutable: true,
                        to: Pointee::Int,
                    }),
                )
            }
            Shape::MethodTake => {
                let (Some(recv), Some(x)) = (self.receiver(true, a), shared_int(self, b)) else {
                    return;
                };
                let _ = writeln!(self.out, "{recv}.{name}({x});");
                return;
            }
            Shape::FnTwo => {
                let (Some(x), Some(y)) = (shared_int(self, a), shared_int(self, b)) else {
                    return;
                };
                let keeps = if c % 2 == 0 { "x" } else { "y" };
                (
                    format!("{name}(fn |x: &i64, y: &i64| {keeps}, {x}, {y})"),
                    Some(Ty::Ref {
                        mutable: false,
                        to: Pointee::Int,
                    }),
                )
            }
            Shape::ProcRef => {
                let shared = self.shared_ints();
                let Some(r) = pick(&shared, a) else { return };
                (
                    format!("{name}(proc [{r}] || {r})"),
                    Some(Ty::Ref {
                        mutable: false,
                        to: Pointee::Int,
                    }),
                )
            }
            Shape::ProcVec => {
                let owners = self.owners(Pointee::Vec);
                let Some(&i) = pick(&owners, a) else { return };
                self.vars[i].moved = true;
                let moved = self.vars[i].name.clone();
                self.helpers.insert(helper.name);
                let _ = writeln!(
                    self.out,
                    "acc += {name}(proc [{moved}] || {moved}.len()).truncate_into();"
                );
                return;
            }
            Shape::FnCopy => {
                let ints: Vec<String> = self
                    .live()
                    .filter(|v| v.ty == Ty::Own(Pointee::Int))
                    .map(|v| v.name.clone())
                    .collect();
                let Some(n) = pick(&ints, a) else { return };
                self.helpers.insert(helper.name);
                let _ = writeln!(self.out, "acc += {name}(fn || {n});");
                return;
            }
            Shape::SwapRef => {
                let shared: Vec<&Var> = self
                    .live()
                    .filter(|v| {
                        v.ty == Ty::Ref {
                            mutable: false,
                            to: Pointee::Int,
                        }
                    })
                    .collect();
                let (Some(x), Some(y)) = (pick(&shared, a), pick(&shared, b)) else {
                    return;
                };
                let text = format!("{name}(&mut {}, &mut {});", x.name, y.name);
                self.out.push_str(&text);
                self.out.push('\n');
                self.helpers.insert(helper.name);
                return;
            }
        };
        self.helpers.insert(helper.name);
        if let Some(ty) = result {
            let new = self.fresh();
            let _ = writeln!(self.out, "let mut {new} = {call};");
            self.declare(new, ty);
        }
    }
}
