//! The programs of the gc model fuzzer: what the generator makes, and the
//! steps it is resolved to.
//!
//! As in the soundness fuzzer, an [`Op`] picks what it works on by a
//! selector, a position among the variables in scope of the kind it needs,
//! so every program types and shrinks well. [`resolve`] turns the ops into
//! [`Step`]s, which name variables; [`super::render`] writes the steps as
//! source, and [`super::model`] runs them.

use proptest::prelude::*;

/// Picks one of the variables in scope, the newest first.
pub type Sel = u8;

/// How many ops the body of a program has, and how deeply they nest.
const OPS: std::ops::Range<usize> = 6..40;
const MAX_NESTING: u32 = 3;

/// How many variables a called routine is given at most, besides the
/// newest node and the newest string.
const MORE_PARAMS: usize = 4;

/// The texts strings start from: none, ASCII, and characters of two, three
/// and four UTF-8 bytes, the last a surrogate pair in UTF-16.
pub const TEXTS: [&str; 5] = ["", "a", "h\u{e9}", "\u{65e5}\u{672c}", "\u{1f600}x"];

/// What a list holds: every shape in which a value can reach the `gc`
/// heap or own memory outside it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Elem {
    /// `gc Node`
    Node,
    /// `gc string`
    Str,
    /// `Option(gc Node)`
    Opt,
    /// `(i64, gc string)`
    Pair,
    /// `weak gc Node`
    Weak,
    /// `weak gc string`
    WeakStr,
    /// `Vec(i64)`
    Ints,
    /// `Box(weak gc Node)`
    Boxed,
    /// `rc Cell`, whose fields are weak
    Cell,
    /// `Box(Vec(i64))`: nothing the collector looks for
    BoxedInts,
    /// `rc Bag`, which holds a `Vec(i64)`: the same
    Bag,
}

pub const ELEMS: [Elem; 11] = [
    Elem::Node,
    Elem::Str,
    Elem::Opt,
    Elem::Pair,
    Elem::Weak,
    Elem::WeakStr,
    Elem::Ints,
    Elem::Boxed,
    Elem::Cell,
    Elem::BoxedInts,
    Elem::Bag,
];

/// What a variable holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Node,
    Str,
    Weak,
    WeakStr,
    /// `gc Vec(E)`
    List(Elem),
    /// `Vec(E)`, outside the `gc` heap: of what may be there.
    Plain(Elem),
}

impl Kind {
    /// True if the variable keeps an object alive.
    pub fn is_strong(self) -> bool {
        matches!(self, Self::Node | Self::Str | Self::List(_))
    }
}

