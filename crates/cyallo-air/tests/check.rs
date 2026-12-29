//! Stage 3 of type checking: bodies, with methods and traits.

use cyallo_air::{Analysis, MemoryLoader, Options, Program, load_with_core};
use cyallo_eval::analyze;
use cyallo_hir::hir::{BindingName, PatKind};

#[path = "check/coherence.rs"]
mod coherence;
#[path = "check/endless.rs"]
mod endless;
#[path = "check/frozen.rs"]
mod frozen;
#[path = "check/gc_ref.rs"]
mod gc_ref;
#[path = "check/impls.rs"]
mod impls;
#[path = "check/markers.rs"]
mod markers;
#[path = "check/overload.rs"]
mod overload;
#[path = "check/places.rs"]
mod places;
#[path = "check/plain_gc.rs"]
mod plain_gc;
#[path = "check/projections.rs"]
mod projections;
#[path = "check/ranged.rs"]
mod ranged;
#[path = "check/reports.rs"]
mod reports;
#[path = "check/type_values.rs"]
mod type_values;

/// Loads `source` as `main.ya` with `core`, and analyses it.
fn check(source: &str) -> (Program, Analysis) {
    let loader = MemoryLoader::new().file("main.ya", source);
    let (program, root) = load_with_core(&loader, "main.ya", Options::default());
    root.expect("the entry file loads");
    let analysis = analyze(&program).expect("a thread starts");
    (program, analysis)
}

/// The type of the local `name` in `main.ya`, as Cyallo writes it.
fn local(program: &Program, analysis: &Analysis, name: &str) -> String {
    let (&(file, pat), &ty) = analysis
        .types
        .local_types
        .iter()
        .find(|((file, pat), _)| {
            let f = program.file(*file);
            f.path == "main.ya"
                && matches!(f.hir.pat(*pat).kind, PatKind::Binding { name: BindingName::Ident(n), .. }
                    if program.name(n.name) == name)
        })
        .unwrap_or_else(|| panic!("no local `{name}`"));
    let _ = (file, pat);
    analysis.types.display(program, ty)
}

/// The analysis problems in `main.ya`, as `text: message`.
fn errors(program: &Program, analysis: &Analysis) -> Vec<String> {
    analysis
        .errors
        .iter()
        .filter_map(|e| {
            let (file, span) = e.place()?;
            let f = program.file(file);
            (f.path == "main.ya").then(|| {
                let text = String::from_utf8_lossy(
                    &f.source.bytes()[span.start as usize..span.end as usize],
                )
                .into_owned();
                format!("`{text}`: {}", e.display(program, &analysis.types))
            })
        })
        .collect()
}

