//! What a program must print, worked out by running its steps on a model of
//! the heap that never frees anything.
//!
//! What a weak pointer gives depends on when the collector ran, unless a
//! variable used later still leads to its target: then it must be there.
//! Otherwise it may be gone, but if it isn't, all of it must be right.

use std::collections::HashMap;

use super::program::{Elem, Item, Kind, Place, Step, TEXTS, Var, VarId};

/// A line a program prints.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Line {
    /// This one.
    Is(String),
    /// This one, or `none`, as the target of a weak pointer may be gone.
    OrNone(String),
}

impl Line {
    /// True if the program may print `line` here.
    pub fn allows(&self, line: &str) -> bool {
        match self {
            Self::Is(text) => text == line,
            Self::OrNone(text) => text == line || line == NONE,
        }
    }
}

/// What a weak pointer whose target is gone prints as.
const NONE: &str = "none";

/// The longest text `join` makes, in bytes.
const MAX_TEXT: usize = 64;

/// An object, by number.
type Id = usize;

/// A value.
#[derive(Clone, Debug)]
enum Value {
    Node(Id),
    Str(Id),
    Opt(Option<Id>),
    Pair(i64, Id),
    Weak(Id),
    WeakStr(Id),
    /// A `Vec(i64)`, boxed or not.
    Ints(Vec<i64>),
    Boxed(Id),
    Cell(Id, Id),
}

struct Node {
    id: i64,
    next: Option<Id>,
    name: Id,
    kids: Id,
    weaks: Id,
    ints: Vec<i64>,
}

enum Object {
    Node(Node),
    Str(String),
    /// A list, which a `Vec` outside the `gc` heap is too: nothing else
    /// refers to one.
    List(Vec<Value>),
}

#[derive(Default)]
struct Model {
    objects: Vec<Object>,
    /// The object each variable holds, over all frames: no two variables
    /// have one number.
    vars: HashMap<VarId, Id>,
    /// The variables whose objects must be alive, by the scope they are
    /// in.
    kept: Vec<VarId>,
    counter: i64,
    lines: Vec<Line>,
}

/// The lines a program of `steps` prints.
pub fn lines(steps: &[Step]) -> Vec<Line> {
    let mut model = Model::default();
    model.scope(steps);
    model.lines
}

/// What `ints(n)` makes.
fn ints(n: i64) -> Vec<i64> {
    (0..n).collect()
}

impl Model {
    fn add(&mut self, object: Object) -> Id {
        self.objects.push(object);
        self.objects.len() - 1
    }

    fn node(&mut self, id: Id) -> &mut Node {
        match &mut self.objects[id] {
            Object::Node(node) => node,
            Object::Str(_) | Object::List(_) => unreachable!("the program is well typed"),
        }
    }

    fn node_of(&mut self, var: VarId) -> &mut Node {
        self.node(self.vars[&var])
    }

    fn text(&self, id: Id) -> &str {
        match &self.objects[id] {
            Object::Str(text) => text,
            Object::Node(_) | Object::List(_) => unreachable!("the program is well typed"),
        }
    }

    fn list(&mut self, id: Id) -> &mut Vec<Value> {
        match &mut self.objects[id] {
            Object::List(items) => items,
            Object::Node(_) | Object::Str(_) => unreachable!("the program is well typed"),
        }
    }

    fn place(&mut self, place: Place) -> &mut Vec<Value> {
        let id = match place {
            Place::Var(var, _) => self.vars[&var],
            Place::Kids(var) => self.node_of(var).kids,
            Place::Weaks(var) => self.node_of(var).weaks,
        };
        self.list(id)
    }

    fn join(&mut self, a: Id, b: Id) -> Id {
        let joined = [self.text(a), self.text(b)].concat();
        if joined.len() > MAX_TEXT {
            return a;
        }
        self.add(Object::Str(joined))
    }

    fn new_node(&mut self, name: Id, next: Option<Id>) -> Id {
        self.counter += 1;
        let (kids, weaks) = (
            self.add(Object::List(Vec::new())),
            self.add(Object::List(Vec::new())),
        );
        self.add(Object::Node(Node {
            id: self.counter,
            next,
            name,
            kids,
            weaks,
            ints: ints(self.counter % 3),
        }))
    }