/// An op, before its selectors are resolved.
#[derive(Clone, Debug)]
pub enum Op {
    NewNode {
        name: Sel,
        next: Option<Sel>,
        kept: bool,
    },
    NewStr {
        text: Sel,
        kept: bool,
    },
    Join {
        a: Sel,
        b: Sel,
        kept: bool,
    },
    Recode {
        from: Sel,
        kept: bool,
    },
    NewList {
        elem: Sel,
        kept: bool,
    },
    NewPlain(Sel),
    /// Another variable for the same object, of the kind `kind` picks.
    Copy {
        kind: Sel,
        from: Sel,
        kept: bool,
    },
    /// A variable takes another's object, and its own may be garbage.
    Assign {
        kind: Sel,
        var: Sel,
        from: Sel,
    },
    Next {
        node: Sel,
        kept: bool,
    },
    Kids {
        node: Sel,
        kept: bool,
    },
    SetNext {
        node: Sel,
        to: Option<Sel>,
    },
    SetName {
        node: Sel,
        to: Sel,
    },
    SetKids {
        node: Sel,
        to: Sel,
    },
    SetWeaks {
        node: Sel,
        to: Sel,
        len: u8,
    },
    SetInts {
        node: Sel,
        len: u8,
    },
    /// `list.push(..)` on the list `list` picks: a variable's or a field's.
    Push {
        list: Sel,
        with: Sel,
        or: Sel,
        k: u8,
    },
    /// `list.push(node(..))`: the item is made by a call that may collect.
    PushNew {
        list: Sel,
        name: Sel,
    },
    Pop(Sel),
    Get {
        list: Sel,
        at: u8,
    },
    PushInt {
        node: Sel,
        k: u8,
    },
    Grow {
        list: Sel,
        name: Sel,
        by: u8,
    },
    GrowStrings {
        list: Sel,
        with: Sel,
        by: u8,
    },
    NewWeak(Sel),
    NewWeakStr(Sel),
    Show {
        kind: Sel,
        var: Sel,
    },
    Eq(Sel, Sel),
    Churn,
    /// An object that owns a `Vec` and may stay in its frame.
    Local(u8),
    /// A record passed by address, as it has an array, whose parts nothing else holds,
    /// is given back by one routine and given to another.
    Bundle {
        node: Sel,
        text: Sel,
    },
    Block(Vec<Op>),
    If(Sel, Vec<Op>, Vec<Op>),
    Loop(u8, Vec<Op>),
    /// A routine of its own runs these, given variables from here, and
    /// gives back a node.
    Call {
        body: Vec<Op>,
        gives: Sel,
        kept: bool,
    },
}

/// A variable, by number.
pub type VarId = usize;

/// A value made to go into a list.
#[derive(Clone, Copy, Debug)]
pub enum Item {
    Node(VarId),
    Str(VarId),
    Opt(Option<VarId>),
    Pair(i64, VarId),
    Weak(VarId),
    WeakStr(VarId),
    Ints(i64),
    Boxed(VarId),
    Cell(VarId, VarId),
    BoxedInts(i64),
    Bag(i64),
}

/// A list to work on.
#[derive(Clone, Copy, Debug)]
pub enum Place {
    Var(VarId, Elem),
    /// `n.kids`
    Kids(VarId),
    /// `n.weaks`
    Weaks(VarId),
}

impl Place {
    pub fn elem(self) -> Elem {
        match self {
            Self::Var(_, elem) => elem,
            Self::Kids(_) => Elem::Node,
            Self::Weaks(_) => Elem::Weak,
        }
    }
}

/// A variable a step makes.
#[derive(Clone, Copy, Debug)]
pub struct Var {
    pub id: VarId,
    pub kind: Kind,
    /// It is used again before it is assigned and where its scope ends, so
    /// what it holds must stay alive until then. Of what another variable
    /// holds, the collector may know that nothing uses it any more.
    pub kept: bool,
}

/// One step, with its variables resolved.
#[derive(Clone, Debug)]
pub enum Step {
    NewNode {
        out: Var,
        name: VarId,
        next: Option<VarId>,
    },
    NewStr {
        out: Var,
        text: usize,
    },
    Join {
        out: Var,
        a: VarId,
        b: VarId,
    },
    Recode {
        out: Var,
        from: VarId,
    },
    NewList(Var),
    Copy {
        out: Var,
        from: VarId,
    },
    Assign {
        var: Var,
        from: VarId,
    },
    Next {
        out: Var,
        node: VarId,
    },
    Kids {
        out: Var,
        node: VarId,
    },
    SetNext {
        node: VarId,
        to: Option<VarId>,
    },
    SetName {
        node: VarId,
        to: VarId,
    },
    SetKids {
        node: VarId,
        to: VarId,
    },
    SetWeaks {
        node: VarId,
        to: VarId,
        len: i64,
    },
    SetInts {
        node: VarId,
        len: i64,
    },
    Push {
        list: Place,
        item: Item,
    },
    PushNew {
        list: Place,
        name: VarId,
    },
    Pop(Place),
    Get {
        list: Place,
        at: usize,
    },
    PushInt {
        node: VarId,
        k: i64,
    },
    Grow {
        list: Place,
        name: VarId,
        by: i64,
    },
    GrowStrings {
        list: VarId,
        with: VarId,
        by: i64,
    },
    Show(Var),
    /// Uses a variable, so that what it holds is alive until here.
    Touch(Var),
    Eq(VarId, VarId),
    Churn,
    Local(i64),
    Bundle {
        node: VarId,
        text: VarId,
    },
    Block(Vec<Step>),
    If {
        node: VarId,
        yes: Vec<Step>,
        no: Vec<Step>,
    },
    Loop {
        times: i64,
        body: Vec<Step>,
    },
    Call {
        out: Var,
        params: Vec<(VarId, Var)>,
        body: Vec<Step>,
        gives: VarId,
    },
}

