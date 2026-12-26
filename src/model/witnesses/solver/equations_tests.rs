use super::*;

/// Equations as `(what each says, what it holds)`, by their place.
fn told(eqs: &[(Option<u64>, &[usize])], roots: &[usize]) -> Vec<Option<u64>> {
    let nodes = eqs.iter().map(|(says, holds)| Node { says: *says, holds: holds.iter().map(|h| Held::Said(Said(*h))).collect() }).collect();
    let all = Equations { nodes, ..Default::default() };
    let digests = all.digests(&[], roots.iter().map(|r| Said(*r)));
    (0..eqs.len()).map(|i| digests.of(Said(i))).collect()
}

/// Where an equation stands in the table is no part of what it says.
#[test]
fn the_same_equations_in_another_order_are_told_alike() {
    // 0 holds 1 and 2, which name each other; then the same, laid out backwards.
    let a = told(&[(Some(7), &[1, 2]), (Some(8), &[2]), (Some(9), &[1])], &[0]);
    let b = told(&[(Some(9), &[1]), (Some(8), &[0]), (Some(7), &[1, 0])], &[2]);
    assert_eq!(a[0], b[2]);
    assert!(a[0].is_some());
}

/// Which of two equations holds which is part of what they say, also where
/// they stand in one circle.
#[test]
fn what_an_equation_holds_tells_it_apart() {
    let chain = |first: &'static [usize]| told(&[(Some(7), first), (Some(8), &[]), (Some(9), &[])], &[0])[0];
    assert_ne!(chain(&[1, 2]), chain(&[2, 1]));
    let circle = |says: [u64; 2]| told(&[(Some(1), &[1]), (Some(says[0]), &[2]), (Some(says[1]), &[1])], &[0])[0];
    assert_ne!(circle([8, 9]), circle([9, 8]));
    let ring = |back: &'static [usize]| told(&[(Some(7), &[1]), (Some(8), &[2]), (Some(9), back)], &[0])[0];
    assert_ne!(ring(&[0]), ring(&[1]));
}

/// Two equations of one circle that say the same thing are still two.
#[test]
fn each_equation_of_a_circle_has_a_digest_of_its_own() {
    let d = told(&[(Some(7), &[1]), (Some(7), &[0])], &[0]);
    assert_ne!(d[0], d[1]);
}

/// What only the file can say is said for nothing that reaches it, and for
/// nothing else.
#[test]
fn an_equation_with_no_digest_leaves_what_reaches_it_with_none() {
    let d = told(&[(Some(1), &[1, 3]), (Some(2), &[2]), (None, &[1]), (Some(3), &[])], &[0]);
    assert_eq!(d.iter().map(Option::is_some).collect::<Vec<_>>(), [false, false, false, true]);
}

/// A chain as long as a file is read on no stack.
#[test]
fn a_long_chain_is_told() {
    let holds: Vec<[usize; 1]> = (1..=50_000).map(|i| [i]).collect();
    let mut eqs: Vec<(Option<u64>, &[usize])> = holds.iter().map(|h| (Some(1), &h[..])).collect();
    eqs.push((Some(2), &[]));
    assert!(told(&eqs, &[0])[0].is_some());
}
