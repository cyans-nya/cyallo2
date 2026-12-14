//! A trait's member called by its trait path.

use super::{returned, value};

#[test]
fn a_trait_path_calls_the_impl_for_a_concrete_receiver() {
    let source = "const Each = trait { fn each(x: Self) -> i64; };
         impl Each for i32 { fn each(x: i32) -> i64 { 3 } }
         impl Each for bool { fn each(x: bool) -> i64 { 4 } }
         const Zero = trait { fn zero() -> Self; };
         impl Zero for i64 { fn zero() -> i64 { 8 } }
         const Show = trait { fn show(&self) -> i64; };
         const P = record { n: i64 };
         impl Show for P { fn show(&self) -> i64 { self.n } }
         proc main() -> i64 {
             let p = P { n: 5 };
             let d: &dyn Show = &p;
             let z: i64 = Zero::zero();
             let each = Each::each(1) * 10 + Each::each(true);
             each * 1000 + z * 100 + Show::show(&p) * 10 + Show::show(d)
         }";
    assert_eq!(returned(source), value("34855"));
}

#[test]
fn a_trait_path_chooses_the_impl_for_each_instance() {
    let source = "const Each = trait {
             fn each(x: Self) -> i64;
             fn twice(x: Self, n: i64) -> i64 { n + n }
         };
         impl Each for i64 { fn each(x: i64) -> i64 { x } }
         impl Each for bool { fn each(x: bool) -> i64 { 4 } }
         fn W(const T: type) -> type { record { v: T } }
         impl[T: Each] Each for W(T) { fn each(x: W(T)) -> i64 { Each::each(x.v) * 10 } }
         fn call[T: Each](x: T) -> i64 { Each::each(x) }
         fn fall_back[T: Each](x: T) -> i64 { Each::twice(x, 10) }
         proc main() -> i64 {
             let w: W(i64) = W { v: 2 };
             (call(w) * 10 + call(true)) * 100 + fall_back(true)
         }";
    assert_eq!(returned(source), value("20420"));
}

#[test]
fn a_trait_path_fills_a_generic_member() {
    let source = "const Keep = trait { fn keep[U](x: Self, u: U) -> U; };
         impl Keep for i32 { fn keep[U](x: i32, u: U) -> U { u } }
         fn call[T: Keep](x: T) -> i64 { Keep::keep(x, 7i64) }
         proc main() -> i64 { call(1i32) * 10 + Keep::keep(1i32, 2i64) }";
    assert_eq!(returned(source), value("72"));
}
