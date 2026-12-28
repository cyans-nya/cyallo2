//! References into `gc` objects that leave the routine that made them
//! (B5.4), and references to what a closure holds that leave it (B4.8):
//! every way the parts below combine.
//!
//! Each combination is a routine or closure the checker must reject. A
//! test runs them all, past the checker too, to see that the oracle finds
//! each one unsound; the fuzzer puts them in its programs.
//!
//! A new way to hold a `gc` object, to borrow from one, or to hand a
//! reference out belongs in these lists.

/// Where the escaping routine finds what it borrows from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    /// `g: gc Pair`
    Value,
    /// `g: &'a gc Pair`
    Reference,
    /// `k: &'a Keeper`, a record that holds the pointer
    Field,
    /// `proc [g] || ..`
    Capture,
    /// `proc [&g] || ..`
    CaptureRef,
    /// `proc [n] || ..`, a `Pair` of the closure's own, not a `gc` object
    CaptureOwned,
}

/// How it borrows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Borrow {
    /// `&g.a`
    Direct,
    /// `let t = &g.a; t`
    Local,
    /// `g.a_ref()`, a `fn` method that gives back a borrow of its receiver
    Method,
    /// `pair_part(&g.*)`, a `fn` given the whole object
    Call,
}

/// How the reference gets out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exit {
    /// The result, `&i64`
    Return,
    /// `return` before the end
    Early,
    /// Inside an `Option`
    Optional,
    /// Inside a record
    Record,
    /// Written through a `&mut &i64`
    Out,
    /// Pushed to a `Vec(&i64)`
    Push,
}

const OWNERS: [Owner; 6] = [
    Owner::Value,
    Owner::Reference,
    Owner::Field,
    Owner::Capture,
    Owner::CaptureRef,
    Owner::CaptureOwned,
];

const BORROWS: [Borrow; 4] = [Borrow::Direct, Borrow::Local, Borrow::Method, Borrow::Call];

const EXITS: [Exit; 6] = [
    Exit::Return,
    Exit::Early,
    Exit::Optional,
    Exit::Record,
    Exit::Out,
    Exit::Push,
];

/// One combination.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Escape {
    pub owner: Owner,
    pub borrow: Borrow,
    pub exit: Exit,
}

/// How many combinations there are.
pub const COUNT: usize = OWNERS.len() * BORROWS.len() * EXITS.len();

impl Escape {
    /// The combination at `index`, which wraps around at [`COUNT`].
    pub fn nth(index: usize) -> Self {
        let index = index % COUNT;
        Self {
            owner: OWNERS[index / (BORROWS.len() * EXITS.len())],
            borrow: BORROWS[index / EXITS.len() % BORROWS.len()],
            exit: EXITS[index % EXITS.len()],
        }
    }

    /// The routine's name; a closure has none.
    fn name(self) -> String {
        format!("escape_{:?}_{:?}_{:?}", self.owner, self.borrow, self.exit).to_lowercase()
    }

    fn is_closure(self) -> bool {
        matches!(
            self.owner,
            Owner::Capture | Owner::CaptureRef | Owner::CaptureOwned
        )
    }

    /// The body, which borrows from `object`.
    fn body(self, object: &str) -> String {
        // What is behind the pointer; a `Pair` of the closure's own is
        // behind none.
        let whole = match self.owner {
            Owner::CaptureOwned => format!("&{object}"),
            _ => format!("&{object}.*"),
        };
        let (before, made) = match self.borrow {
            Borrow::Direct => (String::new(), format!("&{object}.a")),
            Borrow::Local => (format!("let t = &{object}.a; "), "t".to_owned()),
            Borrow::Method => (String::new(), format!("{object}.a_ref()")),
            Borrow::Call => (String::new(), format!("pair_part({whole})")),
        };
        // A closure reaches the variable itself through its capture.
        let out = if self.is_closure() { "o" } else { "o.*" };
        let leave = match self.exit {
            Exit::Return => made,
            Exit::Early => format!("return {made};"),
            Exit::Optional => format!("Option::Some({made})"),
            Exit::Record => format!("Holder {{ r: {made} }}"),
            Exit::Out => format!("{out} = {made};"),
            Exit::Push => format!("o.push({made});"),
        };
        format!("{{ {before}{leave} }}")
    }

