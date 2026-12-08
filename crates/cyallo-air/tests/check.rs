//! Stage 3 of type checking: bodies, with methods and traits.

use cyallo_air::{Analysis, MemoryLoader, Options, Program, load_with_core};
use cyallo_eval::analyze;
use cyallo_hir::hir::{BindingName, PatKind};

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
                format!("`{text}`: {e}")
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
    assert_eq!(ty("direct"), "Iter('a, i64)");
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
         use core::vec::Vec;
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
fn markers_are_computed_and_copy_is_checked() {
    let (program, analysis) = check(
        "use core::vec::Vec;
         const P = record { x: i32, y: f64 };
         const G = record { p: gc P };
         pub const Promise = record: !Plain { x: i32 };
         fn Sink(const T: type) -> type { record: !Plain { x: T } }
         const Tree = record { kids: Vec(Tree) };
         const H = record { v: Vec(i32) };
         impl Copy for P {}
         impl Copy for G {}
         impl Copy for H {}
         impl Plain for G {}
         fn needs[T: Plain](x: T) {}
         fn generic[T](x: T) { needs(x); }
         fn bounded[T: Copy](x: T) { needs(x); }
         proc main() {
             needs(P{ x: 1, y: 2.0 });
             needs(G{ p: gc P{ x: 1, y: 2.0 } });
             needs(Promise{ x: 1 });
             let s: Sink(i32) = .{ x: 1 };
             needs(s);
             needs(Tree{ kids: Vec::new() });
             let v: Vec(gc P) = Vec::new();
             needs(v);
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`Copy`: `G` can't be `Copy`: it isn't plain data",
            "`Copy`: `H` can't be `Copy`: its field `v` is a `Vec(i32)`, which isn't `Copy`",
            "`Plain`: `Plain` is computed from a type's fields: only `core` writes an `impl` of it, and a type gives it up in its header, as `record: !Plain { .. }`",
            "`needs`: `T` doesn't implement `Plain`, which `T` requires here",
            "`needs`: `G` doesn't implement `Plain`, which `T` requires here",
            "`needs`: `Promise` doesn't implement `Plain`, which `T` requires here",
            "`needs`: `Sink(i32)` doesn't implement `Plain`, which `T` requires here",
            "`needs`: `Vec(gc P)` doesn't implement `Plain`, which `T` requires here",
        ]
    );
}

#[test]
fn copy_is_opted_into_with_no_header() {
    let (program, analysis) = check(
        "use core::vec::Vec;
         fn Pair(const T: type) -> type { record { a: T, b: T } }
         fn One(const T: type) -> type { record { a: T } }
         fn Two(const T: type) -> type { record { a: T } }
         const Show = trait { fn show(&self) -> i32; };
         impl Copy for Pair {}
         impl[T] Copy for One(T) {}
         impl Copy for Two(i32) {}
         impl Copy for (i32, i32) {}
         impl Show for Pair {}
         fn take[T: Copy](x: T) {}
         fn bounded[T: Copy](p: Pair(T)) { take(p); }
         fn unbounded[T](p: Pair(T)) { take(p); }
         proc main() {
             let v: Vec(i32) = Vec::new();
             let q: Pair(i32) = .{ a: 1, b: 2 };
             take(q);
             take(q);
             let r: Pair(&Vec(i32)) = .{ a: &v, b: &v };
             take(r);
             let w: Pair(Vec(i32)) = .{ a: Vec::new(), b: Vec::new() };
             take(w);
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`Copy`: a `Copy` impl takes no header: a type is `Copy` wherever each of its fields is, so `impl Copy for Pair {}` covers every `Pair(T)` that can be",
            "`Two(i32)`: `impl Copy` names a type's item, as `impl Copy for Point {}`, or a type-building `fn` alone, as `impl Copy for Pair {}`",
            "`(i32, i32)`: `impl Copy` names a type's item, as `impl Copy for Point {}`, or a type-building `fn` alone, as `impl Copy for Pair {}`",
            "`Pair`: this type takes 1 argument, but 0 were given",
            "`take`: `Pair(T)` doesn't implement `Copy`, which `T` requires here",
            "`take`: `Pair(Vec(i32))` doesn't implement `Copy`, which `T` requires here",
        ]
    );
}

