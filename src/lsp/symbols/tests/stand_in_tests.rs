//! What a file that only opens a package (`package cron; sub list { () }` in a
//! test) says of a call elsewhere: a guess to show, never a proof to warn on
//! (`docs/adr/program-boundaries.md`).

use super::*;
use crate::index::module_index::ModuleIndex;
use std::sync::Arc;

/// `check line` of each warning `asker`, one of `files`, raises.
fn warned(files: &[(&str, &str)], asker: &str) -> Vec<String> {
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
        .into_iter()
        .filter(|d| d.severity == Some(DiagnosticSeverity::WARNING))
        .map(|d| match d.code {
            Some(NumberOrString::String(code)) => format!("{code} {}", d.range.start.line),
            _ => unreachable!("every check has a name"),
        })
        .collect()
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

/// `do "./$ENV{SITE}-hooks.pl"` finds one file here, and a site brings its own.
#[test]
fn hooks_a_site_may_replace_break_on_no_argument() {
    let hooks = ("/w/acme-hooks.pl", "sub need { my ($o) = @_; return $o->{max} + 1 }\n1;\n");
    let app = |load: &'static str| ("/w/app.pl", load);
    assert_eq!(warned(&[hooks, app("do \"./$ENV{SITE}-hooks.pl\";\nneed('ten');\n")], "/w/app.pl"), Vec::<String>::new());
    assert_eq!(warned(&[hooks, app("do './acme-hooks.pl' if -e './acme-hooks.pl';\nneed('ten');\n")], "/w/app.pl"), Vec::<String>::new());
    assert_eq!(warned(&[hooks, app("do './acme-hooks.pl';\nneed('ten');\n")], "/w/app.pl"), ["argument-breaks-sub 1"]);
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