fn sel() -> impl Strategy<Value = Sel> {
    prop_oneof![6 => 0..2u8, 3 => 0..5u8, 1 => any::<Sel>()]
}

/// Most variables are kept: only what they hold is known to be alive.
fn kept() -> impl Strategy<Value = bool> {
    prop::bool::weighted(0.6)
}

fn leaf() -> impl Strategy<Value = Op> {
    let some = || prop::option::of(sel());
    prop_oneof![
        5 => (sel(), some(), kept()).prop_map(|(name, next, kept)| Op::NewNode { name, next, kept }),
        2 => (sel(), kept()).prop_map(|(text, kept)| Op::NewStr { text, kept }),
        2 => (sel(), sel(), kept()).prop_map(|(a, b, kept)| Op::Join { a, b, kept }),
        1 => (sel(), kept()).prop_map(|(from, kept)| Op::Recode { from, kept }),
        6 => (any::<Sel>(), kept()).prop_map(|(elem, kept)| Op::NewList { elem, kept }),
        2 => any::<Sel>().prop_map(Op::NewPlain),
        2 => (any::<Sel>(), sel(), kept()).prop_map(|(kind, from, kept)| Op::Copy { kind, from, kept }),
        4 => (any::<Sel>(), sel(), sel()).prop_map(|(kind, var, from)| Op::Assign { kind, var, from }),
        2 => (sel(), kept()).prop_map(|(node, kept)| Op::Next { node, kept }),
        2 => (sel(), kept()).prop_map(|(node, kept)| Op::Kids { node, kept }),
        3 => (sel(), some()).prop_map(|(node, to)| Op::SetNext { node, to }),
        1 => (sel(), sel()).prop_map(|(node, to)| Op::SetName { node, to }),
        2 => (sel(), sel()).prop_map(|(node, to)| Op::SetKids { node, to }),
        2 => (sel(), sel(), 0..6u8).prop_map(|(node, to, len)| Op::SetWeaks { node, to, len }),
        2 => (sel(), 0..12u8).prop_map(|(node, len)| Op::SetInts { node, len }),
        12 => (sel(), sel(), sel(), 0..9u8).prop_map(|(list, with, or, k)| Op::Push { list, with, or, k }),
        3 => (sel(), sel()).prop_map(|(list, name)| Op::PushNew { list, name }),
        5 => sel().prop_map(Op::Pop),
        5 => (sel(), 0..4u8).prop_map(|(list, at)| Op::Get { list, at }),
        2 => (sel(), any::<u8>()).prop_map(|(node, k)| Op::PushInt { node, k }),
        2 => (sel(), sel(), 1..24u8).prop_map(|(list, name, by)| Op::Grow { list, name, by }),
        2 => (sel(), sel(), 1..24u8).prop_map(|(list, with, by)| Op::GrowStrings { list, with, by }),
        3 => sel().prop_map(Op::NewWeak),
        2 => sel().prop_map(Op::NewWeakStr),
        6 => (any::<Sel>(), sel()).prop_map(|(kind, var)| Op::Show { kind, var }),
        1 => (sel(), sel()).prop_map(|(a, b)| Op::Eq(a, b)),
        3 => Just(Op::Churn),
        1 => (0..9u8).prop_map(Op::Local),
        2 => (sel(), sel()).prop_map(|(node, text)| Op::Bundle { node, text }),
    ]
}

