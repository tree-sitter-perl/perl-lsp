//! What a file that only opens a package (`package cron; sub list { () }` in a
//! test) says of a call elsewhere: a guess to show, never a proof to warn on
//! (`docs/adr/program-boundaries.md`).

use super::*;
use crate::index::module_index::ModuleIndex;
use std::sync::Arc;

/// `check line` of each warning `asker`, one of `files`, raises.
fn warned(files: &[(&str, &str)], asker: &str) -> Vec<String> {
    let warnings = found(files, asker).into_iter().filter(|d| d.severity == Some(DiagnosticSeverity::WARNING));
    warnings.map(|d| format!("{} {}", check_of(&d), d.range.start.line)).collect()
}

/// `line: message` of each hint `check` gives in `asker`.
fn hinted(files: &[(&str, &str)], asker: &str, check: &str) -> Vec<String> {
    let hints = found(files, asker).into_iter().filter(|d| d.severity == Some(DiagnosticSeverity::HINT) && check_of(d) == check);
    hints.map(|d| format!("{}: {}", d.range.start.line, d.message)).collect()
}

fn check_of(d: &Diagnostic) -> &str {
    match &d.code {
        Some(NumberOrString::String(code)) => code,
        _ => unreachable!("every check has a name"),
    }
}

fn found(files: &[(&str, &str)], asker: &str) -> Vec<Diagnostic> {
    let index = ModuleIndex::new_for_test();
    let mut asked = None;
    for (path, source) in files {
        let mut fa = parse_analysis(source);
        fa.set_origin(Some(std::path::Path::new(path)));
        let fa = Arc::new(fa);
        index.register_workspace_resident(path.into(), Arc::clone(&fa));
        if *path == asker {
            asked = Some(fa);
        }
    }
    collect_diagnostics(&asked.expect("the asker is a file"), &index, Default::default())
}

const LIST: (&str, &str) = ("/w/time/lib.pl", "sub find {\n    foreach my $j (cron::list_jobs()) {\n        $j->{x};\n    }\n}\n1;\n");
const EMPTY: (&str, &str) = ("/w/t/backup.t", "package cron;\nsub list_jobs { () }\n");

#[test]
fn an_empty_list_a_test_stands_in_leaves_other_loops_alone() {
    assert_eq!(warned(&[LIST, EMPTY], "/w/time/lib.pl"), Vec::<String>::new());
}

#[test]
fn an_empty_list_is_read_where_every_program_runs_the_stand_in() {
    let run = ("/w/run.pl", "require './t/backup.t';\nrequire './time/lib.pl';\n");
    assert_eq!(warned(&[LIST, EMPTY, run], "/w/time/lib.pl"), ["never-runs 2"]);
    let other = ("/w/other.pl", "require './time/lib.pl';\n");
    assert_eq!(warned(&[LIST, EMPTY, run, other], "/w/time/lib.pl"), Vec::<String>::new());
}

#[test]
fn the_module_itself_is_proof_whoever_loads_it() {
    let module = ("/w/lib/cron.pm", "package cron;\nsub list_jobs { () }\n1;\n");
    assert_eq!(warned(&[LIST, module], "/w/time/lib.pl"), ["never-runs 2"]);
}

const UI: &str = "package ui;\nsub show { my $h = shift; return $h->{name} }\n1;\n";

#[test]
fn a_stand_in_breaks_on_no_argument() {
    let calls = ("/w/a/save.pl", "ui::show('text');\n");
    assert_eq!(warned(&[calls, ("/w/t/ui.t", UI)], "/w/a/save.pl"), Vec::<String>::new());
    assert_eq!(warned(&[calls, ("/w/lib/ui.pm", UI)], "/w/a/save.pl"), ["argument-breaks-sub 0"]);
}

const BREAKS: &str = "argument-breaks-sub";
const HOOKS: (&str, &str) = ("/w/acme-hooks.pl", "sub need { my ($o) = @_; return $o->{max} + 1 }\n1;\n");

/// `do "./$ENV{SITE}-hooks.pl"` finds one file here, and a site brings its own.
#[test]
fn an_argument_hooks_a_site_may_replace_die_on_is_a_hint_that_names_them() {
    let hint = ["1: argument 1 is 'ten', and 'need' dies on it in acme-hooks.pl, using it as a hash reference"];
    for load in ["do \"./$ENV{SITE}-hooks.pl\";\nneed('ten');\n", "do './acme-hooks.pl' if -e './acme-hooks.pl';\nneed('ten');\n"] {
        assert_eq!(warned(&[HOOKS, ("/w/app.pl", load)], "/w/app.pl"), Vec::<String>::new(), "{load}");
        assert_eq!(hinted(&[HOOKS, ("/w/app.pl", load)], "/w/app.pl", BREAKS), hint, "{load}");
    }
    let always = ("/w/app.pl", "do './acme-hooks.pl';\nneed('ten');\n");
    assert_eq!(warned(&[HOOKS, always], "/w/app.pl"), ["argument-breaks-sub 1"]);
}

