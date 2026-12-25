//! What a frame that closes takes of the answers waiting beneath it.

use super::FiledByCut;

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
