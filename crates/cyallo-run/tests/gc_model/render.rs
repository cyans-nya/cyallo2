//! Writing the steps of a program as source.

use std::fmt::Write as _;

use super::program::{Elem, Item, Kind, Place, Step, TEXTS, Var, VarId};

const PRELUDE: &str = include_str!("prelude.ya");

/// The source of the program that runs `steps` `rounds` times over, each
/// time from the start.
pub fn render(steps: &[Step], rounds: u32) -> String {
    let mut writer = Writer {
        routines: String::new(),
        made: 0,
    };
    let mut body = String::new();
    writer.steps(steps, &mut body);
    format!(
        "{PRELUDE}{}proc go() {{\nlet c = gc Counter {{ next: 0 }};\n{body}}}\n\
         proc main() {{ let mut i: i64 = 0; while i < {rounds} {{ go(); i += 1; }} }}\n",
        writer.routines
    )
}

struct Writer {
    /// The routines called, each whole.
    routines: String,
    /// How many names were made up for loops and routines.
    made: usize,
}

fn elem(elem: Elem) -> &'static str {
    match elem {
        Elem::Node => "gc Node",
        Elem::Str => "gc string",
        Elem::Opt => "Option(gc Node)",
        Elem::Pair => "(i64, gc string)",
        Elem::Weak => "weak gc Node",
        Elem::WeakStr => "weak gc string",
        Elem::Ints => "Vec(i64)",
        Elem::Boxed => "Box(weak gc Node)",
        Elem::Cell => "rc Cell",
        Elem::BoxedInts => "Box(Vec(i64))",
        Elem::Bag => "rc Bag",
    }
}

fn ty(kind: Kind) -> String {
    match kind {
        Kind::Node => elem(Elem::Node).to_owned(),
        Kind::Str => elem(Elem::Str).to_owned(),
        Kind::Weak => elem(Elem::Weak).to_owned(),
        Kind::WeakStr => elem(Elem::WeakStr).to_owned(),
        Kind::List(e) => format!("gc Vec({})", elem(e)),
        Kind::Plain(e) => format!("Vec({})", elem(e)),
    }
}

fn option(node: Option<VarId>) -> String {
    node.map_or_else(|| "None".to_owned(), |n| format!("Some(v{n})"))
}

fn place(place: Place) -> String {
    match place {
        Place::Var(v, _) => format!("v{v}"),
        Place::Kids(n) => format!("v{n}.kids"),
        Place::Weaks(n) => format!("v{n}.weaks"),
    }
}

fn item(item: Item) -> String {
    match item {
        Item::Node(v) | Item::Str(v) | Item::Weak(v) | Item::WeakStr(v) => format!("v{v}"),
        Item::Opt(v) => option(v),
        Item::Pair(k, v) => format!("({k}, v{v})"),
        Item::Ints(k) => format!("ints({k})"),
        Item::Boxed(v) => format!("Box::new(v{v})"),
        Item::BoxedInts(k) => format!("Box::new(ints({k}))"),
        Item::Bag(k) => format!("rc Bag {{ id: {k}, ints: ints({k}) }}"),
        Item::Cell(n, s) => format!("rc Cell {{ node: v{n}, name: v{s} }}"),
    }
}

/// Prints `x`, an item of a list: a reference to it, or the item itself.
/// What it needs is copied out first, as a `proc` can't be given a
/// reference into a `gc` object (B5.1).
fn print(elem: Elem, by_ref: bool) -> &'static str {
    match (elem, by_ref) {
        (Elem::Node, true) => "let y = x.*; print_node(y);",
        (Elem::Node, false) => "print_node(x);",
        (Elem::Str, true) => "let y = x.*; print_string(y);",
        (Elem::Str, false) => "print_string(x);",
        (Elem::Opt, true) => {
            "match x.* { Some(y) => print_node(y), None => debug::println(\"-\") };"
        }
        (Elem::Opt, false) => {
            "match x { Some(y) => print_node(y), None => debug::println(\"-\") };"
        }
        (Elem::Pair, _) => "let y = x.0; let z = x.1; print_int(y); print_string(z);",
        (Elem::Weak, true) => "let y = x.*; print_weak(y);",
        (Elem::Weak, false) => "print_weak(x);",
        (Elem::WeakStr, true) => "let y = x.*; print_weak_string(y);",
        (Elem::WeakStr, false) => "print_weak_string(x);",
        (Elem::Ints, true) => "let y = sum(x); print_int(y);",
        (Elem::Ints, false) => "let y = sum(&x); print_int(y);",
        (Elem::BoxedInts, _) => "let y = sum(x.get()); print_int(y);",
        (Elem::Bag, _) => "let y = sum(&x.ints); print_int(y);",
        (Elem::Boxed, _) => "let y = x.get().*; print_weak(y);",
        (Elem::Cell, _) => "let y = x.node; let z = x.name; print_weak(y); print_weak_string(z);",
    }
}

