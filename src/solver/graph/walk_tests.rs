//! What a settle walks to find the cells its roots reach (`Store::reached`).

use super::*;
use crate::solver::laws_tests::shown;

/// `$x = $y | K1; $y = $x | K2`: nothing is evaluated after the walk the
/// rounds end on, so what it reached is read off it, never walked again.
#[test]
fn a_settle_ends_on_the_walk_that_woke_nothing() {
    let mut s = Store::with_config(SolveConfig::new(&NoRules));
    let (k1, k2) = (s.class("K1"), s.class("K2"));
    let before = s.marks.walk;
    let start = s.next_node();
    let (x, y) = (s.hole(), s.hole());
    let (of_x, of_y) = (s.join(&[y, k1]), s.join(&[x, k2]));
    s.fill_hole(x, of_x);
    s.fill_hole(y, of_y);
    s.seal(start);
    s.settle();
    assert_eq!(shown(&mut s, x), r#"{"Union":[{"ClassName":"K1"},{"ClassName":"K2"}]}"#);
    assert_eq!(s.marks.walk - before, 1);
}