/// A file no program runs with the call has no say, not even in a hint.
#[test]
fn a_file_that_never_runs_with_the_call_gives_no_hint() {
    let calls = ("/w/a/save.pl", "ui::show('text');\n");
    assert_eq!(hinted(&[calls, ("/w/t/ui.t", UI)], "/w/a/save.pl", BREAKS), Vec::<String>::new());
}

/// Each arm loads a `need` of its own, so one of them runs for sure.
#[test]
fn every_file_that_may_be_the_one_has_to_die_on_it() {
    let app = ("/w/app.pl", "if ($^O eq 'linux') { require './linux.pl' } else { require './bsd.pl' }\nneed('ten');\n");
    let dies = |path: &'static str| (path, "sub need { my ($o) = @_; return $o->{max} }\n1;\n");
    let takes = ("/w/bsd.pl", "sub need { my ($o) = @_; return \"$o\" }\n1;\n");
    assert_eq!(warned(&[app, dies("/w/linux.pl"), dies("/w/bsd.pl")], "/w/app.pl"), ["argument-breaks-sub 1"]);
    assert_eq!(warned(&[app, dies("/w/linux.pl"), takes], "/w/app.pl"), Vec::<String>::new());
    assert_eq!(
        hinted(&[app, dies("/w/linux.pl"), takes], "/w/app.pl", BREAKS),
        ["1: argument 1 is 'ten', and 'need' dies on it in linux.pl, using it as a hash reference"],
    );
}

/// Hooks that may bring a `need` of their own don't change which one the call
/// was written for.
#[test]
fn a_sub_there_for_sure_is_the_one_a_call_is_held_to() {
    let app = ("/w/app.pl", "require './lib.pl';\ndo './acme-hooks.pl' if $ENV{ACME};\nneed('ten');\n");
    let takes = ("/w/lib.pl", "sub need { my ($o) = @_; return \"$o\" }\n1;\n");
    assert_eq!(hinted(&[app, takes, HOOKS], "/w/app.pl", BREAKS), Vec::<String>::new());
    let dies = ("/w/lib.pl", "sub need { my ($o) = @_; return $o->[0] }\n1;\n");
    let other = ("/w/acme-hooks.pl", "sub need { my ($o) = @_; return \"$o\" }\n1;\n");
    assert_eq!(warned(&[app, dies, other], "/w/app.pl"), ["argument-breaks-sub 2"]);
}

/// The sub called is there for sure, and hands its argument to one that isn't.
#[test]
fn a_hint_names_the_file_the_argument_is_handed_on_to() {
    let app = ("/w/app.pl", "require './lib.pl';\nstart('ten');\n");
    let lib = ("/w/lib.pl", "do \"./$ENV{SITE}-hooks.pl\";\nsub start { my ($o) = @_; need($o); return 1 }\n1;\n");
    assert_eq!(warned(&[app, lib, HOOKS], "/w/app.pl"), Vec::<String>::new());
    assert_eq!(
        hinted(&[app, lib, HOOKS], "/w/app.pl", BREAKS),
        ["1: argument 1 is 'ten', and 'start' dies on it in acme-hooks.pl, handing it on to 'need', which uses it as a hash reference"],
    );
}

/// Two files of one program call the same stand-in: the one that loads it
/// always has it, and the one the program starts with only may.
#[test]
fn each_file_of_a_program_has_its_own_answer() {
    let run = |load: &'static str| ("/w/run.pl", load);
    let lib = "require './t/backup.t';\npackage lib;\nsub jobs { cron::list_jobs() }\n\
        foreach my $j (lib::jobs(), run::jobs()) {\n    $j->{x};\n}\n";
    let warned = |start| warned(&[start, ("/w/time/lib.pl", lib), EMPTY], "/w/time/lib.pl");
    assert_eq!(warned(run("require './time/lib.pl';\npackage run;\nsub jobs { cron::list_jobs() }\n")), ["never-runs 4"]);
    assert_eq!(warned(run("require './time/lib.pl' if $ENV{TIMES};\npackage run;\nsub jobs { cron::list_jobs() }\n")), Vec::<String>::new());
}
