use super::*;

fn open(work: Work, path: &str, since: Instant) -> Open {
    Open { work, path: path.into(), since, warn_at: Duration::from_secs(5), samples: Samples::default(), asking: None, doing: None, asked: Arc::default() }
}

#[test]
fn a_pass_past_the_limit_is_named_with_the_file_it_is_reading() {
    let start = Instant::now();
    let at = |secs| start + Duration::from_secs(secs);
    let mut w = Worker(vec![open(Work::Checking, "t/database.t", start)]);
    assert_eq!(w.look(at(1)), Vec::<String>::new());
    w.0[0].asking = Some("Math/BigInt.pm".into());
    assert_eq!(w.look(at(5)), ["[slow] 5s and still checking t/database.t: 50% in Math/BigInt.pm"]);
    assert_eq!(w.look(at(9)), Vec::<String>::new(), "named again only at twice the time");
    assert_eq!(w.look(at(10)), ["[slow] 10s and still checking t/database.t: 75% in Math/BigInt.pm"]);
}

#[test]
fn a_pass_inside_another_leaves_the_outer_clock_running() {
    let start = Instant::now();
    let mut w = Worker(vec![
        open(Work::Checking, "outer.pl", start),
        open(Work::Reading, "inner.pm", start + Duration::from_secs(4)),
    ]);
    assert_eq!(w.look(start + Duration::from_secs(5)), ["[slow] 5s and still checking outer.pl: 100% in inner.pm"]);
}

#[test]
fn a_second_pass_over_the_open_file_is_part_of_the_first() {
    let _outer = pass(Work::Checking, Path::new("same.pl")).expect("the first pass opens");
    assert!(pass(Work::Reading, Path::new("same.pl")).is_none());
    assert!(pass(Work::Reading, Path::new("other.pm")).is_some());
}

#[test]
fn a_question_inside_another_hands_the_outer_file_back() {
    let _pass = pass(Work::Checking, Path::new("asker.pl"));
    let reads = || WORKER.with(|w| lock(w).0[0].asking.clone());
    let _outer = asking(Path::new("a.pm"));
    {
        let _inner = asking(Path::new("b.pm"));
        assert_eq!(reads(), Some("b.pm".into()));
    }
    assert_eq!(reads(), Some("a.pm".into()));
}

#[test]
fn the_list_names_each_file_once_slowest_first_and_counts_the_rest() {
    let mut slow = Slow::default();
    let mut add = |path: &str, secs| slow.add(Work::Checking, path.into(), Duration::from_secs(secs), Samples::default());
    for (path, secs) in [("a", 20), ("b", 40), ("a", 30), ("c", 19), ("d", 18), ("e", 17), ("f", 16)] {
        add(path, secs);
    }
    for (path, secs) in [("g", 15), ("h", 14), ("i", 13), ("j", 12), ("k", 11), ("l", 10)] {
        add(path, secs);
    }
    assert_eq!(
        slow.report(Duration::from_secs(5)),
        [
            "Slow files:",
            "  40.0s checking b",
            "  30.0s checking a (2 times, this the longest)",
            "  19.0s checking c",
            "  18.0s checking d",
            "  17.0s checking e",
            "  16.0s checking f",
            "  15.0s checking g",
            "  14.0s checking h",
            "  13.0s checking i",
            "  12.0s checking j",
            "  and 2 more",
        ]
    );
}

#[test]
fn a_run_with_no_slow_file_says_nothing() {
    assert_eq!(Slow::default().report(Duration::from_secs(5)), Vec::<String>::new());
}

#[test]
fn a_file_of_many_quick_symbols_is_listed_by_their_sum() {
    let mut slow = Slow::default();
    let mut count = |path: &str, millis, reads: &str| {
        let mut samples = Samples::default();
        samples.note(Path::new(path), Path::new(reads), None);
        slow.add(Work::Counting, path.into(), Duration::from_millis(millis), samples);
    };
    count("big.pm", 2_000, "big.pm");
    count("big.pm", 2_500, "other.pm");
    count("big.pm", 1_500, "big.pm");
    count("small.pm", 4_000, "small.pm");
    assert_eq!(slow.report(Duration::from_secs(5)), ["Slow files:", "  6.0s counting uses in big.pm (3 symbols): 33% in other.pm"]);
}

