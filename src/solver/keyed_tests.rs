use super::keyed::{KeptLists, Keyed, KeyedList, ListTable, Told};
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

/// `a` and `b` met under one name, each two different items to the sum of
/// them, and how many keys that asked about.
fn met(a: &KeyedList<Item>, b: &KeyedList<Item>, runs: &mut KeptLists<Item>) -> (KeyedList<Item>, usize) {
    let mut asked = 0;
    let made = a.met(b, [0; 4], runs, &mut |x, y| {
        asked += 1;
        let one = x.or(y).expect("one of them has the key");
        (Item(one.0.clone(), x.map_or(0, |t| t.1) + y.map_or(0, |t| t.1)), true)
    });
    (made, asked)
}

#[test]
fn two_lists_meet_in_the_list_of_every_key_either_has() {
    let (evens, odds): (Vec<u32>, Vec<u32>) = (0..300).partition(|i| i % 2 == 0);
    let of = |is: Vec<u32>| KeyedList::new(is.into_iter().map(item).collect());
    let (made, _) = met(&of(evens), &of(odds), &mut Default::default());
    assert!(made == written(300));
}

/// Cost: lists a key apart ask about the short lists the write made, and
/// asked again, about nothing.
#[test]
fn two_lists_a_key_apart_meet_over_what_the_write_made() {
    let (a, mut runs) = (written(300), Default::default());
    let mut b = a.clone();
    b.put(item(300));
    assert_eq!(met(&a, &a.clone(), &mut runs).1, 0, "one list");
    let (made, asked) = met(&a, &b, &mut runs);
    assert!(asked < 100, "{asked}");
    assert_eq!(made.get("k300"), Some(&item(300)));
    assert_eq!(met(&a, &b, &mut runs).1, 0, "remembered");
    runs.forget_runs();
    assert_eq!(met(&a, &b, &mut runs).1, asked, "asked afresh once forgotten");
}

/// Two lists that hold the same are one once kept, however each was made.
#[test]
fn equal_lists_are_one_once_kept() {
    let (a, b) = (written(300), KeyedList::new((0..300).map(item).collect()));
    assert_ne!(a.addr(), b.addr());
    let mut kept = KeptLists::default();
    assert_eq!(kept.one_of(&a).addr(), kept.one_of(&b).addr());
}

/// Cost: a table of lists each a key more than the one before stands one list
/// more for each a write made, not every list of each.
#[test]
fn a_table_holds_a_shared_list_once() {
    let (mut l, mut table) = (written(300), ListTable::default());
    table.add(&l);
    let first = table.len();
    for i in 300..310 {
        l.put(item(i));
        table.add(&l);
    }
    let each = (table.len() - first) as f64 / 10.0;
    assert!(first > 10 && each <= 4.0, "{first} lists, then {each} a key");
    assert_eq!(table.at(&l), table.len() - 1, "after all it is made of");
}

/// What held of all of a kept list is not asked of it again.
#[test]
fn a_list_told_of_whole_is_passed_over() {
    let mut kept = KeptLists::default();
    let l = kept.one_of(&written(300));
    let ask = |kept: &mut KeptLists<Item>, l: &KeyedList<Item>, below: u32| {
        let (asked, mut untold) = (std::cell::Cell::new(0), Vec::new());
        let so = |t: &Item| {
            asked.set(asked.get() + 1);
            t.1 < below
        };
        kept.each_untold(l, Told::Final, &so, &mut Default::default(), &mut |t| untold.push(t.1));
        (asked.get(), untold)
    };
    assert_eq!(ask(&mut kept, &l, 299), (300, vec![299]), "each asked once");
    let (asked, untold) = ask(&mut kept, &l, 299);
    assert!(asked < 100, "only the list holding k299: {asked}");
    assert_eq!(untold, [299]);
    assert_eq!(ask(&mut kept, &l, 300).1, [] as [u32; 0]);
    assert_eq!(ask(&mut kept, &l, 300).0, 0, "all of it told");
}

/// Equal lists are gone over once by what they hold, one list or two.
#[test]
fn a_walk_by_content_meets_equal_lists_once() {
    let (a, b) = (written(300), KeyedList::new((0..300).map(item).collect()));
    let mut seen = Default::default();
    let mut met = |l: &KeyedList<Item>| {
        let mut n = 0;
        l.each_unlike(&mut seen, &mut |_, _| n += 1);
        n
    };
    assert_eq!((met(&a), met(&b)), (300, 0));
}

/// Keys as a program writes them, in no order.
#[test]
fn collected_items_stand_in_key_order() {
    let l: KeyedList<Item> = (0..300).rev().map(item).collect();
    assert!(l == written(300));
}
