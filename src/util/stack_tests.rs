use super::*;

/// `frames` calls deep, then a check: about 1 KiB a frame.
#[inline(never)]
fn unchecked(frames: usize) -> usize {
    let frame = std::hint::black_box([1u8; 1024]);
    match frames {
        0 => with_stack_headroom(|| 0),
        n => unchecked(n - 1) + usize::from(frame[n % 1024]),
    }
}

fn on_a_large_stack(f: impl FnOnce() + Send + 'static) -> std::thread::Result<()> {
    std::thread::Builder::new().stack_size(16 << 20).spawn(f).expect("spawn").join()
}

#[test]
fn a_stretch_past_the_red_zone_panics_though_the_stack_has_room() {
    let past = STACK_RED_ZONE / 1024 + 8;
    let said = on_a_large_stack(move || {
        with_stack_headroom(|| unchecked(past));
    })
    .expect_err("the stretch is longer than the headroom");
    assert!(said.downcast_ref::<String>().is_some_and(|m| m.contains("with_stack_headroom")), "{said:?}");
}

#[test]
fn stretches_within_it_add_up_to_any_depth() {
    fn checked(n: usize) -> usize {
        with_stack_headroom(|| if n == 0 { 0 } else { unchecked(16) + checked(n - 1) })
    }
    on_a_large_stack(|| {
        checked(2_000);
    })
    .expect("no stretch is long");
}

/// A loop right at the red zone moves onto a segment at every step: all of
/// them move onto the same one.
#[cfg(unix)]
#[test]
fn a_loop_at_the_edge_maps_one_segment() {
    #[inline(never)]
    fn down(frames: usize) -> usize {
        let frame = std::hint::black_box([1u8; 1024]);
        if segments::remaining() >= STACK_RED_ZONE {
            return down(frames + 1) + usize::from(frame[frames % 1024]);
        }
        (0..100).map(|step| with_stack_headroom(|| step)).sum()
    }
    on_a_large_stack(|| {
        down(0);
        assert_eq!(segments::MAPPED.get(), 1);
    })
    .expect("one segment");
}

/// What panics on a segment is caught outside it, and the stack left over is
/// known again: the next walk goes down as the first did.
#[cfg(unix)]
#[test]
fn a_panic_on_a_segment_comes_back_to_its_caller() {
    on_a_large_stack(|| {
        let before = segments::remaining();
        let caught = std::panic::catch_unwind(|| segments::run(|| panic!("on a segment")));
        assert_eq!(caught.expect_err("it panicked").downcast_ref::<&str>(), Some(&"on a segment"));
        assert_eq!(segments::remaining(), before);
        assert_eq!(segments::run(|| 7), 7);
        assert_eq!(segments::MAPPED.get(), 1);
    })
    .expect("caught");
}

/// Room asked for by depth holds a recursion that never asks for headroom,
/// and is given back.
#[cfg(unix)]
#[test]
fn room_for_a_depth_holds_an_unguarded_recursion() {
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let before = segments::remaining();
            // `unchecked` ends in a headroom check, which allows the stretch
            assert_eq!(with_stack_for(2_000, || unchecked(2_000)), 2_000);
            assert_eq!(segments::MAPPED.get(), 1);
            assert_eq!(segments::remaining(), before);
        })
        .expect("spawn")
        .join()
        .expect("the room holds it");
}

/// A shallow file runs on the stack the thread has.
#[cfg(unix)]
#[test]
fn room_the_stack_already_has_maps_nothing() {
    on_a_large_stack(|| {
        assert_eq!(with_stack_for(40, || 7), 7);
        assert_eq!(segments::MAPPED.get(), 0);
    })
    .expect("no segment");
}