#[test]
fn a_reference_is_seen_as_a_trait_object() {
    let (program, analysis) = check(
        "fn Hold('a) -> type { record { r: &'a i32 } }
         const P = record { x: i32 };
         const Q = record { x: i32 };
         const Show = trait { fn show(&self) -> i32; };
         const Eat = trait { fn eat(self); };
         const Make = trait { fn make(&self) -> Self; fn n(&self) -> i32; };
         const Sized2 = trait { const N: i32; };
         impl Show for P { fn show(&self) -> i32 { self.x } }
         impl Eat for P { fn eat(self) {} }
         impl Make for P { fn make(&self) -> P { P { x: 1 } } fn n(&self) -> i32 { 1 } }
         impl Sized2 for P { const N: i32 = 1; }
         impl['a] Show for Hold('a) { fn show(&self) -> i32 { 1 } }
         fn call(d: &dyn Show) -> i32 { d.show() }
         proc main() {
             let p = P { x: 1 };
             let q = Q { x: 1 };
             let s: [2]i32 = [1, 2];
             let ok: &dyn Show = &p;
             let n = call(&p) + ok.show();
             let a: &dyn Show = &q;
             let b: &dyn Eat = &p;
             b.eat();
             let c: &dyn Make = &p;
             let m = c.make();
             let k = c.n();
             let z: &dyn Sized2 = &p;
             let d: &dyn Show = &s[..];
             let back = ok as? &P;
             let e = ok as? &mut P;
             let f = ok as? P;
             let g = ok as? &Q;
             let h = ok as? &Hold('_);
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`&q`: `Q` doesn't implement `Show`, so it can't be seen as `dyn Show`",
            "`b.eat()`: `eat` can't be called through `dyn Eat`: only a method taking `&self` or `&mut self`, with no parameters in brackets and no other `Self`, is in its vtable",
            "`c.make()`: `make` can't be called through `dyn Make`: only a method taking `&self` or `&mut self`, with no parameters in brackets and no other `Self`, is in its vtable",
            "`&p`: `Sized2` can't be used as `dyn Sized2`: its member `N` is a `const`, which a trait object has no value for",
            "`&s[..]`: `[]i32` has no size known while checking, so it can't be seen as a trait object",
            "`ok as? &mut P`: a `dyn Show` is found again as a reference to a sized type, as `as? &T`, and as `&mut` only through `&mut dyn Show`, not as `&mut P`",
            "`ok as? P`: a `dyn Show` is found again as a reference to a sized type, as `as? &T`, and as `&mut` only through `&mut dyn Show`, not as `P`",
            "`ok as? &Q`: `Q` doesn't implement every trait of `dyn Show`, so a `dyn Show` is never one",
            "`ok as? &Hold('_)`: `Hold('_)` holds a reference, so it can't be found again behind a `dyn Show`, which keeps none of its lifetimes",
        ]
    );
}

#[test]
fn a_fn_stays_pure() {
    let (program, analysis) = check(
        "use core::vec::Vec;
         const P = record { x: i32 };
         const Handler = record { run: proc(i32) };
         fn read(g: gc P) -> i32 { g.x }
         fn frozen(g: frozen gc P) -> i32 { g.x }
         fn alloc() -> gc P { gc P{ x: 1 } }
         proc log(x: i32) {}
         fn calls_proc() { log(1); }
         fn apply(f: proc(i32), x: i32) { f(x); }
         fn via(h: &Handler) { (h.run)(1); }
         fn pass(f: proc(i32)) { apply(f, 2); }
         fn ignore(f: proc(i32)) {}
         fn uses_apply() { apply(proc [] |x| {}, 1); }
         fn uses_pass() { pass(proc [] |x| {}); }
         fn uses_ignore() { ignore(proc [] |x| {}); }
         fn uses_fn() { apply(fn |x| {}, 1); }
         fn fill[T](v: &mut Vec(T), x: T) { v.push(x); }
         fn fill_plain[T: Plain](v: &mut Vec(T), x: T) { v.push(x); }
         fn local_mut() { let mut v: Vec(gc P) = Vec::new(); let r = &mut v; }
         fn plain_mut() { let mut v: Vec(i32) = Vec::new(); v.push(1); }
         unsafe proc raw() {}
         proc safe() { unsafe { raw(); } }
         proc unsafe_outside() { raw(); }
         proc main() { apply(proc [] |x| {}, 1); log(2); }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`g.x`: a `fn` can't read or write through `gc P`: another pointer may change it",
            "`gc P{ x: 1 }`: a `fn` can't allocate on the collected heap: a new object's identity can be observed",
            "`log(1)`: a `fn` can't call the `proc` `log`",
            "`apply(proc [] |x| {}, 1)`: a `fn` can't make this call, which runs the `proc` given as its argument 1",
            "`pass(proc [] |x| {})`: a `fn` can't make this call, which runs the `proc` given as its argument 1",
            "`v`: a `fn` can't take `&mut` to `Vec(T)`, which isn't plain data",
            "`&mut v`: a `fn` can't take `&mut` to `Vec(gc P)`, which isn't plain data",
            "`raw()`: this calls an `unsafe proc`, so it goes in an `unsafe { .. }` block, where its caller answers for what the compiler can't check",
        ]
    );
}

