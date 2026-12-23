//! `do FILE` / `require PATH` as facts: which file, and the package it runs in.

use super::*;

fn loads(src: &str) -> Vec<(String, String)> {
    build_fa(src).file_loads.iter().map(|l| (l.path.to_string(), l.package.clone())).collect()
}

fn paths(src: &str) -> Vec<String> {
    loads(src).into_iter().map(|(path, _)| path).collect()
}

#[test]
fn a_path_is_recorded_however_it_is_spelled() {
    for (src, path) in [
        ("do 'forms-lib.pl';", "forms-lib.pl"),
        ("do('forms-lib.pl');", "forms-lib.pl"),
        ("require './web-lib.pl';", "./web-lib.pl"),
        ("require \"$ENV{ROOT}/web-lib.pl\";", "…/web-lib.pl"),
        ("do root() . '/web-lib.pl';", "…/web-lib.pl"),
        ("my $d = shift; do $d . '/web-lib.pl';", "…/web-lib.pl"),
        ("my $d = shift; my $f = \"$d/web-lib.pl\"; do $f;", "…/web-lib.pl"),
        ("my $d = shift; my $f = $d . '/web-lib.pl'; do \"$f\";", "…/web-lib.pl"),
        ("use constant ROOT => '/srv/app'; do ROOT . '/web-lib.pl';", "/srv/app/web-lib.pl"),
        ("my $d = '/srv'; do \"${d}/web-lib.pl\";", "/srv/web-lib.pl"),
        ("my $d = {}; do \"$$d/web-lib.pl\";", "…/web-lib.pl"),
        ("do \"@{[root()]}/web-lib.pl\";", "…/web-lib.pl"),
        ("my ($p) = @_; my $f = \"$attr{m}/FHEM/$p.pm\"; my $r = eval { my $s = do \"$f\"; $s };", "…/FHEM/….pm"),
    ] {
        assert_eq!(paths(src), [path], "{src}");
    }
}

#[test]
fn a_path_nothing_narrows_down_is_not_a_load() {
    for src in [
        "my ($f) = @_; do $f;",
        "my ($d, $n) = @_; do \"$d/$n\";",
        "my ($d, $n) = @_; do \"$d/$n.pm\";",
        "require File::Spec;",
        "require 5.010;",
        "do { 1 };",
        "eval \"require './x.pl'\";",
        "my $f = 'a.pl'; $f = shift; do $f;",
    ] {
        assert_eq!(paths(src), Vec::<String>::new(), "{src}");
    }
}

#[test]
fn a_loop_over_names_loads_each() {
    assert_eq!(paths("for my $n (qw(a b)) { require \"./$n-lib.pl\" }"), ["./a-lib.pl", "./b-lib.pl"]);
}

#[test]
fn a_load_carries_the_package_that_runs_it() {
    assert_eq!(
        loads("do 'a.pl'; package Shop; sub f { do 'b.pl' } package Cart { require 'c.pl' }"),
        [("a.pl", "main"), ("b.pl", "Shop"), ("c.pl", "Cart")].map(|(p, k)| (p.to_string(), k.to_string())),
    );
}

#[test]
fn a_load_is_part_of_the_surface() {
    use crate::model::surface::Surface;
    let with = Surface::project(&build_fa("do 'a.pl';\nsub f { 1 }\n"));
    assert_eq!(with, Surface::project(&build_fa("\n\ndo 'a.pl';\nsub f { 1 }\n")), "moving a load changes nothing");
    assert_ne!(with, Surface::project(&build_fa("sub f { 1 }\n")));
    assert_ne!(with, Surface::project(&build_fa("package P;\ndo 'a.pl';\nsub f { 1 }\n")));
}

/// A package's `use` lines are every file of the package's to call.
#[test]
fn what_a_use_brings_is_part_of_the_surface() {
    use crate::model::surface::Surface;
    let surface = |src: &str| Surface::project(&build_fa(src));
    let with = surface("package P;\nuse A 'f';\nuse B;\n1;\n");
    assert_eq!(with, surface("package P;\n\nuse A 'f';\nuse B;\n1;\n"), "moving a line changes nothing");
    assert_ne!(with, surface("package P;\nuse A 'g';\nuse B;\n1;\n"));
    assert_ne!(with, surface("package P;\nuse A 'f';\nuse B ();\n1;\n"));
    assert_ne!(with, surface("package Q;\nuse A 'f';\nuse B;\n1;\n"));
    assert_ne!(with, surface("package P;\nuse B;\nuse A 'f';\n1;\n"), "the later of two lines wins a name");
}

/// A file run by `do` sees none of the lexicals in force, where a string
/// `eval` may write any of them.
#[test]
fn do_file_writes_no_lexical() {
    let typed = |src: &str| build_fa(src).inferred_type_via_bag("$n", tree_sitter::Point::new(2, 0));
    let kept = typed("my $n = 1;\n1;\n$n;\n");
    assert!(kept.is_some());
    assert_eq!(typed("my $n = 1;\ndo $file;\n$n;\n"), kept);
    assert_ne!(typed("my $n = 1;\neval $code;\n$n;\n"), kept);
}

/// `C ? A : B` is one of two strings, and `A || B` one of two values.
#[test]
fn a_choice_between_paths_loads_each() {
    let lib = "my $f = -r '../lib.pl' ? '../lib.pl' : 'lib.pl'; do $f;";
    assert_eq!(paths(lib), ["../lib.pl", "lib.pl"]);
    assert_eq!(paths("do($ENV{LIB} || 'lib.pl');"), ["lib.pl"]);
    assert_eq!(paths("my $d = $c ? 'a' : 'b'; require \"./$d/x.pl\";"), ["./a/x.pl", "./b/x.pl"]);
}

/// Each choice doubles the spellings of a string that holds it, and each
/// append of a string to itself its length.
#[test]
fn a_string_of_many_choices_is_read_as_far_as_the_limit() {
    let choices: String = (0..40).map(|i| format!("my $c{i} = $x ? 'a{i}' : 'b{i}'; ")).collect();
    let all: String = (0..40).map(|i| format!("$c{i}")).collect();
    assert!(paths(&format!("{choices} do \"{all}.pl\";")).len() <= 1024);
    let appends = "$s .= $x ? 'a' : 'b'; ".repeat(40);
    assert!(paths(&format!("my $s = './'; {appends} do $s;")).len() <= 1024);
    let doubled = "$d = \"$d$d\"; ".repeat(60);
    assert!(paths(&format!("my $d = 'x'; {doubled} do $d;")).iter().all(|p| p.len() <= 5000));
}