    /// True if a variable that must be alive leads to `target` through
    /// strong pointers.
    fn must_live(&self, target: Id) -> bool {
        let mut seen = vec![false; self.objects.len()];
        let mut work: Vec<Id> = self.kept.iter().map(|var| self.vars[var]).collect();
        while let Some(id) = work.pop() {
            if id == target {
                return true;
            }
            if std::mem::replace(&mut seen[id], true) {
                continue;
            }
            match &self.objects[id] {
                Object::Str(_) => {}
                Object::Node(node) => {
                    work.extend([node.name, node.kids].into_iter().chain(node.next))
                }
                Object::List(items) => work.extend(items.iter().filter_map(|item| match *item {
                    Value::Node(id) | Value::Str(id) | Value::Pair(_, id) => Some(id),
                    Value::Opt(id) => id,
                    Value::Weak(_)
                    | Value::WeakStr(_)
                    | Value::Ints(_)
                    | Value::Boxed(_)
                    | Value::Cell(..) => None,
                })),
            }
        }
        false
    }

    fn node_line(&mut self, id: Id) -> String {
        let next = self.node(id).next;
        let next = next.map_or_else(|| "-".to_owned(), |n| self.node(n).id.to_string());
        let &mut Node {
            id: number,
            name,
            kids,
            weaks,
            ref ints,
            ..
        } = self.node(id);
        let (len, sum) = (ints.len(), ints.iter().sum::<i64>());
        let (kids, weaks) = (self.list(kids).len(), self.list(weaks).len());
        format!(
            "{number} {next} {kids} {weaks} {len} {sum} {}",
            self.text(name)
        )
    }

    fn say(&mut self, line: impl ToString) {
        self.lines.push(Line::Is(line.to_string()));
    }

    fn say_node(&mut self, id: Id) {
        let line = self.node_line(id);
        self.say(line);
    }

    fn say_weak(&mut self, target: Id, line: String) {
        self.lines.push(if self.must_live(target) {
            Line::Is(line)
        } else {
            Line::OrNone(line)
        });
    }

    fn say_weak_node(&mut self, id: Id) {
        let line = self.node_line(id);
        self.say_weak(id, line);
    }

    fn say_weak_text(&mut self, id: Id) {
        let line = self.text(id).to_owned();
        self.say_weak(id, line);
    }

    fn say_value(&mut self, value: Option<Value>) {
        match value {
            None => self.say("empty"),
            Some(Value::Opt(None)) => self.say("-"),
            Some(Value::Node(id) | Value::Opt(Some(id))) => self.say_node(id),
            Some(Value::Str(id)) => self.say(self.text(id).to_owned()),
            Some(Value::Pair(k, id)) => {
                self.say(k);
                self.say(self.text(id).to_owned());
            }
            Some(Value::Weak(id) | Value::Boxed(id)) => self.say_weak_node(id),
            Some(Value::WeakStr(id)) => self.say_weak_text(id),
            Some(Value::Ints(items)) => self.say(items.iter().sum::<i64>()),
            Some(Value::Cell(node, name)) => {
                self.say_weak_node(node);
                self.say_weak_text(name);
            }
        }
    }

    fn say_var(&mut self, var: Var) {
        let id = self.vars[&var.id];
        match var.kind {
            Kind::Node => self.say_node(id),
            Kind::Str => self.say(self.text(id).to_owned()),
            Kind::Weak => self.say_weak_node(id),
            Kind::WeakStr => self.say_weak_text(id),
            Kind::List(_) | Kind::Plain(_) => {
                let len = self.list(id).len();
                self.say(len);
            }
        }
    }

    fn set(&mut self, var: Var, id: Id) {
        self.vars.insert(var.id, id);
        if var.kept {
            self.kept.push(var.id);
        }
    }

    /// Runs the steps of a scope, whose variables end with it.
    fn scope(&mut self, steps: &[Step]) {
        let kept = self.kept.len();
        for step in steps {
            self.step(step);
        }
        self.kept.truncate(kept);
    }