#[test]
fn a_maybe_plain_parameter_keeps_a_fn_pure_for_plain_data() {
    // Q36.8: a `fn` may take `&mut W` for `W: ?Plain`; a call that gives it
    // data that isn't plain is impure (Q29). Q35.4: a `&mut self` member
    // may be a `proc` on data that isn't plain.
    let (program, analysis) = check(
        "const P = record { x: i32 };
         const Host = record { g: gc P };
         const Buf = record { n: i32 };
         const Sink = trait { fn put(&mut self, x: i32); };
         impl Sink for Buf { fn put(&mut self, x: i32) { self.n = x; } }
         impl Sink for Host { proc put(&mut self, x: i32) { self.g.x = x; } }
         impl Sink for P { proc put(&mut self, x: i32) { self.x = x; } }
         fn passes_on[W: Sink + ?Plain](out: &mut W) { out.put(1); }
         fn unbounded[W: Sink](out: &mut W) { out.put(1); }
         fn pure_use(b: &mut Buf) { passes_on(b); }
         fn impure_use(h: &mut Host) { passes_on(h); }
         proc host_use(h: &mut Host) { passes_on(h); }
         proc main() {}",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`put`: `P` is plain data, so this member stays a `fn`; a `proc` one is for data that isn't plain, such as a sink that writes to the host",
            "`out`: a `fn` can't take `&mut` to `W`, which isn't plain data",
            "`h`: a `fn` can't take `&mut` to `Host`, which isn't plain data",
        ]
    );
}

#[test]
fn hidden_fields_stay_hidden() {
    let (program, analysis) = check(
        "use core::text::Utf8;
         use core::vec::Vec;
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
         use core::vec::Vec;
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
         fn path() { Each::each(1, proc [] |x| { log(x) }); }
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
            "`Each::each(1, proc [] |x| { log(x) })`: a `fn` can't make this call, which runs the `proc` given as its argument 2",
            "`call_run(Handler{ run: proc [] |x| { log(x) } })`: a `fn` can't make this call, which runs the `proc` given as its argument 1",
            "`Huge`: evaluating this while checking takes more than 8388608 bytes of memory",
        ]
    );
}

