//! What a frame that closes takes of the answers waiting beneath it, and what
//! a read takes of those kept for a system above.

use super::{FiledByCut, KeptInside};

/// A frame at 2 closes with answers waiting for it, for one deeper and for
/// the loop at 1: it takes the first two as they were filed.
#[test]
fn a_frame_takes_what_waits_for_it_or_deeper_as_filed() {
    let mut waiting = FiledByCut::default();
    for (cut, name) in [(2, "a"), (1, "b"), (3, "c"), (2, "d")] {
        waiting.file(cut, name);
    }
    assert_eq!(waiting.take_closed(2, 0), ["a", "c", "d"]);
    assert_eq!(waiting.take_closed(2, 0), [""; 0]);
    assert_eq!(waiting.take_closed(1, 0), ["b"]);
}

/// What was filed before the frame opened is another's to take.
#[test]
fn a_frame_leaves_what_was_filed_before_it_opened() {
    let mut waiting = FiledByCut::default();
    waiting.file(2, "before");
    let opened = waiting.mark();
    waiting.file(2, "beneath");
    assert_eq!(waiting.take_closed(2, opened), ["beneath"]);
    waiting.file(3, "of a pass");
    waiting.forget_since(opened);
    assert_eq!(waiting.take_closed(0, 0), ["before"]);
}

/// Two inner loops wait for the loop around them. A read of the first takes
/// it and what was asked for it, once, and leaves the second, which nothing
/// has read, where it is.
#[test]
fn a_read_takes_a_kept_answer_and_what_it_was_made_of() {
    let mut kept = KeptInside::default();
    kept.keep("first's read", 0, 0, "first's read");
    kept.keep("first", 0, 1, "first");
    kept.keep("second's read", 2, 2, "second's read");
    kept.keep("second", 2, 3, "second");
    assert_eq!(kept.take_with(&"first"), ["first's read", "first"]);
    assert_eq!(kept.take_with(&"first"), [""; 0]);
    assert!(kept.holds(&"second") && kept.holds(&"second's read"));
}

/// An answer asked again under the same key is its own frame's to file.
#[test]
fn a_kept_answer_asked_again_is_let_go() {
    let mut kept = KeptInside::default();
    kept.keep("read", 0, 0, "read");
    kept.keep("loop", 0, 1, "loop");
    kept.forget(&"read");
    assert_eq!(kept.take_with(&"loop"), ["loop"]);
}