/// Prints `var`: all of a node or a string, the length of a list.
fn show(var: Var) -> String {
    let v = var.id;
    match var.kind {
        Kind::Node => format!("print_node(v{v});"),
        Kind::Str => format!("print_string(v{v});"),
        Kind::Weak => format!("print_weak(v{v});"),
        Kind::WeakStr => format!("print_weak_string(v{v});"),
        Kind::List(_) | Kind::Plain(_) => format!("print_len(v{v}.len());"),
    }
}

impl Writer {
    fn steps(&mut self, steps: &[Step], out: &mut String) {
        for step in steps {
            self.step(step, out);
        }
    }

    fn name(&mut self, kind: char) -> String {
        self.made += 1;
        format!("{kind}{}", self.made)
    }

    fn step(&mut self, step: &Step, out: &mut String) {
        let bind = |var: &Var| format!("let mut v{}: {} =", var.id, ty(var.kind));
        let line = match step {
            Step::NewNode { out, name, next } => {
                format!("{} node(c, v{name}, {});", bind(out), option(*next))
            }
            Step::NewStr { out, text } => {
                format!("{} string::from_utf8(\"{}\");", bind(out), TEXTS[*text])
            }
            Step::Join { out, a, b } => format!("{} join(v{a}, v{b});", bind(out)),
            Step::Recode { out, from } => format!("{} recode(v{from});", bind(out)),
            Step::NewList(out) => match out.kind {
                Kind::Plain(_) => format!("{} Vec::new();", bind(out)),
                _ => format!("{} gc Vec::new();", bind(out)),
            },
            Step::Copy { out, from } => format!("{} v{from};", bind(out)),
            Step::Assign { var, from } => {
                // What it held is alive until here.
                if var.kept {
                    let _ = writeln!(out, "{}", show(*var));
                }
                format!("v{} = v{from};", var.id)
            }
            Step::Next { out, node } => format!(
                "{} match v{node}.next {{ Some(x) => x, None => v{node} }};",
                bind(out)
            ),
            Step::Kids { out, node } => format!("{} v{node}.kids;", bind(out)),
            Step::SetNext { node, to } => format!("v{node}.next = {};", option(*to)),
            Step::SetName { node, to } => format!("v{node}.name = v{to};"),
            Step::SetKids { node, to } => format!("v{node}.kids = v{to};"),
            Step::SetWeaks { node, to, len } => format!("v{node}.weaks = weaks(v{to}, {len});"),
            Step::SetInts { node, len } => format!("v{node}.ints = ints({len});"),
            Step::Push { list, item: it } => format!("{}.push({});", place(*list), item(*it)),
            Step::PushNew { list, name } => {
                format!("{}.push(node(c, v{name}, None));", place(*list))
            }
            Step::Pop(list) => format!(
                "match {}.pop() {{ Some(x) => {{ {} }}, None => debug::println(\"empty\") }};",
                place(*list),
                print(list.elem(), false)
            ),
            Step::Get { list, at } => format!(
                "match {}.get({at}) {{ Some(x) => {{ {} }}, None => debug::println(\"empty\") }};",
                place(*list),
                print(list.elem(), true)
            ),
            Step::PushInt { node, k } => format!("v{node}.ints.push({k});"),
            Step::Grow { list, name, by } => {
                format!("grow(c, {}, v{name}, {by});", place(*list))
            }
            Step::GrowStrings { list, with, by } => {
                format!("grow_strings(v{list}, v{with}, {by});")
            }
            Step::Show(var) | Step::Touch(var) => show(*var),
            Step::Eq(a, b) => format!("print_bool(v{a} == v{b});"),
            Step::Churn => "churn();".to_owned(),
            Step::Local(k) => {
                format!(
                    "{{ let b = gc Bag {{ id: {k}, ints: ints({k}) }}; churn(); print_int(b.id); }}"
                )
            }
            Step::Bundle { node, text } => {
                format!("print_bundle(bundle(c, v{node}, v{text}), c);")
            }
            Step::Block(steps) => {
                out.push_str("{\n");
                self.steps(steps, out);
                "}".to_owned()
            }
            Step::If { node, yes, no } => {
                let _ = writeln!(out, "if v{node}.id % 2 == 0 {{");
                self.steps(yes, out);
                out.push_str("} else {\n");
                self.steps(no, out);
                "}".to_owned()
            }
            Step::Loop { times, body } => {
                let i = self.name('i');
                let _ = writeln!(out, "let mut {i}: i64 = 0; while {i} < {times} {{");
                self.steps(body, out);
                format!("{i} += 1; }}")
            }
            Step::Call {
                out: result,
                params,
                body,
                gives,
            } => {
                let f = self.name('f');
                let mut inner = String::new();
                for (_, p) in params {
                    let _ = writeln!(inner, "{} p{};", bind(p), p.id);
                }
                self.steps(body, &mut inner);
                let _ = write!(self.routines, "proc {f}(c: gc Counter");
                for (_, p) in params {
                    let _ = write!(self.routines, ", p{}: {}", p.id, ty(p.kind));
                }
                let _ = writeln!(self.routines, ") -> gc Node {{\n{inner}v{gives}\n}}");
                let mut call = format!("{} {f}(c", bind(result));
                for (outer, _) in params {
                    let _ = write!(call, ", v{outer}");
                }
                call + ");"
            }
        };
        let _ = writeln!(out, "{line}");
    }
}
