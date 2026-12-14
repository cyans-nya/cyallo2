//! That lowering lays an associated type out as checking meant it (Q54).

use super::*;

#[test]
fn an_associated_type_is_the_one_its_trait_s_impl_gives() {
    // Two traits give `S` an `Item`, `u8` written first: the trait a path
    // names, or a parameter's bound names, picks.
    let source = "use core::ops::Add;
         const It = trait { const Item: type; };
         const Jt = trait { const Item: type; };
         const R = record {};
         const S = record {};
         impl Jt for S { const Item = u8; }
         impl It for S { const Item = i64; }
         impl It for R { const Item = <S as It>::Item; }
         const H = record { a: <S as It>::Item, b: <S as Jt>::Item, c: R::Item };
         fn one[T: It](x: T::Item) -> <T as It>::Item { x }
         fn two[T: Jt](x: T::Item) -> T::Item { x }
         fn sum[T: Add(T)](a: T, b: T) -> T::Output { a + b }
         proc main() -> i64 {
             let h = H { a: 1000, b: 200u8, c: 30 };
             let w: i64::Output = sum::[i64](1, 2);
             one::[S](h.a) + i64::from(two::[S](h.b)) + one::[R](h.c) + w
         }";
    assert_eq!(returned(source), value("1233"));
}