    /// The definition of its routine, if it isn't a closure.
    pub fn definition(self) -> Option<String> {
        let (param, object) = match self.owner {
            Owner::Value => ("g: gc Pair", "g"),
            Owner::Reference => ("g: &'a gc Pair", "g.*"),
            Owner::Field => ("k: &'a Keeper", "k.p"),
            Owner::Capture | Owner::CaptureRef | Owner::CaptureOwned => return None,
        };
        let (out, result) = match self.exit {
            Exit::Return | Exit::Early => ("", " -> &'a i64"),
            Exit::Optional => ("", " -> Option(&'a i64)"),
            Exit::Record => ("", " -> Holder('a)"),
            Exit::Out => ("o: &mut &'a i64, ", ""),
            Exit::Push => ("o: &mut Vec(&'a i64), ", ""),
        };
        Some(format!(
            "proc {}['a]({out}{param}){result} {}\n",
            self.name(),
            self.body(object)
        ))
    }

    /// Statements that let what `gc`, a `gc Pair`, points to escape to a
    /// new variable `to`, a `&i64`. Other names they make start with `to`.
    pub fn statements(self, gc: &str, to: &str) -> String {
        // What there is before the call: where the reference goes, and
        // what the owner is made of.
        let mut before = match self.exit {
            Exit::Optional | Exit::Out | Exit::Push => format!("let {to}_z: i64 = 0; "),
            Exit::Return | Exit::Early | Exit::Record => String::new(),
        };
        match self.exit {
            Exit::Out => before.push_str(&format!("let mut {to} = &{to}_z; ")),
            Exit::Push => before.push_str(&format!("let mut {to}_s: Vec(&i64) = Vec::new(); ")),
            Exit::Return | Exit::Early | Exit::Optional | Exit::Record => {}
        }
        let out = match self.exit {
            Exit::Push => format!("{to}_s"),
            _ => to.to_owned(),
        };
        let gives_out = matches!(self.exit, Exit::Out | Exit::Push);
        let call = if self.is_closure() {
            let capture = match self.owner {
                Owner::CaptureRef => "&g",
                _ => "g",
            };
            before.push_str(&match self.owner {
                Owner::CaptureOwned => {
                    format!("let {to}_g = Pair {{ a: {gc}.a, b: {gc}.b }}; ")
                }
                _ => format!("let {to}_g = {gc}; "),
            });
            let captured = capture.replace('g', &format!("{to}_g"));
            let captures = if gives_out {
                format!("&mut {out}, {captured}")
            } else {
                captured
            };
            let body = self.body(&format!("{to}_g"));
            let body = if gives_out {
                // The body names the variable it captured.
                body.replace("o = ", &format!("{out} = "))
                    .replace("o.push", &format!("{out}.push"))
            } else {
                body
            };
            before.push_str(&format!("let {to}_f = proc [{captures}] || {body}; "));
            format!("{to}_f()")
        } else {
            let owner = match self.owner {
                Owner::Reference => format!("&{gc}"),
                Owner::Field => {
                    before.push_str(&format!("let {to}_k = Keeper {{ p: {gc} }}; "));
                    format!("&{to}_k")
                }
                _ => gc.to_owned(),
            };
            let out = if gives_out {
                format!("&mut {out}, ")
            } else {
                String::new()
            };
            format!("{}({out}{owner})", self.name())
        };
        let after = match self.exit {
            Exit::Return | Exit::Early => format!("let mut {to} = {call};"),
            Exit::Optional => format!(
                "let mut {to} = match {call} {{ Option::Some(p) => p, Option::None => &{to}_z }};"
            ),
            Exit::Record => format!("let {to}_h = {call}; let mut {to} = {to}_h.r;"),
            Exit::Out => format!("{call};"),
            Exit::Push => format!(
                "{call}; let mut {to} = match {to}_s.pop() {{ Option::Some(p) => p, Option::None => &{to}_z }};"
            ),
        };
        before + &after
    }

    /// A program that lets the reference out, changes the object through
    /// another pointer, and reads the reference.
    pub fn program(self) -> String {
        format!(
            "{}{}proc main() -> i64 {{\nlet g = gc Pair {{ a: 1, b: 2 }};\n{}\nchange(g);\nchurn();\nv.*\n}}\n",
            super::prelude::START,
            self.definition().unwrap_or_default(),
            self.statements("g", "v")
        )
    }
}