#[test]
fn locals_get_their_types_by_inference() {
    let (program, analysis) = check(
        "fn add(a: i32, b: i32) -> i32 { a + b }
         fn pick[T](a: T, b: T) -> T { a }
         const Point = record { x: f64, y: f64 };
         const Limit = 10;
         proc main() {
             let p = Point{ x: 1.0, y: 2 };
             let s = p.x;
             let n = add(1, 2);
             let t = (n, true, \"hi\");
             let arr = [1u8, 2, 3];
             let first = arr[0];
             let o: Option(i32) = Some(5);
             let none: Option(u8) = None;
             let q = pick(1, n);
             let w = if n > 0 { 1 } else { 2 };
             let r = &p;
             let g = gc Point{ x: 0.0, y: 0.0 };
             let gx = g.x;
             let c = 300 as u16;
             let wide: u64 = Limit;
             let text: &utf16 = \"hi\";
             let anon = .{ a: 1u8, b: true };
             let looped = loop { break 7u8; };
             let neg = -n;
             let range = 1..n;
         }",
    );
    assert_eq!(errors(&program, &analysis), Vec::<String>::new());
    let ty = |name| local(&program, &analysis, name);
    assert_eq!(ty("p"), "Point");
    assert_eq!(ty("s"), "f64");
    assert_eq!(ty("n"), "i32");
    assert_eq!(ty("t"), "(i32, bool, &utf8)");
    assert_eq!(ty("arr"), "[3]u8");
    assert_eq!(ty("first"), "u8");
    assert_eq!(ty("o"), "Option(i32)");
    assert_eq!(ty("none"), "Option(u8)");
    assert_eq!(ty("q"), "i32");
    // An immutable variable may keep a literal's type (Q26.3).
    assert_eq!(ty("w"), "{integer}");
    assert_eq!(ty("r"), "&Point");
    assert_eq!(ty("g"), "gc Point");
    assert_eq!(ty("gx"), "f64");
    assert_eq!(ty("c"), "u16");
    assert_eq!(ty("wide"), "u64");
    assert_eq!(ty("text"), "&utf16");
    assert_eq!(ty("anon"), ".{ a: u8, b: bool }");
    assert_eq!(ty("looped"), "u8");
    assert_eq!(ty("neg"), "i32");
    assert_eq!(ty("range"), "Range(i32)");
}

#[test]
fn type_errors_in_bodies() {
    let (program, analysis) = check(
        "fn add(a: i32, b: i32) -> i32 { a + b }
         const Point = record { x: f64, y: f64 };
         fn wrong() -> bool { 1 }
         proc main() {
             let a: i32 = true;
             add(1);
             let p = Point{ x: 1.0 };
             p.z;
             let b: u8 = 256;
             let c: i8 = -129;
             let ok: i8 = -128;
             let d = true + false;
             let e: i32 = 5;
             e();
             let mut m = 0;
             let f = \"s\" as i32;
             let u: u32 = 1;
             let v = -u;
             let x = (1, 2).2;
             if 1 { }
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`1`: expected `bool`, found `{integer}`",
            "`true`: expected `i32`, found `bool`",
            "`add(1)`: this takes 2 arguments, but 1 was given",
            "`Point{ x: 1.0 }`: missing fields: `y`",
            "`p.z`: `Point` has no field `z`",
            "`256`: this literal doesn't fit in `u8`",
            "`129`: this literal doesn't fit in `i8`",
            "`true + false`: `+` doesn't apply to `bool`",
            "`e`: `i32` is not a routine, so it can't be called",
            "`mut m`: nothing fixes this number's type; write it, as in `let x: i32 = ..`",
            "`\"s\" as i32`: `&utf8` can't be cast to `i32` with `as`",
            "`-u`: `-` doesn't apply to `u32`",
            "`(1, 2).2`: `({integer}, {integer})` has no field `2`",
            "`1`: expected `bool`, found `{integer}`",
        ]
    );
}

#[test]
fn methods_operators_loops_and_closures_go_through_traits() {
    let (program, analysis) = check(
        "use core::ops::{Add, Index};
         const Point = record { x: i32, y: i32 };
         impl Point {
             fn new(x: i32, y: i32) -> Point { Point{ x, y } }
             fn sum(&self) -> i32 { self.x + self.y }
         }
         impl Add(Point) for Point {
             const Output = Point;
             fn add(self, other: Point) -> Point { Point::new(self.x + other.x, self.y + other.y) }
         }
         impl PartialEq for Point {
             fn eq(&self, other: &Point) -> bool { self.x == other.x }
         }
         const Grid = record { cells: [4]u8 };
         impl Index(usize) for Grid {
             const Output = u8;
             fn index(&self, at: usize) -> &u8 { &self.cells[at] }
         }
         const Shape = trait { fn area(&self) -> i32; };
         impl Shape for Point { fn area(&self) -> i32 { self.x * self.y } }
         fn area_of[S: Shape](s: &S) -> i32 { s.area() }
         fn same[T: PartialEq](a: &T, b: &T) -> bool { a == b }
         fn first(xs: Option(i32)) -> Option(i32) { let v = xs?; Some(v + 1) }
         proc main() {
             let p = Point::new(1, 2);
             let total = p.sum();
             let r = &p;
             let through = r.sum();
             let q = p + Point::new(3, 4);
             let same = p == q;
             let g = Grid{ cells: [1, 2, 3, 4] };
             let cell = g[2];
             let area = area_of(&p);
             let make = Point::new;
             let made = make(5, 6);
             let mut count: i32 = 0;
             for i in 0..10 { count += i; }
             let double = fn |a: i32| a * 2;
             let twice = double(4);
             let apply = fn |f: fn(i32) -> i32, a: i32| f(a);
             let applied = apply(fn |x| x + 1, 3);
         }",
    );
    assert_eq!(errors(&program, &analysis), Vec::<String>::new());
    let ty = |name| local(&program, &analysis, name);
    assert_eq!(ty("p"), "Point");
    assert_eq!(ty("total"), "i32");
    assert_eq!(ty("through"), "i32");
    assert_eq!(ty("q"), "Point");
    assert_eq!(ty("same"), "bool");
    assert_eq!(ty("cell"), "u8");
    assert_eq!(ty("area"), "i32");
    assert_eq!(ty("made"), "Point");
    assert_eq!(ty("i"), "i32");
    assert_eq!(ty("double"), "fn(i32) -> i32");
    assert_eq!(ty("twice"), "i32");
    assert_eq!(ty("v"), "i32");
    assert_eq!(ty("applied"), "i32");
}

#[test]
fn what_traits_reject() {
    let (program, analysis) = check(
        "const Point = record { x: i32 };
         impl Point { fn get(&self) -> i32 { self.x } }
         fn twice(x: i32) -> i32 { x.wrapping_mul(2) }
         proc main() {
             let p = Point{ x: 1 };
             p.missing();
             p.get(1);
             let added = p + p;
             let compared = p < p;
             let bad: bool = p.get();
             for i in 0..10u8 { i.whatever(); }
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`x.wrapping_mul(2)`: `i32` has no method `wrapping_mul`",
            "`p.missing()`: `Point` has no method `missing`",
            "`p.get(1)`: this takes 0 arguments, but 1 was given",
            "`p + p`: `+` doesn't apply to `Point`",
            "`p < p`: `<` doesn't apply to `Point`",
            "`p.get()`: expected `bool`, found `i32`",
            "`i.whatever()`: `u8` has no method `whatever`",
        ]
    );
}

#[test]
fn a_user_iterator_and_result_question_mark() {
    let (program, analysis) = check(
        "const Countdown = record { left: u16 };
         impl Iterator for Countdown {
             const Item = u16;
             fn next(&mut self) -> Option(Self::Item) {
                 if self.left == 0 { None } else { self.left -= 1; Some(self.left) }
             }
         }
         fn parse(ok: bool) -> Result(u8, bool) { if ok { Ok(1) } else { Err(false) } }
         fn both() -> Result(u8, bool) { let a = parse(true)?; let b = parse(false)?; Ok(a + b) }
         proc main() {
             let mut c = Countdown{ left: 3 };
             let step = c.next();
             for n in (Countdown{ left: 2 }) { let m = n; }
         }",
    );
    assert_eq!(errors(&program, &analysis), Vec::<String>::new());
    let ty = |name| local(&program, &analysis, name);
    assert_eq!(ty("step"), "Option(u16)");
    assert_eq!(ty("m"), "u16");
    assert_eq!(ty("a"), "u8");
}

#[test]
fn slices_iterate_and_index_by_ranges() {
    let (program, analysis) = check(
        "fn f(xs: &[]i64, arr: [4]u8) {
             for x in xs { let item = x; }
             let direct = IntoIterator::into_iter(xs);
             let part = &xs[1..3];
             let tail = &arr[1..];
             let r = 0..=2;
             let head = &xs[r];
             let all = &xs[..];
             let one = xs[0];
             let bad = xs[true];
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        ["`true`: expected `usize`, found `bool`"]
    );
    let ty = |name| local(&program, &analysis, name);
    // `Self::IntoIter` waits for `Self`, so the blanket `impl` over
    // iterators doesn't answer for a slice.
    assert_eq!(ty("item"), "&i64");
    assert_eq!(ty("direct"), "Iter('_, i64)");
    assert_eq!(ty("part"), "&[]i64");
    assert_eq!(ty("tail"), "&[]u8");
    assert_eq!(ty("head"), "&[]i64");
    assert_eq!(ty("all"), "&[]i64");
    assert_eq!(ty("one"), "i64");
}

#[test]
fn text_has_methods_ranges_and_equality() {
    let (program, analysis) = check(
        "fn f(t: &utf8) {
             let s = \"héllo\";
             let n = s.len();
             let part = &s[1..3];
             let tail = &\"abc\"[1..];
             let bytes = t.as_bytes();
             let same = t == s;
             let wide: &utf16 = \"hi\";
         }",
    );
    assert_eq!(errors(&program, &analysis), Vec::<String>::new());
    let ty = |name| local(&program, &analysis, name);
    // A literal nothing fixed is `&utf8`, here when a method is called
    // on it or it is indexed (Q23.8).
    assert_eq!(ty("s"), "&utf8");
    assert_eq!(ty("n"), "usize");
    assert_eq!(ty("part"), "&utf8");
    assert_eq!(ty("tail"), "&utf8");
    assert_eq!(ty("bytes"), "&[]u8");
    assert_eq!(ty("same"), "bool");
    assert_eq!(ty("wide"), "&utf16");
}