    fn step(&mut self, step: &Step) {
        match *step {
            Step::NewNode { out, name, next } => {
                let next = next.map(|n| self.vars[&n]);
                let id = self.new_node(self.vars[&name], next);
                self.set(out, id);
            }
            Step::NewStr { out, text } => {
                let id = self.add(Object::Str(TEXTS[text].to_owned()));
                self.set(out, id);
            }
            Step::Join { out, a, b } => {
                let id = self.join(self.vars[&a], self.vars[&b]);
                self.set(out, id);
            }
            Step::Recode { out, from } => {
                let text = self.text(self.vars[&from]).to_owned();
                let id = self.add(Object::Str(text));
                self.set(out, id);
            }
            Step::NewList(out) => {
                let id = self.add(Object::List(Vec::new()));
                self.set(out, id);
            }
            Step::Copy { out, from } => self.set(out, self.vars[&from]),
            Step::Assign { var, from } => {
                if var.kept {
                    self.say_var(var);
                }
                self.vars.insert(var.id, self.vars[&from]);
            }
            Step::Next { out, node } => {
                let next = self.node_of(node).next;
                self.set(out, next.unwrap_or(self.vars[&node]));
            }
            Step::Kids { out, node } => {
                let kids = self.node_of(node).kids;
                self.set(out, kids);
            }
            Step::SetNext { node, to } => {
                self.node_of(node).next = to.map(|n| self.vars[&n]);
            }
            Step::SetName { node, to } => self.node_of(node).name = self.vars[&to],
            Step::SetKids { node, to } => self.node_of(node).kids = self.vars[&to],
            Step::SetWeaks { node, to, len } => {
                let to = self.vars[&to];
                let list = Object::List((0..len).map(|_| Value::Weak(to)).collect());
                self.node_of(node).weaks = self.add(list);
            }
            Step::SetInts { node, len } => self.node_of(node).ints = ints(len),
            Step::Push { list, item } => {
                let id = |var: VarId| self.vars[&var];
                let value = match item {
                    Item::Node(v) => Value::Node(id(v)),
                    Item::Str(v) => Value::Str(id(v)),
                    Item::Opt(v) => Value::Opt(v.map(id)),
                    Item::Pair(k, v) => Value::Pair(k, id(v)),
                    Item::Weak(v) => Value::Weak(id(v)),
                    Item::WeakStr(v) => Value::WeakStr(id(v)),
                    Item::Ints(k) | Item::BoxedInts(k) | Item::Bag(k) => Value::Ints(ints(k)),
                    Item::Boxed(v) => Value::Boxed(id(v)),
                    Item::Cell(n, s) => Value::Cell(id(n), id(s)),
                };
                self.place(list).push(value);
            }
            Step::PushNew { list, name } => {
                let node = self.new_node(self.vars[&name], None);
                self.place(list).push(Value::Node(node));
            }
            Step::Pop(list) => {
                let value = self.place(list).pop();
                self.say_value(value);
            }
            Step::Get { list, at } => {
                let value = self.place(list).get(at).cloned();
                self.say_value(value);
            }
            Step::PushInt { node, k } => self.node_of(node).ints.push(k),
            Step::Grow { list, name, by } => {
                let name = self.vars[&name];
                let mut last = None;
                for _ in 0..by {
                    let node = self.new_node(name, last);
                    self.place(list).push(Value::Node(node));
                    last = Some(node);
                }
            }
            Step::GrowStrings { list, with, by } => {
                let with = self.vars[&with];
                let mut all = with;
                for _ in 0..by {
                    all = self.join(all, with);
                    self.place(Place::Var(list, Elem::Str))
                        .push(Value::Str(all));
                }
            }
            Step::Show(var) | Step::Touch(var) => self.say_var(var),
            Step::Eq(a, b) => {
                let same = self.text(self.vars[&a]) == self.text(self.vars[&b]);
                self.say(same);
            }
            Step::Churn => {}
            Step::Local(k) => self.say(k),
            Step::Bundle { node, text } => {
                let (next, text) = (self.vars[&node], self.vars[&text]);
                let first = self.new_node(text, Some(next));
                let once = self.join(text, text);
                let joined = self.join(once, once);
                let set = [self.new_node(joined, None), self.new_node(joined, None)];
                self.say_node(first);
                for node in set {
                    self.say_node(node);
                }
                self.say_node(next);
                self.say(self.text(joined).to_owned());
            }
            Step::Block(ref steps) => self.scope(steps),
            Step::If {
                node,
                ref yes,
                ref no,
            } => {
                let even = self.node_of(node).id % 2 == 0;
                self.scope(if even { yes } else { no });
            }
            Step::Loop { times, ref body } => {
                for _ in 0..times {
                    self.scope(body);
                }
            }
            Step::Call {
                out,
                ref params,
                ref body,
                gives,
            } => {
                let kept = self.kept.len();
                for &(outer, inner) in params {
                    self.set(inner, self.vars[&outer]);
                }
                self.scope(body);
                self.kept.truncate(kept);
                self.set(out, self.vars[&gives]);
            }
        }
    }
}
