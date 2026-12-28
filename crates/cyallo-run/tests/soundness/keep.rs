//! References into `gc` objects that outlive their statement (B5.5):
//! every way the parts below combine, which the checker must reject; and
//! ones that don't, which must work whatever happens to the object
//! meanwhile.
//!
//! A new kind of collected pointer, way to borrow from one, or place a
//! reference can be kept belongs in these lists.

use super::prelude::ALLOCATE;

/// What it borrows from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pointer {
    /// `gc Pair`
    Gc,
    /// `frozen gc Pair`
    Frozen,
}

/// How it borrows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Borrow {
    /// `&g.a`
    Direct,
    /// `g.a_ref()`
    Method,
    /// `pair_part(&g.*)`
    Call,
}

/// Where the reference is kept past its statement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// `let r = &g.a;`
    Let,
    /// `r = &g.a;`, a variable from before
    Assign,
    /// `r = Holder { r: &g.a };`
    Record,
    /// `r = Option::Some(&g.a);`
    Optional,
    /// `r = Box::new(&g.a);`
    Boxed,
    /// `r.push(&g.a);`
    Vector,
}

/// A statement a reference may live through.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Within {
    /// `match &g.a { r => .. }`
    Match,
    /// `unbox(Box::new(&g.a), ..)`, only heap memory holding it
    Boxed,
    /// `&g.a |> ..`
    Piped,
}

const POINTERS: [Pointer; 2] = [Pointer::Gc, Pointer::Frozen];
const BORROWS: [Borrow; 3] = [Borrow::Direct, Borrow::Method, Borrow::Call];
const PLACES: [Place; 6] = [
    Place::Let,
    Place::Assign,
    Place::Record,
    Place::Optional,
    Place::Boxed,
    Place::Vector,
];
const WITHIN: [Within; 3] = [Within::Match, Within::Boxed, Within::Piped];

/// Each pointer with each way to borrow from it.
fn borrows() -> impl Iterator<Item = (Pointer, Borrow)> {
    POINTERS
        .into_iter()
        .flat_map(|p| BORROWS.into_iter().map(move |b| (p, b)))
}

/// Every reference kept too long: its name, its program, and whether only
/// the reference holds the object, so running it anyway must go wrong.
pub fn kept() -> impl Iterator<Item = (String, String, bool)> {
    borrows().flat_map(|(pointer, borrow)| {
        PLACES.into_iter().map(move |place| {
            (
                format!("{pointer:?} {borrow:?} {place:?}"),
                kept_program(pointer, borrow, place),
                // Another place keeps only the last object, which the
                // variables of the loop still name in the stack maps.
                place == Place::Vector,
            )
        })
    })
}

/// Every reference that ends in time: its name and its program.
pub fn within() -> impl Iterator<Item = (String, String)> {
    borrows().flat_map(|(pointer, borrow)| {
        WITHIN.into_iter().map(move |within| {
            (
                format!("{pointer:?} {borrow:?} {within:?}"),
                within_program(pointer, borrow, within),
            )
        })
    })
}

impl Pointer {
    /// A routine that makes one.
    fn make(self) -> &'static str {
        match self {
            Self::Gc => "made",
            Self::Frozen => "made_frozen",
        }
    }
}

impl Borrow {
    fn of(self, object: &str) -> String {
        match self {
            Self::Direct => format!("&{object}.a"),
            Self::Method => format!("{object}.a_ref()"),
            Self::Call => format!("pair_part(&{object}.*)"),
        }
    }
}

/// The object of each round of a loop is garbage in the next, and the
/// references to both are read after it.
fn kept_program(pointer: Pointer, borrow: Borrow, place: Place) -> String {
    let make = pointer.make();
    let r = borrow.of("g");
    let (before, keep, read) = match place {
        Place::Let => (
            "",
            format!("let r = {r}; acc += {ALLOCATE}; acc += r.*;"),
            "",
        ),
        Place::Assign => ("let mut r = &z;", format!("r = {r};"), "acc += r.*;"),
        Place::Record => (
            "let mut r = Holder { r: &z };",
            format!("r = Holder {{ r: {r} }};"),
            "acc += r.r.*;",
        ),
        Place::Optional => (
            "let mut r: Option(&i64) = Option::None;",
            format!("r = Option::Some({r});"),
            "match r { Option::Some(p) => acc += p.*, Option::None => {} }",
        ),
        Place::Boxed => (
            "let mut r = Box::new(&z);",
            format!("r = Box::new({r});"),
            "acc += r.get().*.*;",
        ),
        Place::Vector => (
            "let mut r: Vec(&i64) = Vec::new();",
            format!("r.push({r});"),
            "match r.pop() { Option::Some(p) => acc += p.*, Option::None => {} } \
             match r.pop() { Option::Some(p) => acc += p.*, Option::None => {} }",
        ),
    };
    format!(
        "{}proc main() -> i64 {{\nlet mut acc: i64 = 0; let z: i64 = 0; let mut i: i64 = 0;\n{before}\n\
         while i < 2 {{ let g = {make}(5); {keep} i += 1; }}\nacc += {ALLOCATE};\n{read}\nacc\n}}\n",
        super::prelude::START,
    )
}

/// The variable names another object, and the collector runs, while the
/// reference is in use. In a loop, so what an earlier round left in a
/// register is not what keeps the object.
fn within_program(pointer: Pointer, borrow: Borrow, within: Within) -> String {
    let make = pointer.make();
    let r = borrow.of("g");
    let swap = match pointer {
        Pointer::Gc => "g = gc Pair { a: 7, b: 7 };",
        Pointer::Frozen => "g = frozen gc Pair { a: 7, b: 7 };",
    };
    let body = match within {
        Within::Match => {
            format!("match {r} {{ r => {{ {swap} acc += {ALLOCATE}; acc += r.*; }} }}")
        }
        Within::Boxed => format!("acc += unbox(Box::new({r}), {{ {swap} {ALLOCATE} }});"),
        Within::Piped => format!("acc += {r} |> add($, {{ {swap} {ALLOCATE} }});"),
    };
    format!(
        "{}proc main() -> i64 {{\nlet mut acc: i64 = 0; let mut i: i64 = 0;\n\
         while i < 3 {{ let mut g = {make}(5); {body} i += 1; }}\nacc\n}}\n",
        super::prelude::START,
    )
}