#[test]
fn initializers_delete_and_the_methods_core_gives() {
    let (program, analysis) = check(
        "use core::init::FromFields;
         use core::collections::Vec;
         const Point = record { x: i32 };
         const Params = record { size: i32 };
         const Opts = record { verbose: bool };
         impl FromFields for Opts {
             const Fields = Params;
             fn from_fields(fields: Params) -> Opts { Opts{ verbose: fields.size > 0 } }
         }
         proc main() {
             let v = Vec::[1u8, 2, 3];
             let w: Vec(i64) = Vec::[1, 2];
             let built = Vec(u16)::[7; 4];
             let o = Opts::{ size: 3 };
             let g: gc object { name: bool, .. } = gc .{ name: true };
             let gone = delete g.score;
             let xs = [1u8, 2, 3];
             let n = xs.len();
             let s: &[]u8 = &xs;
             let second = s.get(1);
             let p = gc Point{ x: 1 };
             let weak_p: weak gc Point = p;
             let back = weak_p.upgrade();
         }",
    );
    assert_eq!(errors(&program, &analysis), Vec::<String>::new());
    let ty = |name| local(&program, &analysis, name);
    assert_eq!(ty("v"), "Vec(u8)");
    assert_eq!(ty("w"), "Vec(i64)");
    assert_eq!(ty("built"), "Vec(u16)");
    assert_eq!(ty("o"), "Opts");
    assert_eq!(ty("gone"), "Result(Option(_), Fixed)");
    assert_eq!(ty("n"), "usize");
    assert_eq!(ty("second"), "Option(&u8)");
    assert_eq!(ty("back"), "Option(gc Point)");
}

#[test]
fn what_initializers_and_delete_reject() {
    let (program, analysis) = check(
        "use core::init::FromFields;
         const Point = record { x: i32 };
         const Params = record { size: i32 };
         const Opts = record { verbose: bool };
         impl FromFields for Opts {
             const Fields = Params;
             fn from_fields(fields: Params) -> Opts { Opts{ verbose: true } }
         }
         proc main() {
             let bad = Opts::{ nope: 1 };
             let p = Point::[1];
             let g: gc object { name: bool } = gc .{ name: true };
             delete g.name;
             delete g.score;
             g.score = 1;
             let view: &mut dynamic { a?: i32, b: i32 } = todo();
             let a = delete view.a;
             delete view.b;
             delete view.c;
             let r = Point{ x: 1 };
             delete r.x;
         }
         proc todo() -> &mut dynamic { a?: i32, b: i32 } { todo() }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`Opts::{ nope: 1 }`: missing fields: `size`",
            "`nope: 1`: `Params` has no field `nope`",
            "`Point::[1]`: `Point` has no list initializer: it doesn't implement `FromList`",
            "`delete g.name`: `name` can't be deleted: `object { name: bool }` guarantees it, so it always exists",
            "`delete g.score`: `object { name: bool }` has no field `score`",
            "`g.score`: `object { name: bool }` has no field `score`",
            "`delete view.b`: `b` can't be deleted: `dynamic { a?: i32, b: i32 }` guarantees it, so it always exists",
            "`delete view.c`: `dynamic { a?: i32, b: i32 }` has no field `c`",
            "`delete r.x`: `x` can't be deleted: `Point` guarantees it, so it always exists",
        ]
    );
    assert_eq!(
        local(&program, &analysis, "a"),
        "Result(Option(i32), Fixed)"
    );
}

#[test]
fn code_runs_while_checking() {
    let (program, analysis) = check(
        "fn square(x: usize) -> usize { x * x }
         fn sum_to(n: usize) -> usize {
             let mut total: usize = 0;
             let mut i: usize = 0;
             while i <= n { total += i; i += 1; }
             total
         }
         fn pick(n: u32) -> u32 {
             match n { 0 => 10, 1 | 2 => 20, 3..=9 => 30, _ => 40 }
         }
         const Side = 4;
         const Cells = square(Side);
         const Total = sum_to(4);
         const Picked = pick(5);
         fn Wide(const big: bool) -> type { if big { u64 } else { u8 } }
         fn Grid(const N: usize) -> type {
             let side = N * 2;
             record { cells: [N]u8 }
         }
         const Small: type = if Side > 10 { i64 } else { i8 };
         proc main() {
             let a: [Cells]u8 = [0; 16];
             let b: [Total]u8 = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
             let wrong: [Side]u8 = [1, 2, 3];
             let w: Wide(true) = 5;
             let narrow: Wide(false) = 300;
             let g = Grid(2){ cells: [1, 2] };
             let s: Small = 5;
             let t: i8 = s;
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`[1, 2, 3]`: expected `[Side]u8`, found `[3]u8`",
            "`300`: this literal doesn't fit in `u8`",
        ]
    );
    let ty = |name| local(&program, &analysis, name);
    assert_eq!(ty("w"), "Wide(true)");
}

#[test]
fn what_panics_while_checking_is_reported() {
    let (program, analysis) = check(
        "fn add(a: u8, b: u8) -> u8 { a + b }
         fn forever(n: u32) -> u32 { forever(n + 1) }
         fn spin() -> u32 { loop { } }
         const Over = add(200, 100);
         const Zero = 1 / (2 - 2);
         const Out = [1, 2, 3][5];
         const Deep = forever(0);
         const Long = spin();
         const Fine = add(1, 2);
         const Again = Over;
         proc main() {}",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`a + b`: evaluating this while checking panicked: integer arithmetic overflowed",
            "`1 / (2 - 2)`: evaluating this while checking panicked: an integer was divided by zero",
            "`[1, 2, 3][5]`: evaluating this while checking panicked: an index was out of bounds",
            "`Deep`: evaluating this while checking nested calls more than 256 deep",
            "`Long`: evaluating this while checking took more than 100000 calls and loop iterations",
        ]
    );
}