#[test]
fn a_quick_pass_is_kept_only_for_work_that_adds_up() {
    drop(pass(Work::Checking, Path::new("quick.pl")));
    drop(pass(Work::Counting, Path::new("quick.pl")));
    let kept = lock(slow());
    let kept: Vec<_> = kept.0.keys().filter(|(_, path)| path == Path::new("quick.pl")).map(|(work, _)| work.clone()).collect();
    assert_eq!(kept, [Work::Counting]);
}

#[test]
fn a_slow_request_is_named() {
    let start = Instant::now();
    let mut w = Worker(vec![open(Work::Answering("hover".into()), "app.pl", start)]);
    assert_eq!(w.look(start + Duration::from_secs(5)), ["[slow] 5s and still answering hover in app.pl"]);
}

#[test]
fn a_slow_check_names_the_part_it_was_on() {
    let start = Instant::now();
    let mut w = Worker(vec![open(Work::Checking, "big.pm", start)]);
    w.0[0].doing = Some("input.derefs");
    assert_eq!(w.look(start + Duration::from_secs(1)), Vec::<String>::new());
    w.0[0].asking = Some("other.pm".into());
    assert_eq!(
        w.look(start + Duration::from_secs(5)),
        ["[slow] 5s and still checking big.pm: 50% in other.pm; 100% on input.derefs"]
    );
}

#[test]
fn a_part_inside_another_hands_the_outer_part_back() {
    let _pass = pass(Work::Checking, Path::new("parts.pl"));
    let on = || WORKER.with(|w| lock(w).0[0].doing);
    let _outer = doing("never-runs");
    {
        let _inner = doing("input.derefs");
        assert_eq!(on(), Some("input.derefs"));
    }
    assert_eq!(on(), Some("never-runs"));
}

#[test]
fn a_thread_that_is_asked_is_asked_until_it_says() {
    let _pass = pass(Work::Checking, Path::new("asked.pl"));
    assert!(!asked());
    WORKER.with(|w| lock(w).look(Instant::now() + Duration::from_secs(3600)));
    assert!(asked());
    answer(|_| None);
    assert!(asked(), "it could not say");
    let mut of = None;
    answer(|path| {
        of = Some(path.to_path_buf());
        Some(Vec::new())
    });
    assert_eq!(of, Some("asked.pl".into()));
    assert!(!asked());
}

#[test]
fn a_pass_that_ends_before_it_says_leaves_nothing_asked() {
    let done = pass(Work::Checking, Path::new("done.pl"));
    WORKER.with(|w| lock(w).look(Instant::now() + Duration::from_secs(3600)));
    drop(done);
    assert!(!asked());
}

#[test]
fn a_place_is_written_under_its_file() {
    let lines = ["$view, line 13".to_string(), "line 9".to_string()];
    assert_eq!(answered(Path::new("esx.pm"), &lines), Some("[slow] esx.pm is working out:\n  $view, line 13\n  line 9".into()));
    assert_eq!(answered(Path::new("esx.pm"), &[]), None);
}

#[test]
fn a_slow_file_names_what_it_asked_most_often() {
    let mut slow = Slow::default();
    let calls = tally::Most { total: 3159, named: vec![("round (Math::BigInt)".to_string(), 900), ("new (Math::BigInt)".to_string(), 1)] };
    slow.add(Work::Checking, "JSON/PP.pm".into(), Duration::from_secs(32), Samples { calls, ..Samples::default() });
    assert_eq!(
        slow.report(Duration::from_secs(5)),
        ["Slow files:", "  32.0s checking JSON/PP.pm; 3159 calls asked: round (Math::BigInt) 900 times, new (Math::BigInt) once"]
    );
}
