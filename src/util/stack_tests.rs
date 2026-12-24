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