fn op(depth: u32) -> BoxedStrategy<Op> {
    if depth == 0 {
        return leaf().boxed();
    }
    let body = || prop::collection::vec(op(depth - 1), 1..8);
    prop_oneof![
        16 => leaf(),
        1 => body().prop_map(Op::Block),
        1 => (sel(), body(), body()).prop_map(|(c, a, b)| Op::If(c, a, b)),
        1 => (1..4u8, body()).prop_map(|(n, b)| Op::Loop(n, b)),
        2 => (body(), sel(), kept()).prop_map(|(body, gives, kept)| Op::Call { body, gives, kept }),
    ]
    .boxed()
}

/// Programs.
pub fn program() -> impl Strategy<Value = Vec<Op>> {
    prop::collection::vec(op(MAX_NESTING), OPS)
}

/// The steps of `ops`.
pub fn resolve(ops: &[Op]) -> Vec<Step> {
    let mut resolver = Resolver {
        vars: Vec::new(),
        next: 0,
    };
    let text = resolver.var(Kind::Str, true);
    let node = resolver.var(Kind::Node, true);
    let mut steps = vec![
        Step::NewStr { out: text, text: 1 },
        Step::NewNode {
            out: node,
            name: text.id,
            next: None,
        },
    ];
    resolver.vars.extend([text, node]);
    steps.extend(resolver.body(ops, 0));
    steps
}

/// The variables in scope, oldest first.
struct Resolver {
    vars: Vec<Var>,
    next: VarId,
}

/// What an op that must find a node or a string relies on.
const ALWAYS: &str = "every scope starts with a node and a string";

impl Resolver {
    fn var(&mut self, kind: Kind, kept: bool) -> Var {
        self.next += 1;
        Var {
            id: self.next - 1,
            kind,
            kept,
        }
    }

    /// The variable `sel` picks among those `fits` accepts, the newest
    /// first.
    fn pick(&self, sel: Sel, fits: impl Fn(Kind) -> bool) -> Option<Var> {
        let fitting = || self.vars.iter().rev().filter(|v| fits(v.kind));
        let count = fitting().count();
        if count == 0 {
            return None;
        }
        fitting().nth(sel as usize % count).copied()
    }

    fn node(&self, sel: Sel) -> VarId {
        self.pick(sel, |k| k == Kind::Node).expect(ALWAYS).id
    }

    fn text(&self, sel: Sel) -> VarId {
        self.pick(sel, |k| k == Kind::Str).expect(ALWAYS).id
    }

    /// A list: a variable's or a node's, as `sel` says.
    fn list(&self, sel: Sel) -> Place {
        let lists = |k: Kind| matches!(k, Kind::List(_) | Kind::Plain(_));
        match (sel % 4, self.pick(sel / 2, lists)) {
            (0..=2, Some(var)) => match var.kind {
                Kind::List(elem) | Kind::Plain(elem) => Place::Var(var.id, elem),
                Kind::Node | Kind::Str | Kind::Weak | Kind::WeakStr => {
                    unreachable!("only a list was asked for")
                }
            },
            (_, None) if sel % 2 == 0 => Place::Kids(self.node(sel / 2)),
            (3, Some(_)) if sel / 4 % 2 == 0 => Place::Kids(self.node(sel / 8)),
            _ => Place::Weaks(self.node(sel / 8)),
        }
    }

    /// A list of nodes: a variable's if there is one, else a node's.
    fn nodes(&self, sel: Sel) -> Place {
        match self.pick(sel, |k| k == Kind::List(Elem::Node)) {
            Some(var) => Place::Var(var.id, Elem::Node),
            None => Place::Kids(self.node(sel)),
        }
    }