#[test]
fn a_reference_type_where_a_value_goes() {
    // S38: `&'a T` is a type; `&T` and `&mut T` are when `T` is one.
    let (program, analysis) = check(
        "const Bytes = &[]u8;
         const Cell = &mut i32;
         fn Borrowed('a, const T: type) -> type { &'a T }
         proc main() {
             let xs = [1u8, 2, 3];
             let b: Bytes = &xs;
             let mut n: i32 = 1;
             let c: Cell = &mut n;
             let d: Borrowed('_, u8) = &xs[0];
             let mut total: u8 = 0;
             for x in xs.iter() { total += x.*; }
             let mut it = xs.iter();
             let first = it.next();
             let wrong: Bytes = 5;
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        ["`5`: expected `&[]u8`, found `{integer}`"]
    );
    assert_eq!(local(&program, &analysis, "first"), "Option(&u8)");
    assert_eq!(local(&program, &analysis, "x"), "&u8");
}

#[test]
fn values_convert_to_views_of_what_they_guarantee() {
    let (program, analysis) = check(
        "const Point = record { x: f64, y: f64 };
         const Player = object { name: bool, _ };
         proc main() {
             let p = Point{ x: 1.0, y: 2.0 };
             let a: &dynamic { x: f64 } = &p;
             let b: &dynamic { other: i32 } = &p;
             let c: &dynamic { x: i32, y: f64 } = &p;
             let d: &dynamic { x?: i32 } = &p;
             let e: &dynamic { x?: f64, z?: u8, .. } = &p;
             let g = gc Point{ x: 0.0, y: 0.0 };
             let h: gc dynamic { y: f64 } = g;
             let o: gc Player = gc .{ name: true };
             let named: gc dynamic { name: bool } = o;
             let score: gc dynamic { score: i32 } = o;
             let maybe: gc dynamic { score?: i32, .. } = o;
             let narrower: gc dynamic { name: bool } = named;
             let from_optional: gc dynamic { score: i32 } = maybe;
             let wrong_pointer: rc dynamic { y: f64 } = g;
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`&p`: `Point` has no field `other`, which the view requires",
            "`&p`: the view's `x` is `i32`, but `Point`'s is `f64`",
            "`&p`: `Point` never has the view's `x?` as written: it is always missing",
            "`&p`: `Point` never has the view's `z?` as written: it is always missing",
            "`o`: field `score` may be missing at runtime: `Player` doesn't guarantee it; mark it optional (`score?`) and handle the `Option`, or convert with `as?`",
            "`maybe`: field `score` may be missing at runtime: `dynamic { score?: i32, .. }` doesn't guarantee it; mark it optional (`score?`) and handle the `Option`, or convert with `as?`",
            "`g`: expected `rc dynamic { y: f64 }`, found `gc Point`",
        ]
    );
}

#[test]
fn only_traits_in_scope_give_methods() {
    let (program, analysis) = check(
        "mod shapes {
             pub const Area = trait { fn area(&self) -> i32; };
             pub const Size = trait { fn area(&self) -> i32; };
             impl Area for crate::Square { fn area(&self) -> i32 { 1 } }
             impl Size for crate::Square { fn area(&self) -> i32 { 2 } }
         }
         const Square = record {};
         fn hidden(s: Square) -> i32 { s.area() }
         fn one(s: Square) -> i32 { use shapes::Area; s.area() }
         fn both(s: Square) -> i32 { use shapes::{Area, Size}; s.area() }
         fn named(s: Square) -> i32 { shapes::Size::area(&s) }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`s.area()`: `Square` has no method `area`",
            "`s.area()`: `area` is given by more than one trait in scope, `Area` and `Size`; name the trait, as in `Trait::area(x)`",
        ]
    );
}

#[test]
fn hidden_fields_stay_hidden() {
    let (program, analysis) = check(
        "use core::text::Utf8;
         use core::collections::Vec;
         mod shapes {
             pub const Secret = record { shown: i32, priv inner: i32 };
             pub fn make() -> Secret { Secret{ shown: 1, inner: 2 } }
             pub fn peek(s: &Secret) -> i32 { s.inner }
             pub mod deep { pub fn look(s: &super::Secret) -> i32 { s.inner } }
         }
         fn outside(s: &shapes::Secret) -> i32 { s.inner + s.shown }
         fn build() -> shapes::Secret { shapes::Secret{ shown: 1, inner: 2 } }
         fn pat(s: shapes::Secret) -> i32 { let shapes::Secret{ shown } = s; shown }
         fn pat_ok(s: shapes::Secret) -> i32 { let shapes::Secret{ shown, .. } = s; shown }
         fn view(s: &shapes::Secret) { let v: &dynamic { inner: i32 } = s; }
         fn text(u: &Utf8) { let b = u.bytes; let t = Utf8{ bytes: Vec::new() }; }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`s.inner`: `Secret`'s field `inner` is hidden here",
            "`shapes::Secret{ shown: 1, inner: 2 }`: a literal can't build `Secret` here: its field `inner` is hidden here, so only its own routines, `FromList` or `FromFields` build it",
            "`shapes::Secret{ shown }`: `Secret` has fields this pattern can't name here, so it needs `..`",
            "`s`: `Secret` has no field `inner`, which the view requires",
            "`u.bytes`: `Utf8`'s field `bytes` is hidden here",
            "`Utf8{ bytes: Vec::new() }`: a literal can't build `Utf8` here: its field `bytes` is hidden here, so only its own routines, `FromList` or `FromFields` build it",
        ]
    );
}

#[test]
fn frozen_objects_operator_procs_and_record_conversions() {
    let (program, analysis) = check(
        "use core::ops::Add;
         use core::text::Utf8;
         use core::collections::Vec;
         const P = record { x: i32 };
         const Shared = record { n: i32, inner: P };
         const Text = record { s: gc P };
         impl Add(Text) for Text { const Output = Text; proc add(self, o: Text) -> Text { self } }
         impl Add(P) for P { const Output = P; proc add(self, o: P) -> P { self } }
         const Named = trait { proc run(&self); fn calc(&self) -> i32; };
         impl Named for P { fn run(&self) {} proc calc(&self) -> i32 { 1 } }
         fn pure_add(a: Text, b: Text) -> Text { a + b }
         proc any_add(a: Text, b: Text) -> Text { a + b }
         proc frozen(f: frozen gc Shared, g: gc Shared) {
             f.n = 1;
             f.inner.x = 2;
             g.n = 3;
             let r = &mut f.n;
         }
         fn to_struct(p: P) -> record { x: i32 } { p }
         fn from_struct(r: record { x: i32 }) -> P { r }
         fn from_anonymous(x: i32) -> P { let a = .{ x }; a }
         fn wrong(x: i64) -> P { let a = .{ x }; a }
         fn text(bytes: Vec(u8)) -> Utf8 { let a = .{ bytes }; a }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`add`: `P` is plain data, so its operator methods stay `fn`s; a `proc` operator is for data that isn't plain, such as a `gc string`",
            "`calc`: the trait declares `calc` a `fn`, so its `impl` keeps it one",
            "`a + b`: a `fn` can't use `+` on `Text`, whose `impl` is a `proc`",
            "`f.n`: this writes into a `frozen gc Shared` object, whose fields never change once it is made",
            "`f.inner.x`: this writes into a `frozen gc Shared` object, whose fields never change once it is made",
            "`f.n`: this writes into a `frozen gc Shared` object, whose fields never change once it is made",
            "`p`: expected `record { x: i32 }`, found `P`",
            "`r`: expected `P`, found `record { x: i32 }`",
            "`a`: expected `P`, found `.{ x: i64 }`",
            "`a`: an anonymous record becomes a `Utf8` only where every field is visible, and `bytes` is hidden here",
        ]
    );
}

