use super::*;

fn step(what: Option<&str>, line: Option<usize>, file: &str) -> Step {
    Step { what: what.map(Into::into), row: line.map(|l| l - 1), file: Some(file.into()) }
}

#[test]
fn a_line_is_told_once_and_a_file_where_it_changes() {
    let steps = [
        step(Some("$n"), Some(7), "Lib.pm"),
        step(None, Some(7), "Lib.pm"),
        step(None, None, "Lib.pm"),
        step(None, Some(9), "Lib.pm"),
        step(Some("the call of new"), None, "Other.pm"),
        step(Some("the call of Lib::go"), Some(3), "app.pl"),
        step(Some("the call of Lib::go"), Some(3), "app.pl"),
    ];
    assert_eq!(written(&steps, Path::new("app.pl")), ["$n, line 7 of Lib.pm", "line 9", "the call of new", "the call of Lib::go, line 3 of app.pl"]);
}

#[test]
fn a_long_stack_keeps_both_ends() {
    let steps: Vec<Step> = (1..=20).map(|line| step(None, Some(line), "a.pl")).collect();
    assert_eq!(
        written(&steps, Path::new("a.pl")),
        ["line 1", "line 2", "line 3", "line 4", "line 5", "line 6", "line 7", "line 8", "(10 more)", "line 19", "line 20"]
    );
}

/// `n` turns of a loop: each writes to the last one's answer (even), and
/// reads that back (odd).
fn turns(n: u32) -> Option<OnItself> {
    most_on_itself(0..2 * n, |m| Some(if m % 2 == 0 { "write" } else { "read" }), |m| m.checked_sub(1).into_iter().collect())
}

#[test]
fn a_loop_is_as_deep_as_its_turns_and_shows_one() {
    assert_eq!(turns(100), Some(OnItself { deep: 100, turn: vec![198, 197] }));
    let said = turns(100).and_then(|l| l.said(|part| (part % 2 == 1).then(|| format!("part {part}"))));
    assert_eq!(said.as_deref(), Some("May never end: 100 rounds of one loop so far, each on the answer of the one before. Each round: part 197."));
}

#[test]
fn many_of_one_operation_side_by_side_are_no_loop() {
    // One key read a thousand times off one value.
    let found = most_on_itself(0..1000, |_| Some("read"), |m| if m == 0 { vec![] } else { vec![0] });
    assert_eq!(found, Some(OnItself { deep: 2, turn: vec![1] }));
    assert_eq!(found.and_then(|l| l.said(|_| Some("a read of {k}".into()))), None);
}

#[test]
fn as_deep_as_the_slowest_checks_that_end_is_not_called_endless() {
    assert_eq!(turns(28).and_then(|l| l.said(|_| Some("a write".into()))), None);
}