    /// The steps of a scope, whose variables from place `from` on end with
    /// it, used once more if they are kept.
    fn body(&mut self, ops: &[Op], from: usize) -> Vec<Step> {
        let mut steps = Vec::new();
        for op in ops {
            if let Some(step) = self.step(op) {
                steps.push(step);
            }
        }
        steps.extend(
            self.vars[from..]
                .iter()
                .filter(|v| v.kept)
                .map(|&v| Step::Touch(v)),
        );
        self.vars.truncate(from);
        steps
    }

    /// A new variable, in scope from now on.
    fn declared(&mut self, kind: Kind, kept: bool) -> Var {
        let var = self.var(kind, kept);
        self.vars.push(var);
        var
    }

    fn step(&mut self, op: &Op) -> Option<Step> {
        Some(match *op {
            Op::NewNode { name, next, kept } => {
                let (name, next) = (self.text(name), next.map(|n| self.node(n)));
                let out = self.declared(Kind::Node, kept);
                Step::NewNode { out, name, next }
            }
            Op::NewStr { text, kept } => Step::NewStr {
                out: self.declared(Kind::Str, kept),
                text: text as usize % TEXTS.len(),
            },
            Op::Join { a, b, kept } => {
                let (a, b) = (self.text(a), self.text(b));
                let out = self.declared(Kind::Str, kept);
                Step::Join { out, a, b }
            }
            Op::Recode { from, kept } => {
                let from = self.text(from);
                let out = self.declared(Kind::Str, kept);
                Step::Recode { out, from }
            }
            Op::NewList { elem, kept } => {
                let elem = ELEMS[elem as usize % ELEMS.len()];
                Step::NewList(self.declared(Kind::List(elem), kept))
            }
            Op::NewPlain(elem) => {
                const PLAIN: [Elem; 7] = [
                    Elem::Weak,
                    Elem::WeakStr,
                    Elem::Boxed,
                    Elem::Cell,
                    Elem::Ints,
                    Elem::BoxedInts,
                    Elem::Bag,
                ];
                let elem = PLAIN[elem as usize % PLAIN.len()];
                Step::NewList(self.declared(Kind::Plain(elem), false))
            }
            Op::Copy { kind, from, kept } => {
                let kind = self.pick(kind, Kind::is_strong)?.kind;
                let from = self.pick(from, |k| k == kind)?.id;
                let out = self.declared(kind, kept);
                Step::Copy { out, from }
            }
            Op::Assign { kind, var, from } => {
                let kind = self.pick(kind, Kind::is_strong)?.kind;
                let var = self.pick(var, |k| k == kind)?;
                let from = self.pick(from, |k| k == kind)?.id;
                Step::Assign { var, from }
            }
            Op::Next { node, kept } => {
                let node = self.node(node);
                let out = self.declared(Kind::Node, kept);
                Step::Next { out, node }
            }
            Op::Kids { node, kept } => {
                let node = self.node(node);
                let out = self.declared(Kind::List(Elem::Node), kept);
                Step::Kids { out, node }
            }
            Op::SetNext { node, to } => Step::SetNext {
                node: self.node(node),
                to: to.map(|n| self.node(n)),
            },
            Op::SetName { node, to } => Step::SetName {
                node: self.node(node),
                to: self.text(to),
            },
            Op::SetKids { node, to } => Step::SetKids {
                node: self.node(node),
                to: self.pick(to, |k| k == Kind::List(Elem::Node))?.id,
            },
            Op::SetWeaks { node, to, len } => Step::SetWeaks {
                node: self.node(node),
                to: self.node(to),
                len: i64::from(len),
            },
            Op::SetInts { node, len } => Step::SetInts {
                node: self.node(node),
                len: i64::from(len),
            },
            Op::Push { list, with, or, k } => {
                let list = self.list(list);
                let item = match list.elem() {
                    Elem::Node => Item::Node(self.node(with)),
                    Elem::Str => Item::Str(self.text(with)),
                    Elem::Opt => Item::Opt((k % 3 != 0).then(|| self.node(with))),
                    Elem::Pair => Item::Pair(i64::from(k), self.text(with)),
                    Elem::Weak => Item::Weak(self.node(with)),
                    Elem::WeakStr => Item::WeakStr(self.text(with)),
                    Elem::Ints => Item::Ints(i64::from(k)),
                    Elem::Boxed => Item::Boxed(self.node(with)),
                    Elem::Cell => Item::Cell(self.node(with), self.text(or)),
                    Elem::BoxedInts => Item::BoxedInts(i64::from(k)),
                    Elem::Bag => Item::Bag(i64::from(k)),
                };
                Step::Push { list, item }
            }
            Op::Pop(list) => Step::Pop(self.list(list)),
            Op::Get { list, at } => Step::Get {
                list: self.list(list),
                at: at as usize,
            },
            Op::PushInt { node, k } => Step::PushInt {
                node: self.node(node),
                k: i64::from(k),
            },
            Op::PushNew { list, name } => Step::PushNew {
                list: self.nodes(list),
                name: self.text(name),
            },
            Op::Grow { list, name, by } => Step::Grow {
                list: self.nodes(list),
                name: self.text(name),
                by: i64::from(by),
            },
            Op::GrowStrings { list, with, by } => Step::GrowStrings {
                list: self.pick(list, |k| k == Kind::List(Elem::Str))?.id,
                with: self.text(with),
                by: i64::from(by),
            },
            Op::NewWeak(node) => {
                let from = self.node(node);
                let out = self.declared(Kind::Weak, false);
                Step::Copy { out, from }
            }
            Op::NewWeakStr(text) => {
                let from = self.text(text);
                let out = self.declared(Kind::WeakStr, false);
                Step::Copy { out, from }
            }
            Op::Show { kind, var } => {
                let kind = self.pick(kind, |_| true)?.kind;
                Step::Show(self.pick(var, |k| k == kind)?)
            }
            Op::Eq(a, b) => Step::Eq(self.text(a), self.text(b)),
            Op::Churn => Step::Churn,
            Op::Bundle { node, text } => Step::Bundle {
                node: self.node(node),
                text: self.text(text),
            },
            Op::Local(k) => Step::Local(i64::from(k)),
            Op::Block(ref ops) => Step::Block(self.body(ops, self.vars.len())),
            Op::If(node, ref yes, ref no) => {
                let (node, from) = (self.node(node), self.vars.len());
                Step::If {
                    node,
                    yes: self.body(yes, from),
                    no: self.body(no, from),
                }
            }
            Op::Loop(times, ref ops) => Step::Loop {
                times: i64::from(times),
                body: self.body(ops, self.vars.len()),
            },
            Op::Call {
                ref body,
                gives,
                kept,
            } => {
                let always = [self.node(0), self.text(0)];
                let mut given: Vec<Var> = Vec::new();
                for var in self.vars.iter().rev().filter(|v| v.kind.is_strong()) {
                    if always.contains(&var.id) || given.len() < MORE_PARAMS {
                        given.push(*var);
                    }
                }
                let params: Vec<(VarId, Var)> = given
                    .iter()
                    .rev()
                    .map(|v| (v.id, self.var(v.kind, true)))
                    .collect();
                let outer = std::mem::replace(
                    &mut self.vars,
                    params.iter().map(|&(_, inner)| inner).collect(),
                );
                // What it gives is one of its parameters or of the nodes it
                // made: the latter only while they are in scope, so it is
                // picked before the scope ends.
                let mut steps: Vec<Step> = Vec::new();
                for op in body {
                    steps.extend(self.step(op));
                }
                let gives = self.node(gives);
                steps.extend(self.body(&[], 0));
                self.vars = outer;
                Step::Call {
                    out: self.declared(Kind::Node, kept),
                    params,
                    body: steps,
                    gives,
                }
            }
        })
    }
}
