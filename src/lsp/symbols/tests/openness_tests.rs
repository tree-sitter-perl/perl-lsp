//! A name nothing declares is reported only where every sub of its package is
//! known (`docs/adr/openness.md`).

use super::*;
use crate::model::checks::Check;
use crate::model::file_analysis::CrossFileLookup;

/// The names reported as unknown in the first of `files`, all of one project.
fn unknown_in(files: &[(&str, &str)]) -> Vec<String> {
    let index = crate::index::module_index::ModuleIndex::new_for_test();
    let read = |(path, source): &(&str, &str)| {
        let mut analysis = parse_analysis(source);
        analysis.set_origin(Some(std::path::Path::new(path)));
        analysis
    };
    for file in files {
        index.insert_workspace_for_test(file.0.into(), read(file));
    }
    let mut out: Vec<String> = collect_diagnostics(&read(&files[0]), &index, Default::default())
        .into_iter()
        .filter(|d| {
            let of = |c: Check| d.code == Some(NumberOrString::String(c.name().into()));
            of(Check::UnresolvedFunction) || of(Check::UnresolvedMethod)
        })
        .filter_map(|d| d.message.split('\'').nth(1).map(str::to_string))
        .collect();
    out.sort();
    out.dedup();
    out
}

fn unknown(source: &str) -> Vec<String> {
    unknown_in(&[("/p/lib/P.pm", source)])
}

/// A computed name keeps only the names it may be.
#[test]
fn a_name_that_fits_a_computed_one_is_not_reported() {
    for (install, left) in [
        ("for my $f (@fields) { no strict 'refs'; *{\"get_$f\"} = sub { $_[0]{$f} }; }", vec!["put_x"]),
        ("for my $f (@fields) { *{__PACKAGE__ . \"::get_$f\"} = sub { 1 }; }", vec!["put_x"]),
        ("for my $f (@fields) { *{\"P::${f}_x\"} = sub { 1 }; }", vec![]),
        ("for my $f (@fields) { *$f = sub { 1 }; }", vec![]),
        ("for my $f (@fields) { *$f = make($f); }", vec![]),
        ("for my $f (@fields) { eval \"sub get_$f { 1 }\"; }", vec!["put_x"]),
        ("eval 'sub get_x { 1 }';", vec!["put_x"]),
        ("eval 'package P; sub put_x { 1 }';", vec!["get_x"]),
        // None of these makes a sub of `P`.
        ("for my $f (@fields) { *{\"Other::get_$f\"} = sub { 1 }; }", vec!["get_x", "put_x"]),
        ("for my $f (@fields) { *$f = \\$h{$f}; }", vec!["get_x", "put_x"]),
        ("for my $f (@fields) { *$f = 'text'; }", vec!["get_x", "put_x"]),
        ("eval 'package Other; sub get_x { 1 }';", vec!["get_x", "put_x"]),
        ("eval $code;", vec!["get_x", "put_x"]),
    ] {
        assert_eq!(unknown(&format!("package P;\nour @fields = @ARGV;\n{install}\nget_x();\nput_x();\n1;\n")), left, "{install}");
    }
}

#[test]
fn an_autoload_of_the_package_answers_for_its_functions() {
    assert_eq!(unknown("package P;\nsub AUTOLOAD { 1 }\ngo();\n1;\n"), Vec::<String>::new());
    assert_eq!(unknown("package P;\npackage Q;\nsub AUTOLOAD { 1 }\npackage P;\ngo();\n1;\n"), ["go"]);
}

/// Another file of the package, or a class a parent's file fills, counts.
#[test]
fn a_computed_name_opens_its_package_in_every_file() {
    let maker = ("/p/lib/P/Make.pm", "package P;\nfor my $f (@ARGV) { *{\"get_$f\"} = sub { 1 } }\n1;\n");
    let user = ("/p/lib/P.pm", "package P;\nsub new { bless {}, shift }\nget_x();\nput_x();\n1;\n");
    assert_eq!(unknown_in(&[user, maker]), ["put_x"]);
    let kid = ("/p/lib/Kid.pm", "package Kid;\nuse parent 'P';\nsub go { my $self = shift; $self->get_x; $self->put_x }\n1;\n");
    assert_eq!(unknown_in(&[kid, user, maker]), ["put_x"]);
}

/// Two scripts that never run together share no `main`.
#[test]
fn a_computed_name_in_main_opens_its_own_program() {
    let script = ("/p/bin/run.pl", "require './lib.pl';\nget_x();\n");
    let other = ("/p/bin/other.pl", "for my $f (@ARGV) { *{\"get_$f\"} = sub { 1 } }\n");
    assert_eq!(unknown_in(&[script, other]), ["get_x"]);
    let lib = ("/p/bin/lib.pl", other.1);
    assert_eq!(unknown_in(&[script, lib]), Vec::<String>::new());
}

/// A role's requirement is met by a method made at run time.
#[test]
fn a_computed_method_may_meet_a_role() {
    let source = |name: &str| {
        format!("package R;\nuse Moo::Role;\nrequires '{name}';\npackage C;\nuse Moo;\nwith 'R';\nfor my $f (@ARGV) {{ *{{\"get_$f\"}} = sub {{ 1 }} }}\n1;\n")
    };
    let index = moo_installed_index();
    let unmet = |name: &str| parse_analysis(&source(name)).unfulfilled_role_requires(Some(&index)).len();
    assert_eq!((unmet("get_x"), unmet("put_x")), (0, 1));
}

#[test]
fn an_open_package_states_why() {
    let analysis = parse_analysis("package P;\nuse parent -norequire, 'Q';\nfor my $f (@ARGV) { *{\"get_$f\"} = sub { 1 } }\npackage Q;\nsub AUTOLOAD { 1 }\n1;\n");
    let index = crate::index::module_index::ModuleIndex::new_for_test();
    let causes: Vec<String> = analysis.open_causes("P", Some(&index as &dyn CrossFileLookup)).iter().map(|c| c.to_string()).collect();
    assert_eq!(causes, ["P has an AUTOLOAD", "P installs subs named get_…"]);
}
