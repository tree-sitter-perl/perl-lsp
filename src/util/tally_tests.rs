use super::*;

fn call(key: u64, name: &str, times: u32) {
    for _ in 0..times {
        count(key, || name.to_string());
    }
}

#[test]
fn the_most_often_asked_come_first() {
    let _pass = counting();
    call(1, "new", 2);
    call(2, "round", 3);
    call(3, "copy", 2);
    call(4, "is_nan", 1);
    assert_eq!(most(3).to_string(), "8 calls asked: round 3 times, copy 2 times, new 2 times");
    assert_eq!(times(2), Some(3));
    assert_eq!(times(9), None);
}

#[test]
fn a_pass_inside_another_counts_for_both_and_the_next_starts_over() {
    let outer = counting();
    call(1, "round", 2);
    {
        let _inner = counting();
        call(1, "round", 3);
        call(2, "new", 1);
        assert_eq!(most(3).to_string(), "4 calls asked: round 3 times, new once");
    }
    assert_eq!(most(3).to_string(), "6 calls asked: round 5 times, new once");
    drop(outer);
    let _next = counting();
    assert_eq!(most(3).to_string(), "");
}

#[test]
fn outside_a_pass_nothing_is_counted() {
    call(1, "round", 2);
    assert_eq!(times(1), None);
    let _pass = counting();
    call(1, "round", 1);
    assert_eq!(most(3).to_string(), "1 call asked: round once");
}