#[test]
fn delete_needs_mutable_access() {
    // Q36.7: through `&mut` or `gc` a view's `?` field may be deleted, and
    // a record underneath gives `Err(Fixed)` at runtime; through `&` or
    // `frozen gc` it can't be.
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
    assert_eq!(
        errors(&program, &analysis),
        [
            "`delete w.x`: `delete` changes what it deletes from, and `&dynamic { x?: i32 }` gives no mutable access; use `&mut` or a `gc` pointer",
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

#[test]
fn pipes_build_types() {
    let (program, analysis) = check(
        "use core::marker::{without, Plain};
         fn Build(const not_plain: bool) -> type {
             record { foo: bool } |> if not_plain { without($, Plain) } else { $ }
         }
         fn Opaque(const T: type) -> type { record { x: T } |> without($, Plain) }
         fn needs[T: Plain](x: T) {}
         proc main() {
             let a: Build(true) = .{ foo: true };
             let b: Build(false) = .{ foo: true };
             let c: Opaque(i32) = .{ x: 1 };
             needs(a);
             needs(b);
             needs(c);
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`needs`: `Build(true)` doesn't implement `Plain`, which `T` requires here",
            "`needs`: `Opaque(i32)` doesn't implement `Plain`, which `T` requires here",
        ]
    );
}

#[test]
fn a_piped_value_unknown_while_checking_is_no_const_argument() {
    let (program, analysis) = check(
        "fn take(const N: usize) -> usize { N }
         proc main(n: usize) -> usize { n |> take($) }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`$`: this argument must be known while checking: it can use literals, `const`s, \
             `const` parameters and what `fn`s compute from them, but no value only a run has"
        ]
    );
}

/// Each kind of value a type's argument can be, as (name, the parameter's
/// type, declarations it needs, a value, the same value written another
/// way, and a different value).
const ARGUMENT_KINDS: [(&str, &str, &str, &str, &str, &str); 13] = [
    ("bool", "bool", "", "true", "!false", "false"),
    ("char", "char", "", "'x'", "'x'", "'y'"),
    ("u8", "u8", "", "7", "3 + 4", "8"),
    ("i64", "i64", "", "-5", "0 - 5", "5"),
    ("f64", "f64", "", "1.5", "3.0 / 2.0", "2.5"),
    // Floats compare by their bits.
    ("signed zero", "f64", "", "0.0", "0.0 * 1.0", "-0.0"),
    (
        "tuple",
        "(i32, bool)",
        "",
        "(1, true)",
        "(0 + 1, !false)",
        "(1, false)",
    ),
    ("array", "[2]i32", "", "[1, 2]", "[1, 1 + 1]", "[2, 1]"),
    (
        "record",
        "Opts",
        "const Opts = record { a: bool, n: i32 };",
        ".{ a: true, n: 1 }",
        "Opts { a: true, n: 0 + 1 }",
        ".{ a: true, n: 2 }",
    ),
    (
        "nested record",
        "Outer",
        "const Inner = record { n: i32 }; const Outer = record { i: Inner, b: bool };",
        ".{ i: .{ n: 1 }, b: true }",
        ".{ i: Inner { n: 1 }, b: true }",
        ".{ i: .{ n: 2 }, b: true }",
    ),
    (
        "enum",
        "Mode",
        "const Mode = enum { Fast, Slow };",
        "Mode::Fast",
        "{ Mode::Fast }",
        "Mode::Slow",
    ),
    ("type", "type", "", "i32", "i32", "bool"),
    // A body that runs builds the type: the same rule.
    (
        "computed",
        "Opts",
        "const Opts = record { a: bool, n: i32 };",
        ".{ a: true, n: 1 }",
        ".{ a: !false, n: 1 }",
        ".{ a: false, n: 1 }",
    ),
];

#[test]
fn type_arguments_are_the_same_exactly_when_their_values_are() {
    for (name, ty, decls, value, same, other) in ARGUMENT_KINDS {
        // A body that runs can't read an array argument yet: it isn't run
        // for one. `const_values_compare_and_hash_by_representation` still
        // compares array values.
        if name == "array" {
            continue;
        }
        // The body reads `v`, so the argument is part of the type (Q46.1):
        // a body that runs counts every value it reads.
        let body = if name == "computed" {
            "let kept = v; record { x: i32 } |> $"
        } else {
            "let kept = v; record { x: i32 }"
        };
        let (program, analysis) = check(&format!(
            "{decls}
             fn T(const v: {ty}) -> type {{ {body} }}
             const A: {ty} = {value};
             fn take(t: T({value})) {{}}
             proc main() {{
                 let same: T({same}) = .{{ x: 1 }};
                 take(same);
                 let named: T(A) = .{{ x: 1 }};
                 take(named);
                 let other: T({other}) = .{{ x: 1 }};
                 take(other);
             }}"
        ));
        assert_eq!(
            errors(&program, &analysis),
            [format!(
                "`other`: expected `T({value})`, found `T({other})`"
            )],
            "{name}"
        );
    }
}

#[test]
fn a_type_argument_not_known_while_checking_is_reported() {
    let (program, analysis) = check(
        "fn T(const v: u8) -> type { record { x: i32 } }
         fn R(const v: &[]i32) -> type { record { x: i32 } }
         fn U(const v: f64) -> type { record { x: i32 } }
         fn take(t: U(0.0 / 0.0)) {}
         proc main(n: u8) {
             let a: T(n) = .{ x: 1 };
             let b: R(&[1, 2]) = .{ x: 1 };
             // A NaN made the same way is the same type.
             let c: U(0.0 / 0.0) = .{ x: 1 };
             take(c);
         }",
    );
    let unknown = "this argument must be known while checking: it can use literals, `const`s, \
                   `const` parameters and what `fn`s compute from them, but no value only a run has";
    assert_eq!(
        errors(&program, &analysis),
        [format!("`n`: {unknown}"), format!("`&[1, 2]`: {unknown}")]
    );
}

#[test]
fn a_record_argument_builds_a_type() {
    let (program, analysis) = check(
        "use core::marker::{without, Plain, Send, Sync};
         const Options = record { shared: bool, local: bool };
         fn Handle(const T: type, const options: Options) -> type {
             record { value: T, id: u64 }
                 |> if options.shared { without($, Plain) } else { $ }
                 |> if options.local { without($, Send) |> without($, Sync) } else { $ }
         }
         fn needs_plain[T: Plain](x: &T) {}
         fn needs_send[T: Send](x: &T) {}
         proc main() {
             let a: Handle(i32, .{ shared: false, local: false }) = .{ value: 1, id: 1 };
             let b: Handle(i32, .{ shared: true, local: false }) = .{ value: 2, id: 2 };
             let c: Handle(i32, Options { shared: false, local: true }) = .{ value: 3, id: 3 };
             needs_plain(&a);
             needs_send(&a);
             needs_send(&b);
             needs_plain(&c);
             needs_plain(&b);
             needs_send(&c);
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`needs_plain`: `Handle(i32, .{ shared: true, local: false })` doesn't implement \
             `Plain`, which `T` requires here",
            "`needs_send`: `Handle(i32, Options { shared: false, local: true })` doesn't \
             implement `Send`, which `T` requires here",
        ]
    );
}

#[test]
fn only_a_place_is_assigned_to() {
    let (program, analysis) = check(
        "const R = record { x: i64 };
         const LIMIT: i64 = 1;
         fn make() -> R { R { x: 1 } }
         fn f(r: &mut R) -> &mut R { r }
         proc kept(mut r: R, p: &mut i64, g: gc R) {
             let mut a: i64 = 0;
             let mut b: [2]i64 = [0, 1];
             (a) = 1;
             r.x = 2;
             b[0] = 3;
             p.* = 4;
             g.x = 5;
             f(&mut r).x = 6;
             (a, (b[1], _)) = (7, (8, 9));
             _ = make();
         }
         proc lost() {
             let mut a: i64 = 0;
             make() = make();
             LIMIT += 1;
             (a, a + 1) = (1, 2);
             make().x = 3;
             R { x: 1 }.x = 4;
         }",
    );
    let not_a_place = "this can't be assigned to: only a variable, a field, an element or \
                       `pointer.*` can";
    let temporary = "this writes into a temporary value, which is then dropped: bind it with \
                     `let mut` first";
    assert_eq!(
        errors(&program, &analysis),
        [
            format!("`make()`: {not_a_place}"),
            format!("`LIMIT`: {not_a_place}"),
            format!("`a + 1`: {not_a_place}"),
            format!("`make().x`: {temporary}"),
            format!("`R {{ x: 1 }}.x`: {temporary}"),
        ]
    );
}

#[test]
fn a_destructuring_target_is_a_record_of_places() {
    let (program, analysis) = check(
        "const R = record { x: i64 };
         const E = enum { V: record { x: i64 }, W };
         proc lost(r: R) {
             let mut x: i64 = 0;
             R { x: x + 1 } = r;
             R { x, ..r } = r;
             E::V { x } = E::V { x: 1 };
         }",
    );
    let not_a_place = "this can't be assigned to: only a variable, a field, an element or \
                       `pointer.*` can";
    assert_eq!(
        errors(&program, &analysis),
        [
            format!("`x + 1`: {not_a_place}"),
            format!("`R {{ x, ..r }}`: {not_a_place}"),
            format!("`E::V {{ x }}`: {not_a_place}"),
        ]
    );
}

#[test]
fn a_variant_literal_has_the_enum_type() {
    let (program, analysis) = check(
        "const Shape = enum { Rect: record { w: i64 }, Dot };
         const Size = record { w: i64 };
         const Sized = enum { Of: Size };
         fn Maybe(const T: type) -> type { enum { Just: record { v: T }, Nope } }
         impl Shape { fn unit() -> Self { Self::Rect{ w: 1 } } }
         proc main() {
             let s = Shape::Rect{ w: 1 };
             let named = Sized::Of{ w: 2 };
             let built = Maybe::Just{ v: 3u8 };
             let around = Some{ x: 4u8 };
             let base = .{ w: 5 };
             let from = Shape::Rect{ ..base };
             let u = Shape::unit();
         }",
    );
    assert_eq!(errors(&program, &analysis), Vec::<String>::new());
    let ty = |name| local(&program, &analysis, name);
    assert_eq!(ty("s"), "Shape");
    assert_eq!(ty("named"), "Sized");
    assert_eq!(ty("built"), "Maybe(u8)");
    assert_eq!(ty("around"), "Option(.{ x: u8 })");
    assert_eq!(ty("from"), "Shape");
}

#[test]
fn a_variant_literal_checks_its_payload_fields() {
    let (program, analysis) = check(
        "const Shape = enum { Rect: record { w: i64 }, Dot, Round: i64 };
         impl Shape { fn bad() -> Self { Self::Rect{ w: false } } }
         proc main() {
             let s: Shape = Shape::Rect{ w: true, zz: 1 };
             let empty = Shape::Rect{};
             let dot = Shape::Dot{};
             let round = Shape::Round{ r: 1 };
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`false`: expected `i64`, found `bool`",
            "`true`: expected `i64`, found `bool`",
            "`zz: 1`: `record { w: i64 }` has no field `zz`",
            "`Shape::Rect{}`: missing fields: `w`",
            "`Shape::Dot{}`: a literal can't build `Shape` here: its variant `Dot` doesn't hold a record",
            "`Shape::Round{ r: 1 }`: a literal can't build `Shape` here: its variant `Round` doesn't hold a record",
        ]
    );
}

#[test]
fn an_anonymous_literal_only_builds_a_record() {
    let (program, analysis) = check(
        "const Point = record { x: f64 };
         fn make[T]() -> T { .{ g: true } }
         proc main() {
             let n: i64 = .{ a: true };
             let r: &Point = .{ x: 1.0 };
             let p: gc Point = .{ x: 2.0 };
             let q: gc i64 = gc .{ b: true };
             let o: Option(i64) = .{ c: true };
             let t: (i64, i64) = .{};
             let a = [1, .{ d: true }];
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`.{ g: true }`: expected `T`, found `.{ g: bool }`",
            "`.{ a: true }`: expected `i64`, found `.{ a: bool }`",
            "`.{ x: 1.0 }`: expected `&Point`, found `.{ x: {float} }`",
            "`.{ x: 2.0 }`: expected `gc Point`, found `.{ x: {float} }`",
            "`gc .{ b: true }`: expected `gc i64`, found `gc .{ b: bool }`",
            "`.{ c: true }`: expected `Option(i64)`, found `.{ c: bool }`",
            "`.{}`: expected `(i64, i64)`, found `.{}`",
            "`.{ d: true }`: expected `{integer}`, found `.{ d: bool }`",
        ]
    );
}

#[test]
fn an_operation_a_known_type_lacks_is_reported() {
    let (program, analysis) = check(
        "const Point = record { x: f64 };
         fn field[T](t: T) -> i32 { t.foo }
         proc main() {
             let x = 1u8;
             let y = x.*;
             let p = Point { x: 1.0 };
             let q = p.*;
             let c = true as (u8, u8);
             let d = p as u8;
             let o: Option(i32) = Option::None;
             let f = o.foo;
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`t.foo`: `T` has no field `foo`",
            "`x.*`: `.*` doesn't apply to `u8`",
            "`p.*`: `.*` doesn't apply to `Point`",
            "`true as (u8, u8)`: `bool` can't be cast to `(u8, u8)` with `as`",
            "`p as u8`: `Point` can't be cast to `u8` with `as`",
            "`o.foo`: `Option(i32)` has no field `foo`",
        ]
    );
}

#[test]
fn a_pattern_must_fit_a_known_type() {
    let (program, analysis) = check(
        "const Point = record { x: f64 };
         const E = enum { A, B: (i32, i32) };
         proc main() {
             let (a, b) = 1u8;
             let .{ c } = 1u8;
             let Point { x } = 1u8;
             let p = Point { x: 1.0 };
             let (d, e) = p;
             let Point { zz } = p;
             match E::A { E::Nope => {}, _ => {} }
             match E::A { E::B(f, g, h) => {}, _ => {} }
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`(a, b)`: expected `u8`, found `a tuple of 2`",
            "`.{ c }`: expected `u8`, found `a record`",
            "`Point { x }`: expected `u8`, found `Point`",
            "`(d, e)`: expected `Point`, found `a tuple of 2`",
            "`Point { zz }`: this pattern leaves out `x`; list every field, or end it with `..`",
            "`zz`: `Point` has no field `zz`",
            "`E::Nope`: `E` has no variant `Nope`",
            "`E::B(f, g, h)`: expected `(i32, i32)`, found `a tuple of 3`",
        ]
    );
}

#[test]
fn braces_only_build_what_has_fields() {
    let (program, analysis) = check(
        "const E = enum { A, B: record { a: i32 } };
         const N = i64;
         const V = 3;
         proc main() {
             let e = E { a: 1 };
             let n = N { a: 1 };
             let v = V { a: 1 };
             let w = E::Nope { a: 1 };
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`E { a: 1 }`: a literal can't build `E` here: it isn't a record, object or view",
            "`N { a: 1 }`: a literal can't build `i64` here: it isn't a record, object or view",
            "`V`: this names no type",
            "`E::Nope { a: 1 }`: `E` has no variant `Nope`",
        ]
    );
}

#[test]
fn a_question_about_an_unbound_type_waits_for_it() {
    let (program, analysis) = check(
        "const Point = record { x: f64 };
         fn pick[T](a: T, b: T) -> T { a }
         fn make[T]() -> T { make() }
         proc main() {
             let p: Point = .{ x: 1.0 };
             let a = pick(.{ zz: true }, p);
             let b = pick(.{ x: 2.0 }, p);
             let c = pick(.{ y: 1 }, .{ y: 2 });
             let d = make();
             let e = d.foo;
             let f = make();
             let g: Point = f;
             let h = f.x;
             let i = f.zz;
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`.{ zz: true }`: missing fields: `x`",
            "`zz: true`: `Point` has no field `zz`",
            "`d.foo`: the type of this must be known here; write it, as in `let x: T = ..`",
            "`f.zz`: `Point` has no field `zz`",
        ]
    );
}

#[test]
fn what_names_no_value_or_no_type_is_reported() {
    let (program, analysis) = check(
        "mod m { pub fn f() {} }
         fn id[T](x: T) -> T { x }
         proc main() {
             let a: bool = N;
             let b = m;
             let c: bool = id::[i32](1);
             let d = id::[i32, u8](1);
             let e: i32 = id::[i32](1);
             let f = 1;
             delete f.g;
         }
         const N = 1;",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`N`: expected `bool`, found `{integer}`",
            "`m`: this names a module, not a value",
            "`id::[i32](1)`: expected `bool`, found `i32`",
            "`id::[i32, u8]`: this routine's brackets take 1 argument, but 2 were given",
            "`delete f.g`: `{integer}` has no field `g`",
        ]
    );
}

#[test]
fn only_what_is_open_has_properties_it_doesnt_list() {
    // `..` decides: an object or view without it has only what it lists.
    let (program, analysis) = check(
        "const Closed = object { name: i32 };
         const Open = object { name: i32, .. };
         proc main() {
             let c: gc Closed = gc .{ name: 1 };
             c.score = 10;
             let a = c.score;
             let o: gc Open = gc .{ name: 1 };
             o.score = 10;
             let read = o.score;
             let n: i32 = o.score;
             let gone = delete o.score;
             let v: gc dynamic { name: i32 } = c;
             let w = v.zz;
             let x: gc dynamic { name: i32, .. } = o;
             let y = x.zz;
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`c.score`: `Closed` has no field `score`",
            "`c.score`: `Closed` has no field `score`",
            "`o.score`: expected `i32`, found `Option(&dynamic { .. })`",
            "`v.zz`: `dynamic { name: i32 }` has no field `zz`",
        ]
    );
    let ty = |name| local(&program, &analysis, name);
    assert_eq!(ty("read"), "Option(&dynamic { .. })");
    assert_eq!(ty("y"), "Option(&dynamic { .. })");
    assert_eq!(ty("gone"), "Result(Option(_), Fixed)");
}

#[test]
fn a_path_through_a_type_in_a_pattern_is_looked_up() {
    let (program, analysis) = check(
        "mod m { pub const E = enum { A, B }; }
         const P = record { x: i32 };
         impl P { const ZERO: i32 = 0; }
         const V = enum { A: i32, B };
         proc main() {
             let b = true;
             match b { i64::MAX => {}, _ => {} }
             let n: i32 = 1;
             match n { P::ZERO => {}, _ => {} }
             let z = P::ZERO;
             match m::E::A { m::E::Nope => {}, _ => {} }
             match V::B { V::A => {}, V::B => {} }
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`i64::MAX`: `i64` has no variant, routine or `const` named `MAX`",
            "`P::ZERO`: a `const` reached through its type can't be used as a value or a pattern yet",
            "`P::ZERO`: a `const` reached through its type can't be used as a value or a pattern yet",
            "`m::E::Nope`: `E` has no variant `Nope`",
            "`V::A`: this variant holds a value, which the pattern must match: add `(..)` after its name",
        ]
    );
}

#[test]
fn a_struct_pattern_without_rest_names_every_field() {
    let (program, analysis) = check(
        "const P = record { x: i32, y: i32 };
         const E = enum { V: record { a: i32, b: i32 }, W };
         proc main() {
             let p = P{ x: 1, y: 2 };
             let P { x } = p;
             let .{ y } = p;
             let P { x: q, .. } = p;
             let P { x: r, y: s } = p;
             match E::W { E::V { a } => {}, _ => {} }
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`P { x }`: this pattern leaves out `y`; list every field, or end it with `..`",
            "`.{ y }`: this pattern leaves out `x`; list every field, or end it with `..`",
            "`E::V { a }`: this pattern leaves out `b`; list every field, or end it with `..`",
        ]
    );
}

#[test]
fn a_type_nothing_infers_is_reported_and_text_fixes_one() {
    let (program, analysis) = check(
        "use core::ops::Add;
         fn make[T: Add(T)]() -> T { make() }
         fn show[T: ?Sized](v: &T) {}
         fn take[T](v: &T) {}
         proc main() {
             let x = make();
             let y = x.foo;
             let z: i32 = make();
             show(\"text\");
             take(1);
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`x.foo`: the type of this must be known here; write it, as in `let x: T = ..`",
            "`1`: expected `&_`, found `{integer}`",
        ]
    );
}

#[test]
fn brackets_after_a_method_or_a_path_through_a_type_are_checked() {
    let (program, analysis) = check(
        "const P = record { x: i32 };
         impl P { fn new[T](v: T) -> T { v } fn get[T](&self, v: T) -> T { v } }
         proc main() {
             let a: bool = P::new::[i32](1);
             let b = P::new::[i32, u8](1);
             let p = P{ x: 1 };
             let c: bool = p.get::[i32](1);
             let d = p.get::[i32, u8](1);
             let e: i32 = P::new::[i32](1);
             let f: i32 = p.get::[i32](1);
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`P::new::[i32](1)`: expected `bool`, found `i32`",
            "`P::new`: this routine's brackets take 1 argument, but 2 were given",
            "`p.get::[i32](1)`: expected `bool`, found `i32`",
            "`p.get::[i32, u8](1)`: this routine's brackets take 1 argument, but 2 were given",
        ]
    );
}

#[test]
fn specializing_checks_a_generic_routine_and_reports_the_rest() {
    // `id.[i32]` is `id::[i32]`, checked here (Q21.2); with no
    // `Specialize` trait yet, nothing else can be specialized.
    let (program, analysis) = check(
        "fn id[T](x: T) -> T { x }
         fn plain(x: i32) -> i32 { x }
         const P = record { x: i32 };
         impl P { fn new[T](v: T) -> T { v } }
         proc main() {
             let n: u8 = 1;
             let a = n.[i32];
             let b: bool = id.[i32](1);
             let c = id.[i32, u8];
             let d = id.[1];
             let e = plain.[i32];
             let f: fn(i32) -> i32 = id;
             let g = f.[i32];
             let h: i64 = id.[i64](2);
             let i: bool = P::new.[i64](2);
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`n.[i32]`: `u8` can't be specialized with `.[..]`: only a generic routine, named by its path, can",
            "`id.[i32](1)`: expected `bool`, found `i32`",
            "`id.[i32, u8]`: this routine's brackets take 1 argument, but 2 were given",
            "`1`: expected a type here",
            "`plain.[i32]`: this routine's brackets take 0 arguments, but 1 was given",
            "`f.[i32]`: `fn(i32) -> i32` can't be specialized with `.[..]`: only a generic routine, named by its path, can",
            "`P::new.[i64](2)`: expected `bool`, found `i64`",
        ]
    );
}

/// Each `record { .. }` and `enum { .. }` expression is a type of its own,
/// inline ones too, so two with the same fields or variants never convert
/// ("Type identity" in the design note). A `.{ .. }` nothing gave a type is
/// anonymous, and becomes whichever record type with the same fields it is
/// used as.
#[test]
fn each_record_or_enum_expression_is_its_own_type() {
    let (program, analysis) = check(
        "const Point = record { x: f64 };
         const Dir = enum { Up, Down };
         fn sum(p: record { x: f64 }) -> f64 { p.x }
         fn same(p: record { x: f64 }) -> record { x: f64 } { p }
         fn dir(d: enum { Up, Down }) -> Dir { d }
         proc main() {
             let a = .{ x: 1.0 };
             let p: Point = a;
             let s = sum(a);
             let t = sum(.{ x: 2.0 });
             let u = sum(p);
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`p`: expected `record { x: f64 }`, found `record { x: f64 }`",
            "`d`: expected `Dir`, found `enum { Up, Down }`",
            "`p`: expected `record { x: f64 }`, found `Point`",
        ]
    );
    let ty = |name| local(&program, &analysis, name);
    assert_eq!(ty("a"), ".{ x: f64 }");
    assert_eq!(ty("s"), "f64");
}

/// A type-building call that gives an existing type is that type: only a
/// record or enum it writes is a type of its own.
#[test]
fn a_call_that_gives_an_existing_type_is_that_type() {
    let (program, analysis) = check(
        "fn MyVec(const N: usize) -> type { [N]u8 }
         fn Pair(const T: type) -> type { (T, T) }
         proc main() {
             let a: MyVec(10) = [0; 10];
             let b: [10]u8 = a;
             let c: MyVec(10) = b;
             let p: Pair(u8) = (1, 2);
             let q: (u8, u8) = p;
             let wrong: MyVec(11) = a;
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        ["`a`: expected `MyVec(11)`, found `MyVec(10)`"]
    );
}

/// A value written in a type is checked as an expression of the type its
/// place gives, before anything reads it (Q44.8): an array's length is a
/// `usize`, and a value argument has its parameter's type. A literal, a
/// `const` and a parameter are checked as any other expression, and so is
/// a type nothing builds.
#[test]
fn a_value_written_in_a_type_is_checked_as_its_place_says() {
    let (program, analysis) = check(
        "fn MyVec(const N: i8) -> type { record { arr: [N]u8 } }
         fn Unused(const N: u32) -> type { [N]u8 }
         fn Buf(const N: usize) -> type { record { arr: [N]u8 } }
         const W: i16 = 2;
         proc main() {
             const N = 20000;
             let a: MyVec(N) = N |> .{ arr: [42; $] };
             let b: MyVec(300) = .{ arr: [1; 300] };
             let c: MyVec(W) = .{ arr: [1; 2] };
             let d: [-1]u8 = [];
             let e: Buf(N) = N |> .{ arr: [42; $] };
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`N`: expected `usize`, found `i8`",
            "`N`: expected `usize`, found `u32`",
            "`N`: this constant's value, 20000, doesn't fit in `i8`",
            "`300`: this literal doesn't fit in `i8`",
            "`W`: expected `i8`, found `i16`",
            "`1`: this literal doesn't fit in `usize`",
        ]
    );
}

/// A value a type-building `fn` computes from its parameters in a type,
/// as `N as usize`, is evaluated for each call's arguments (Q44.10), so
/// `Wide(2)` holds a `[2]u8`, and its body expanded with the parameters as
/// they are reports nothing. A value that depends on a parameter of any
/// other routine is known only for each call, so a type can't need it.
#[test]
fn a_value_a_type_computes_from_parameters_is_evaluated_for_each_call() {
    let (program, analysis) = check(
        "fn Wide(const N: i8) -> type { record { arr: [N as usize]u8 } }
         fn Inner(const M: usize) -> type { record { a: [M + 1]u8 } }
         fn Middle(const N: usize) -> type { Inner(N * 2) }
         fn Twice(const N: usize) -> type { [N * 2]u8 }
         fn h(const N: usize) -> Twice(N) { [1; 4] }
         fn g(const N: usize) -> [N + 1]u8 { [7; 4] }
         fn f[N: usize](a: [N + 1]u8) {}
         proc main() {
             let w: Wide(2) = .{ arr: [7; 2] };
             let m: Middle(2) = .{ a: [3; 5] };
             let t: Twice(3) = [5; 6];
             let wrong: Wide(2) = .{ arr: [7; 3] };
         }",
    );
    let needs = |routine| {
        format!(
            "a type needs this value while checking, but it depends on a parameter of \
             `{routine}`, which is known only for each call"
        )
    };
    assert_eq!(
        errors(&program, &analysis),
        [
            format!("`N`: {}", needs("h")),
            format!("`N + 1`: {}", needs("g")),
            format!("`N + 1`: {}", needs("f")),
            "`[7; 3]`: expected `[2]u8`, found `[3]u8`".to_owned(),
        ]
    );
}

/// A call of a type-building `fn` is the type its body makes from the
/// arguments it uses, as in Zig: one the body never uses isn't part of the
/// type (Q46.1).
#[test]
fn a_type_is_its_expression_and_the_arguments_its_body_uses() {
    let (program, analysis) = check(
        "fn Pair(const T: type, const U: type) -> type { record { a: T } }
         fn Both(const T: type, const U: type) -> type { record { a: T, b: U } }
         fn take(p: Pair(i32, bool)) -> i32 { p.a }
         proc main() {
             let p: Pair(i32, u8) = .{ a: 1 };
             let n = take(p);
             let q: Pair(i64, u8) = p;
             let b: Both(i32, u8) = .{ a: 1, b: 2 };
             let c: Both(i32, bool) = b;
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`p`: expected `Pair(i64, u8)`, found `Pair(i32, u8)`",
            "`b`: expected `Both(i32, bool)`, found `Both(i32, u8)`",
        ]
    );
}