#[test]
fn the_review_findings_stay_fixed() {
    // A `proc` isn't a `fn`, and an `unsafe proc` isn't a `proc` (Q17.4).
    let (program, analysis) = check(
        "proc log(x: i32) {}
         unsafe proc raw() {}
         fn twice(x: i32) {}
         fn needs_fn(f: fn(i32)) { f(1); }
         proc main() {
             needs_fn(log);
             let p: proc() = raw;
             let widened: proc(i32) = twice;
             let unsafe_ok: unsafe proc() = raw;
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`log`: expected `fn(i32) -> ()`, found `proc(i32) -> ()`",
            "`raw`: expected `proc() -> ()`, found `unsafe proc() -> ()`",
        ]
    );
    // Two types that hold each other: the answer doesn't depend on which
    // is checked first.
    for order in [
        "fn na(a: A) { needs(a); } fn nb(b: B) { needs(b); }",
        "fn nb(b: B) { needs(b); } fn na(a: A) { needs(a); }",
    ] {
        let (program, analysis) = check(&format!(
            "const A = record {{ b: rc B, s: &i32 }};
             const B = record {{ a: rc A }};
             fn needs[T: Owned](x: T) {{}}
             {order}"
        ));
        let mut found = errors(&program, &analysis);
        found.sort();
        assert_eq!(
            found,
            [
                "`&i32`: a reference in a field needs a named lifetime: give the type one, as `fn S('a) -> type { record { r: &'a T } }`",
                "`needs`: `A` doesn't implement `Owned`, which `T` requires here",
                "`needs`: `B` doesn't implement `Owned`, which `T` requires here",
            ],
            "{order}"
        );
    }
    // A trait method may call the `proc` it is given; one handed on, by a
    // local or in a record, stays the caller's.
    let (program, analysis) = check(
        "proc log(x: i32) {}
         const Each = trait { fn each(self, f: proc(i32)); };
         impl Each for i32 { fn each(self, f: proc(i32)) { f(self); } }
         const Handler = record { run: proc(i32) };
         fn bound[T: Each](t: T) { t.each(proc [] |x| { log(x) }); }
         fn path() { Each::each(1i32, proc [] |x| { log(x) }); }
         fn handed[T: Each](t: T, f: proc(i32)) { t.each(f); }
         fn alias(f: proc(i32)) { let g = f; g(1); }
         fn call_run(h: Handler) { (h.run)(1); }
         fn wrap(f: proc(i32)) { call_run(Handler{ run: f }); }
         fn fresh() { call_run(Handler{ run: proc [] |x| { log(x) } }); }
         fn big() -> usize { let a = [[0u8; 65536]; 65536]; 1 }
         const Huge = big();",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`t.each(proc [] |x| { log(x) })`: a `fn` can't make this call, which runs the `proc` given as its argument 2",
            "`Each::each(1i32, proc [] |x| { log(x) })`: a `fn` can't make this call, which runs the `proc` given as its argument 2",
            "`call_run(Handler{ run: proc [] |x| { log(x) } })`: a `fn` can't make this call, which runs the `proc` given as its argument 1",
            "`Huge`: evaluating this while checking takes more than 8388608 bytes of memory",
        ]
    );
}

#[test]
fn delete_needs_mutable_access() {
    // Q36.7: through `&mut` or `gc` a view's `?` field may be deleted, and
    // a record underneath gives `Err(Fixed)` at runtime; through `&` or
    // `frozen gc` it can't be. A `dynamic` isn't `Sync`, so a frozen one
    // is refused too (Q34.2).
    let (program, analysis) = check(
        "const P = record { x: i32, y: i32 };
         proc main() {
             let mut p = P{ x: 1, y: 2 };
             let w: &dynamic { x?: i32 } = &p;
             let shared = delete w.x;
             let v: &mut dynamic { x?: i32 } = &mut p;
             let changed = delete v.x;
             let o: gc object { name: bool, .. } = gc .{ name: true };
             let added = delete o.score;
             let f: frozen gc dynamic { score?: i32, .. } = frozen gc .{ score: 1 };
             let frozen = delete f.score;
         }",
    );
    let not_sync = "`dynamic { score?: i32, .. }` isn't `Sync`, so a `frozen gc` object, which tasks may share, can't hold it: nothing reachable from one may change without synchronization, as through a `gc` or `rc` pointer, an `object` or a `dynamic`; a generic type needs the bound `T: Sync`";
    assert_eq!(
        errors(&program, &analysis),
        [
            "`delete w.x`: `delete` changes what it deletes from, and `&dynamic { x?: i32 }` gives no mutable access; use `&mut` or a `gc` pointer",
            &format!("`frozen gc dynamic {{ score?: i32, .. }}`: {not_sync}"),
            &format!("`frozen gc .{{ score: 1 }}`: {not_sync}"),
            "`delete f.score`: `delete` changes what it deletes from, and `frozen gc dynamic { score?: i32, .. }` gives no mutable access; use `&mut` or a `gc` pointer",
        ]
    );
    assert_eq!(
        local(&program, &analysis, "changed"),
        "Result(Option(i32), Fixed)"
    );
}

