//! That lowering calls the `impl` checking chose by the arguments (Q51).

use super::*;

#[test]
fn a_method_takes_the_impl_its_argument_fits() {
    // Whichever `impl` is written first, and through a generic bound.
    let impls = [
        "impl G(bool) for R { fn take(&self, x: bool) -> i64 { 1 } }",
        "impl G(i64) for R { fn take(&self, x: i64) -> i64 { 2 } }",
        "impl G(u8) for R { fn take(&self, x: u8) -> i64 { 3 } }",
    ];
    for order in [[0, 1, 2], [2, 1, 0], [1, 2, 0]] {
        let source = format!(
            "fn G(const P: type) -> constraint {{ trait {{ fn take(&self, x: P) -> i64; }} }}
             const R = record {{}};
             {} {} {}
             fn bounded[T: G(bool) + G(u8)](t: &T, b: u8) -> i64 {{ t.take(true) * 10 + t.take(b) }}
             proc main() -> i64 {{
                 let r = R {{}};
                 let b: u8 = 7;
                 let direct = r.take(true) * 1000 + r.take(5i64) * 100 + r.take(b) * 10 + r.take(5);
                 direct * 100 + bounded(&r, b)
             }}",
            impls[order[0]], impls[order[1]], impls[order[2]],
        );
        assert_eq!(returned(&source), value("123213"), "{order:?}");
    }
}

#[test]
fn an_associated_routine_takes_the_impl_its_argument_fits() {
    let source = "const W = record { n: i64 };
         impl From(i32) for W { fn from(x: i32) -> W { W { n: 1 } } }
         impl From(u8) for W { fn from(x: u8) -> W { W { n: 2 } } }
         fn both[T: From(i32) + From(u8)](a: i32, b: u8) -> (T, T) { (T::from(a), T::from(b)) }
         proc main() -> i64 {
             let x: i32 = 0;
             let y: u8 = 0;
             let p = W::from(x);
             let q = W::from(y);
             let t: (W, W) = both(x, y);
             p.n * 1000 + q.n * 100 + t.0.n * 10 + t.1.n
         }";
    assert_eq!(returned(source), value("1212"));
}

#[test]
fn an_operator_takes_the_impl_its_operand_fits() {
    let source = "use core::ops::Add;
         use core::ops::Index;
         use core::ops::AddAssign;
         const P = record { a: i64, b: i64 };
         impl Add(u8) for P { const Output = i64; fn add(self, rhs: u8) -> i64 { 2 } }
         impl Add(i64) for P { const Output = i64; fn add(self, rhs: i64) -> i64 { 1 } }
         impl Index(u8) for P { const Output = i64; fn index(&self, i: u8) -> &i64 { &self.b } }
         impl Index(i64) for P { const Output = i64; fn index(&self, i: i64) -> &i64 { &self.a } }
         impl AddAssign(u8) for P { fn add_assign(&mut self, rhs: u8) { self.b = self.b + 1; } }
         impl AddAssign(i64) for P { fn add_assign(&mut self, rhs: i64) { self.a = self.a + 1; } }
         proc main() -> i64 {
             let k: u8 = 1;
             let mut p = P { a: 4, b: 6 };
             let x = P { a: 0, b: 0 } + 5;
             let y = P { a: 0, b: 0 } + k;
             p += 1;
             p += k;
             x * 10000 + y * 1000 + p[0] * 100 + p[k] * 10
         }";
    assert_eq!(returned(source), value("12570"));
}

#[test]
fn the_result_expected_chooses_where_no_argument_does() {
    // `core`'s blanket `Into` is left out: nothing gives `u8: From(R)`.
    let source = "const R = record {};
         impl Into(u8) for R { fn into(self) -> u8 { 6 } }
         impl Into(i64) for R { fn into(self) -> i64 { 7 } }
         proc main() -> i64 {
             let n: u8 = R {}.into();
             let m: i64 = R {}.into();
             i64::from(n) * 100 + i64::from(m) * 10 + i64::from(5)
         }";
    assert_eq!(returned(source), value("675"));
}
