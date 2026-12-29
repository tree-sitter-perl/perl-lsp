use super::*;

const DEREFS: &str = "sub f { my ($id) = @_; my $x; $x->go; my $y = $id ? 'A' : undef; $y->go; }\n";

fn names(source: &str, options: DiagnosticOptions) -> Vec<&'static str> {
    let analysis = crate::lsp::symbols::tests::diagnostics_tests::parse_analysis(source);
    run(&analysis, &ModuleIndex::new_for_test(), &options).iter().map(|f| check_of(f).unwrap().name()).collect()
}

#[test]
fn only_the_checks_that_are_on_run() {
    assert_eq!(names(DEREFS, DiagnosticOptions::default()), ["undef-deref"]);
    assert_eq!(names(DEREFS, DiagnosticOptions { optional_deref: true, ..Default::default() }), ["undef-deref", "optional-deref"]);
}

#[test]
fn an_input_is_worked_out_once_however_many_checks_read_it() {
    timings::enable();
    names(DEREFS, DiagnosticOptions::every_check());
    let parts = timings::check_parts();
    let times = |name: &str| parts.iter().find(|p| p.name == name).map(|p| p.times);
    assert_eq!(PERL.iter().filter(|r| r.reads.contains(&"input.derefs")).count(), 7);
    assert_eq!(times("input.derefs"), Some(1));
    assert_eq!(times("optional-deref"), Some(1));
}

#[test]
fn an_input_only_an_off_check_reads_is_not_worked_out() {
    timings::enable();
    names(DEREFS, DiagnosticOptions::default());
    let ran: Vec<_> = timings::check_parts().iter().map(|p| p.name).filter(|n| n.starts_with(PREFIX)).collect();
    assert!(ran.contains(&"input.derefs"));
    assert!(!ran.contains(&"input.guards"));
}

/// A check may have a row per reach, but one finding of it has one source.
#[test]
fn a_check_is_on_through_one_row_at_a_time() {
    let twice = |rows: &[Row], options: &DiagnosticOptions| -> Vec<&str> {
        let mut seen = std::collections::HashSet::new();
        rows.iter().filter(|r| (r.on)(options)).map(|r| r.check.name()).filter(|name| !seen.insert(*name)).collect()
    };
    for rows in [PERL, PACKS] {
        assert_eq!(twice(rows, &DiagnosticOptions::default()), [""; 0]);
        assert_eq!(twice(rows, &DiagnosticOptions::every_check()), [""; 0]);
    }
}

/// `stress/shapes/run.sh` holds the work under each row's counter to its
/// source's growth, so an input without a row could grow unseen.
#[test]
fn every_input_has_a_growth_row() {
    let growth = include_str!("../../../../stress/shapes/growth.tsv");
    let counters: Vec<&str> = growth.lines().filter(|l| !l.starts_with('#')).filter_map(|l| l.split('\t').nth(2)).collect();
    let without: Vec<_> = Inputs::NAMES.iter().filter(|n| !counters.contains(&format!("{n}.work").as_str())).collect();
    assert_eq!(without, [&""; 0]);
}