#[test]
fn a_compound_assignment_uses_its_own_trait() {
    // `a += b` calls `AddAssign`, as Rust's does; `Add` alone isn't
    // enough, and `AddAssign` alone is.
    let (program, analysis) = check(
        "use core::ops::{Add, AddAssign};
         const Only = record { n: i32 };
         impl Add(i32) for Only { const Output = Only; fn add(self, r: i32) -> Only { self } }
         const Acc = record { n: i32 };
         impl AddAssign(i32) for Acc { fn add_assign(&mut self, r: i32) { self.n += r; } }
         proc main() {
             let mut o = Only{ n: 0 };
             o += 1;
             let mut a = Acc{ n: 0 };
             a += 1;
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        ["`o += 1`: `+=` doesn't apply to `Only`"]
    );
}

/// A chain of `impl[T: M{n-1}] M{n} for T`, `links` long, ending in
/// `proc main() { 1i64.m{links}() }`. `M0` is implemented by `i64` only
/// when `rooted`.
fn bound_chain(links: usize, rooted: bool) -> String {
    let mut source = String::from("const M0 = trait { fn m0(&self) -> i64; };\n");
    if rooted {
        source.push_str("impl M0 for i64 { fn m0(&self) -> i64 { 0 } }\n");
    }
    for n in 1..=links {
        let before = n - 1;
        source.push_str(&format!(
            "const M{n} = trait {{ fn m{n}(&self) -> i64; }};\n\
             impl[T: M{before}] M{n} for T {{ fn m{n}(&self) -> i64 {{ 1 }} }}\n"
        ));
    }
    source.push_str(&format!(
        "proc main() -> i64 {{ let v: i64 = 5; v.m{links}() }}"
    ));
    source
}

#[test]
fn a_bound_chain_of_any_length_is_decided_by_its_root() {
    // The chain's length must not change the answer: the cut-off used to
    // make every bound past the fourth hold.
    for links in [1, 3, 4, 5, 6, 12, 40] {
        let (program, analysis) = check(&bound_chain(links, true));
        assert_eq!(
            errors(&program, &analysis),
            Vec::<String>::new(),
            "{links} links, rooted"
        );
        let (program, analysis) = check(&bound_chain(links, false));
        assert_eq!(
            errors(&program, &analysis),
            [format!("`v.m{links}()`: `i64` has no method `m{links}`")],
            "{links} links, unrooted"
        );
    }
}

/// `trait S{links}: S{links-1}: .. : S0`, each with one method `s{n}`.
fn supertrait_chain(links: usize) -> String {
    let mut source = String::from("const S0 = trait { fn s0(&self) -> i64; };\n");
    for n in 1..=links {
        source.push_str(&format!(
            "const S{n} = trait: S{} {{ fn s{n}(&self) -> i64; }};\n",
            n - 1
        ));
    }
    source
}

#[test]
fn a_supertrait_is_seen_at_any_depth() {
    for links in [1, 4, 5, 9, 30] {
        let mut source = supertrait_chain(links);
        // Through the bound's own members, and through a call that needs
        // the root trait of what the bound names.
        source.push_str(&format!(
            "fn need0[T: S0](x: &T) -> i64 {{ x.s0() }}
             fn deep[T: S{links}](x: &T) -> i64 {{ x.s0() + x.s{links}() + need0(x) }}
             proc main() {{}}"
        ));
        let (program, analysis) = check(&source);
        assert_eq!(
            errors(&program, &analysis),
            Vec::<String>::new(),
            "{links} links"
        );
    }
}

#[test]
fn a_supertrait_chain_does_not_give_what_it_does_not_name() {
    let mut source = supertrait_chain(8);
    source.push_str(
        "const Other = trait { fn other(&self) -> i64; };
         fn deep[T: S8](x: &T) -> i64 { x.other() }
         fn need_other[T: Other](x: &T) -> i64 { 0 }
         fn pass[T: S8](x: &T) -> i64 { need_other(x) }
         proc main() {}",
    );
    let (program, analysis) = check(&source);
    assert_eq!(
        errors(&program, &analysis),
        [
            "`x.other()`: `T` has no method `other`",
            "`need_other`: `T` doesn't implement `Other`, which `T` requires here"
        ]
    );
}

#[test]
fn supertraits_that_name_each_other_end() {
    let (program, analysis) = check(
        "const A = trait: B { fn a(&self) -> i64; };
         const B = trait: A { fn b(&self) -> i64; };
         fn f[T: A](x: &T) -> i64 { x.b() }
         proc main() {}",
    );
    let found = errors(&program, &analysis);
    assert!(
        found.iter().all(|e| !e.contains("has no method")),
        "{found:?}"
    );
}

#[test]
fn bounds_that_need_each_other_prove_nothing() {
    let (program, analysis) = check(
        "const A = trait { fn a(&self) -> i64; };
         const B = trait { fn b(&self) -> i64; };
         impl[T: A] B for T { fn b(&self) -> i64 { 1 } }
         impl[T: B] A for T { fn a(&self) -> i64 { 1 } }
         impl[T: S2] S2 for T { fn s(&self) -> i64 { 1 } }
         const S2 = trait { fn s(&self) -> i64; };
         proc main() -> i64 { let v: i64 = 5; v.a() + v.s() }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`v.a()`: `i64` has no method `a`",
            "`v.s()`: `i64` has no method `s`"
        ]
    );
}

