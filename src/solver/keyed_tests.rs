use super::keyed::{Keyed, KeyedList};
use super::shared::HoldsShared;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct Item(String, u32);

impl Keyed for Item {
    fn key(&self) -> &str {
        &self.0
    }
    fn order(a: &str, b: &str) -> std::cmp::Ordering {
        a.cmp(b)
    }
}

impl HoldsShared for Item {
    type Joined = ();
    fn holds_shared(&self) -> bool {
        false
    }
}

fn item(i: u32) -> Item {
    Item(format!("k{i:03}"), i)
}

/// `n` keys written one at a time, the last one first.
fn written(n: u32) -> KeyedList<Item> {
    let mut l = KeyedList::new(Vec::new());
    (0..n).rev().for_each(|i| l.put(item(i)));
    l
}

fn numbers(l: &KeyedList<Item>) -> Vec<u32> {
    l.iter().map(|t| t.1).collect()
}

#[test]
fn keys_written_one_at_a_time_read_back_in_order() {
    let l = written(300);
    assert_eq!(numbers(&l), (0..300).collect::<Vec<_>>());
    assert_eq!(l.len(), 300);
    assert_eq!(l.get("k217"), Some(&item(217)));
    assert_eq!(l.get("k300"), None);
}

#[test]
fn a_list_is_the_same_however_its_keys_came() {
    let l = written(300);
    assert!(l == KeyedList::new((0..300).map(item).collect()));
    // past the end and back: the key left no trace
    let mut back = l.clone();
    back.put(item(300));
    assert!(back != l);
    assert!(back.remove("k300"));
    assert!(back == l);
}

/// Every key taken out of a list of 300 and of the few it is at last: what a
/// removed key ended runs on into what came after it.
#[test]
fn a_list_without_a_key_is_the_list_never_given_it() {
    let mut l = written(300);
    for gone in 0..300 {
        assert!(l.remove(&item(gone).0));
        assert!(l == KeyedList::new((gone + 1..300).map(item).collect()), "without k{gone:03}");
    }
    assert!(l.is_empty());
    assert!(!l.remove("k000"));
}

#[test]
fn many_keys_put_at_once_stand_as_each_put_alone() {
    let all = |new: &[u32]| {
        let mut l = KeyedList::new((0..100).map(|i| item(2 * i)).collect::<Vec<_>>());
        l.put_all(new.iter().map(|&i| Item(item(i).0, 1000)).collect());
        l
    };
    // over a key that stands, between two, and past the last
    for new in [vec![4], vec![4, 7, 250]] {
        let l = all(&new);
        assert_eq!(l.iter().filter(|t| t.1 == 1000).map(|t| &t.0[..]).collect::<Vec<_>>(), new.iter().map(|&i| item(i).0).collect::<Vec<_>>());
        assert_eq!(l.len(), 100 + new.iter().filter(|i| **i != 4).count());
    }
}

#[test]
fn two_steps_of_one_list_are_apart_by_what_was_written() {
    let l = written(300);
    let mut m = l.clone();
    m.put(Item("k150".into(), 7));
    m.put(Item("k150x".into(), 8));
    m.remove("k299");
    let apart: Vec<_> = l.apart(&m).into_iter().map(|(a, b)| (a.map(|t| t.1), b.map(|t| t.1))).collect();
    assert_eq!(apart, [(Some(150), Some(7)), (None, Some(8)), (Some(299), None)]);
    assert!(l.apart(&l.clone()).is_empty());
    // k150 holds more in `l`
    assert!(l > m);
}

#[test]
fn a_change_keeps_what_it_leaves() {
    let l = written(300);
    assert!(l.mapped(&mut |_| None).is_none());
    let m = l.mapped(&mut |t| (t.1 == 9).then(|| Item(t.0.clone(), 90))).unwrap();
    assert_eq!(l.apart(&m).len(), 1);
    assert_eq!(m.get("k009"), Some(&Item("k009".into(), 90)));
}

/// Past the list it was made of, a walk of the new one meets the items of
/// the short list the write made and none beside.
#[test]
fn a_walk_past_an_older_list_meets_only_what_the_write_made() {
    let l = written(300);
    let mut m = l.clone();
    m.put(Item(item(150).0, 1000));
    let mut seen = Default::default();
    let met = |l: &KeyedList<Item>, seen: &mut _| {
        let mut met = Vec::new();
        l.any_unseen(seen, &mut |t, _| {
            met.push(t.1);
            false
        });
        met
    };
    assert_eq!(met(&l, &mut seen).len(), 300);
    let again = met(&m, &mut seen);
    assert!(again.contains(&1000) && again.len() < 100, "{again:?}");
}