#[test]
fn a_view_never_holds_a_borrow() {
    // Q45.6: a `dynamic` value holds no borrowed lifetime, since `as?`
    // may cast it back where no lifetime can be checked.
    let (program, analysis) = check(
        "fn H('a) -> type { record { v: &'a i64 } }
         const Plain = record { n: i64 };
         proc f['a](x: &'a i64) {
             let r: H('a) = .{ v: x };
             let d: &dynamic { v: &'a i64 } = &r;
             let p = Plain{ n: 1 };
             let e: &dynamic { n: i64 } = &p;
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`&r`: `H('a)` holds a reference, so it can't be seen as `dynamic`: a `dynamic` value holds no borrow"
        ]
    );
}

/// `core::marker::without` runs while checking, on type values: it gives
/// up a marker on a record or enum written in place, whether the body
/// writes it in the call or computes it first (Q34.4).
#[test]
fn without_gives_up_a_marker() {
    let (program, analysis) = check(
        "use core::marker::{without, Plain, Send};
         fn Build(const not_plain: bool) -> type {
             let base = record { foo: bool };
             if not_plain { without(base, Plain) } else { base }
         }
         fn Direct(const T: type) -> type { without(record { x: T }, Plain) }
         fn Twice(const T: type) -> type {
             let t = without(record { x: T }, Plain);
             without(t, Send)
         }
         const W: type = without(record { x: i32 }, Plain);
         const Point = record { x: i32 };
         fn Named(const b: bool) -> type { if b { without(Point, Plain) } else { Point } }
         fn NotMarker(const T: type) -> type { without(record { x: T }, Point) }
         fn needs[T: Plain](x: T) {}
         fn needs_send[T: Send](x: T) {}
         proc main() {
             let a: Build(true) = .{ foo: true };
             let b: Build(false) = .{ foo: true };
             let c: Direct(i32) = .{ x: 1 };
             let t: Twice(i32) = .{ x: 1 };
             let w: W = .{ x: 1 };
             let n: Named(true) = .{ x: 1 };
             needs(a);
             needs(b);
             needs(c);
             needs_send(t);
             needs(w);
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`without(Point, Plain)`: evaluating this while checking panicked: `without` gives up a marker only on a record, object, view or enum written in place: a named type gives it up in its own header",
            "`Point`: expected `constraint`, found `type`",
            "`needs`: `Build(true)` doesn't implement `Plain`, which `T` requires here",
            "`needs`: `Direct(i32)` doesn't implement `Plain`, which `T` requires here",
            "`needs_send`: `Twice(i32)` doesn't implement `Send`, which `T` requires here",
            "`needs`: `record: !Plain { x: i32 }` doesn't implement `Plain`, which `T` requires here",
        ]
    );
}

/// A blanket `impl` whose generic parameter only the trait's arguments
/// name, as `U` in `impl[T, U: Make(T)] Into2(U) for T`: a path through
/// `U` finds `U`'s member, and `U`'s bound is checked once inference fixes
/// `U`, so a call no `impl` backs is reported.
#[test]
fn an_impl_parameter_only_the_trait_names_is_found_and_checked() {
    let (program, analysis) = check(
        "fn Make(const T: type) -> constraint { trait { fn make(value: T) -> Self; } }
         fn Into2(const T: type) -> constraint { trait { fn into2(self) -> T; } }
         impl[T, U: Make(T)] Into2(U) for T { fn into2(self) -> U { U::make(self) } }
         impl Make(u8) for u16 { fn make(value: u8) -> u16 { value as u16 } }
         proc main() {
             let ok: u16 = 7u8.into2();
             let bad: bool = 7u8.into2();
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        ["`7u8.into2()`: `bool` doesn't implement `Make(u8)`, which `U` requires here"]
    );
}

#[test]
fn a_name_two_bounds_give_is_ambiguous_however_it_is_reached() {
    // The same rule as for a concrete type (Q35.5): a method call, the
    // path form, a `dyn` value, a trait's own default method, and a trait
    // whose supertrait declares the name too.
    let traits = "const A = trait { fn m(&self) -> i64; };\n\
                  const B = trait { fn m(&self) -> i64; };\n\
                  const Sub = trait: A { fn m(&self) -> i64; };\n";
    for user in [
        "fn f[T: A + B](t: T) -> i64 { t.m() }",
        "fn f[T: A + B](t: &T) -> i64 { T::m(t) }",
        "fn f(t: &dyn A + B) -> i64 { t.m() }",
        "fn f[T: Sub](t: T) -> i64 { t.m() }",
        "const C = trait: A + B { fn n(&self) -> i64 { self.m() } };",
    ] {
        let (program, analysis) = check(&format!("{traits}{user}\nproc main() {{}}"));
        let errors = errors(&program, &analysis);
        assert!(
            errors.len() == 1 && errors[0].contains("`m` is given by more than one trait"),
            "{user}: {errors:?}"
        );
    }
}

#[test]
fn one_trait_reached_twice_is_not_ambiguous() {
    let traits = "const A = trait { fn m(&self) -> i64; };\n\
                  const B = trait: A { fn b(&self) -> i64; };\n\
                  const C = trait: A { fn c(&self) -> i64; };\n";
    for user in [
        "fn f[T: A + A](t: T) -> i64 { t.m() }",
        "fn f[T: A + B](t: T) -> i64 { t.m() }",
        "fn f[T: B + C](t: T) -> i64 { t.m() + t.b() + t.c() }",
        "const D = trait: B + C { fn n(&self) -> i64 { self.m() } };",
    ] {
        let (program, analysis) = check(&format!("{traits}{user}\nproc main() {{}}"));
        assert_eq!(errors(&program, &analysis), Vec::<String>::new(), "{user}");
    }
}

#[test]
fn a_trait_call_with_no_impl_is_an_error() {
    // `Trait::m(x)`, written or desugared from `for` and `?`, needs an
    // `impl` for `Self` just as a method call does.
    let traits = "const A = trait { fn m(&self) -> i64; };\n\
                  const Make = trait { fn make() -> Self; };\n\
                  const R = record { x: i64 };\n";
    for (body, ty, bound) in [
        ("let v = 5i64; A::m(&v)", "i64", "A"),
        ("let v = R { x: 1 }; A::m(&v)", "R", "A"),
        ("let v = (1i64, true); A::m(&v)", "(i64, bool)", "A"),
        ("let v: bool = Make::make(); 0", "bool", "Make"),
        ("for k in 5i64 {} 0", "i64", "IntoIterator"),
        ("let v = R { x: 1 }; for k in v {} 0", "R", "IntoIterator"),
        ("let a = 1i64; let b = a?; 0", "i64", "Try"),
        ("let a = true; a?; 0", "bool", "Try"),
    ] {
        let (program, analysis) = check(&format!("{traits}proc main() -> i64 {{ {body} }}"));
        let errors = errors(&program, &analysis);
        let wanted = format!("`{ty}` doesn't implement `{bound}");
        assert!(
            errors.iter().any(|e| e.contains(&wanted)),
            "{body}: {errors:?}"
        );
    }
}

#[test]
fn a_trait_call_the_bounds_or_an_impl_allow_is_accepted() {
    let traits = "const A = trait { fn m(&self) -> i64; };\n\
                  const B = trait: A { fn b(&self) -> i64; };\n\
                  impl A for i64 { fn m(&self) -> i64 { 1 } }\n";
    for user in [
        "fn f() -> i64 { let v = 5i64; A::m(&v) }",
        "fn f[T: A](t: &T) -> i64 { A::m(t) }",
        "fn f[T: B](t: &T) -> i64 { A::m(t) }",
        "fn f(t: &dyn A) -> i64 { A::m(t) }",
        "fn g[T: A + ?Sized](t: &T) -> i64 { t.m() } fn f(t: &dyn A) -> i64 { g(t) }",
        "fn g[T: A + ?Sized](t: &T) -> i64 { t.m() } fn f(t: &dyn B) -> i64 { g(t) }",
        "const C = trait: A { fn n(&self) -> i64 { A::m(self) } };",
        "fn g[T: A + ?Sized](t: &T) -> i64 { t.m() } \
         const C = trait: A { fn n(&self) -> i64 { g(self) } };",
        "proc f() { for k in [1i64, 2].iter() {} for k in 0i64..3 {} }",
    ] {
        let (program, analysis) = check(&format!("{traits}{user}\nproc main() {{}}"));
        assert_eq!(errors(&program, &analysis), Vec::<String>::new(), "{user}");
    }
}

#[test]
fn an_impls_bounds_are_checked_once_its_trait_arguments_are_known() {
    // `E` is named only by the trait, and `F`'s bound asks about it: the
    // argument fixes `E` first, so the bound doesn't pick an `E` itself.
    let traits = "fn G(const R: type) -> constraint { trait { fn take(r: R) -> i64; } }\n\
                  fn W(const T: type) -> type { record { x: T } }\n\
                  impl[E, F: From(E)] G(E) for W(F) { fn take(r: E) -> i64 { 1 } }\n\
                  fn g[S: G(i32)]() -> i64 { 0 }\n";
    for (ty, holds) in [
        ("W(i32)", true),
        ("W(i64)", true),
        ("W(i16)", false),
        ("W(bool)", false),
    ] {
        let source = format!("{traits}proc main() -> i64 {{ g::[{ty}]() }}");
        let (program, analysis) = check(&source);
        let errors = errors(&program, &analysis);
        assert_eq!(errors.is_empty(), holds, "{ty}: {errors:?}");
    }
    let source = "use core::ops::FromResidual;\n\
                  fn g[S: FromResidual(Result(never, i32))]() -> i64 { 0 }\n\
                  proc main() -> i64 { g::[Result(i32, i64)]() + g::[Result(u8, i32)]() }";
    let (program, analysis) = check(source);
    assert_eq!(errors(&program, &analysis), Vec::<String>::new());
}

#[test]
fn an_impl_type_parameter_nothing_names_is_an_error() {
    // Nothing at a use could say what `U` is (Rust's E0207), so the call
    // could never be lowered.
    let traits = "const Tr = trait { fn g(&self) -> i64; };\n\
                  fn G(const R: type) -> constraint { trait { fn take(r: R) -> i64; } }\n\
                  fn W(const T: type) -> type { record { x: T } }\n";
    for (header, named) in [
        ("impl[U] Tr for u8", false),
        ("impl[T, U] Tr for W(T)", false),
        ("impl[U: Tr] Tr for u8", false),
        ("impl[T] Tr for W(T)", true),
        ("impl[T] Tr for []T", true),
        ("impl[T] Tr for [4]T", true),
        ("impl['a, T] Tr for &'a T", true),
        ("impl[T] Tr for (u8, T)", true),
        ("impl[T] G(T) for u8", true),
        ("impl[T] G(W(T)) for u8", true),
        ("impl[T, I: Iterator[Item = T]] Tr for W(I)", true),
        // A value is named by a whole length or argument, not by what is
        // computed from it.
        ("impl[N: usize] Tr for u8", false),
        ("impl[N: usize] Tr for [N + 1]u8", false),
        ("impl[N: usize] Tr for [N]u8", true),
        ("impl[N: usize] Tr for &[2][N]u8", true),
        ("impl[N: usize] G([N]u8) for u8", true),
    ] {
        // Only the header is under test, so the body may be left out.
        let body = if header.contains(" G(") {
            ""
        } else {
            "fn g(&self) -> i64 { 1 }"
        };
        let source = format!("{traits}{header} {{ {body} }}\nproc main() {{}}");
        let (program, analysis) = check(&source);
        let errors = errors(&program, &analysis);
        let reported = errors.iter().any(|e| e.contains("nothing here names"));
        assert_eq!(reported, !named, "{header}: {errors:?}");
    }
}

#[test]
fn a_lifetime_is_declared_before_it_is_used() {
    // Q33: in brackets, or for a type-building `fn` in its parentheses.
    for source in [
        "fn f(x: &i64) -> i64 { let y: &'zz i64 = x; y.* }",
        "fn f(x: &'zz i64) {}",
        "fn f(x: &i64) -> &'zz i64 { x }",
        "fn f[T](x: &'zz T) {}",
        "fn f['a: 'zz](x: &'a i64) {}",
        "const S = record { r: &'zz i64 };",
        "const S = record { r: &'static i64 };",
        "fn S(const T: type) -> type { record { r: &'zz T } }",
        "fn S('a) -> type { record { r: &'a i64 } }\n fn f(s: S('zz)) {}",
        "const P = record {};\n impl P { fn f(&self, x: &'zz i64) {} }",
        "const Tr = trait { fn f(x: &'zz i64); };",
        "fn f(g: fn(&'zz i64)) {}",
        "fn f['a](x: &'a i64) {}\n fn g(x: &'a i64) {}",
    ] {
        let (program, analysis) = check(source);
        let found = errors(&program, &analysis);
        assert!(
            found.iter().any(|e| e.contains("isn't declared")),
            "{source}: {found:?}"
        );
    }
    for source in [
        "fn f(x: &'_ i64) {}",
        "fn f['a, 'b: 'a](x: &'b i64) -> &'a i64 { let y: &'a i64 = x; y }",
        "fn S('a) -> type { record { r: &'a i64 } }\n fn f['b](s: S('b)) {}",
        "fn S('a) -> type { record { r: &'a i64 } }\n impl['c] S('c) { fn f['d](&self, x: &'d i64) -> &'c i64 { self.r } }",
        "fn Get('a) -> constraint { trait { fn get(&self) -> &'a i64; } }",
        "fn f['a](x: &'a i64) { let g = fn |y: &'a i64| y.*; }",
    ] {
        let (program, analysis) = check(source);
        assert_eq!(
            errors(&program, &analysis),
            Vec::<String>::new(),
            "{source}"
        );
    }
}

#[test]
fn only_a_trait_is_named_where_a_trait_goes() {
    const DECLS: &str = "const T = trait {};
         const U = trait {};
         const Both: constraint = T + U;
         const Alias = T;
         fn Get(const X: type) -> constraint { trait { fn get(&self) -> X; } }
         const R = record { a: i64 };
         const E = enum { A };
         const S = record {};\n";
    // Every kind of non-trait, in every position that names a trait.
    for not in ["i64", "R", "E"] {
        for use_of in [
            format!("fn f(x: &dyn {not}) {{}}"),
            format!("fn f(x: &dyn T + {not}) {{}}"),
            format!("fn f[X: T + {not}](x: &X) {{}}"),
            format!("const V = trait: {not} {{}};"),
            format!("impl {not} for S {{}}"),
        ] {
            let (program, analysis) = check(&format!("{DECLS}{use_of}"));
            let found = errors(&program, &analysis);
            assert!(
                found.iter().any(|m| m.contains("this names no trait")),
                "`{use_of}`: {found:?}"
            );
        }
    }
    // A type parameter is a type, not a trait.
    let (program, analysis) = check(&format!("{DECLS}fn f[X](x: &dyn X) {{}}"));
    let found = errors(&program, &analysis);
    assert!(
        found.iter().any(|m| m.contains("this names no trait")),
        "{found:?}"
    );
    for use_of in [
        "fn f(x: &dyn T) {}",
        "fn f(x: &dyn Both) {}",
        "fn f(x: &dyn Alias) {}",
        "fn f(x: &dyn Get(i64)) {}",
        "fn f(x: &dyn T + U) {}",
        "fn f[X: Both + Get(R)](x: &X) {}",
        "fn f[X: T + ?Sized](x: &X) {}",
        "const V = trait: T + Get(i64) {};",
        "impl T for S {}",
        "impl Alias for S {}",
    ] {
        let (program, analysis) = check(&format!("{DECLS}{use_of}"));
        let found = errors(&program, &analysis);
        assert!(found.is_empty(), "`{use_of}`: {found:?}");
    }
}

#[test]
fn a_trait_objects_arguments_are_substituted_and_inferred() {
    // A parameter inside `dyn` is the call's, wherever in the arguments it
    // is, and is inferred from either side.
    const GET: &str = "fn Get(const X: type) -> constraint { trait { fn get(&self) -> X; } } \
         const P = record {}; impl Get((i64, u8)) for P { fn get(&self) -> (i64, u8) { (1, 2) } }";
    for body in [
        "fn f[T](x: &dyn Get(T)) -> T { x.get() } \
         proc main() { let p = P{}; let v: (i64, u8) = f(&p); }",
        "fn f[T, U](x: &dyn Get((T, U))) -> (U, T) { let (a, b) = x.get(); (b, a) } \
         proc main() { let p = P{}; let v: (u8, i64) = f(&p); }",
        "fn f[T](x: &dyn Get((T, T))) {} \
         fn g(x: &dyn Get((i64, i64))) { f(x) } proc main() {}",
        "fn f[T](x: &dyn Get(T)) -> T { x.get() } \
         fn g[U](x: &dyn Get(U)) -> U { f(x) } proc main() {}",
    ] {
        let (program, analysis) = check(&format!("{GET} {body}"));
        assert_eq!(errors(&program, &analysis), Vec::<String>::new(), "{body}");
    }
    for body in [
        "fn f[T](x: &dyn Get(T)) -> T { x.get() } \
         proc main() { let p = P{}; let v: (i64, i64) = f(&p); }",
        "fn f[T](x: &dyn Get((T, T))) {} \
         fn g(x: &dyn Get((i64, u8))) { f(x) } proc main() {}",
    ] {
        let (program, analysis) = check(&format!("{GET} {body}"));
        assert_eq!(errors(&program, &analysis).len(), 1, "{body}");
    }
}
