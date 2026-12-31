//! `do FILE` / `require PATH` as facts: which file, and the package it runs in.

use super::*;

fn loads(src: &str) -> Vec<(String, String)> {
    build_fa(src).file_loads.iter().map(|l| (l.path.to_string(), l.package.clone().unwrap())).collect()
}

/// The paths that name a file.
fn paths(src: &str) -> Vec<String> {
    build_fa(src).file_loads.iter().filter(|l| l.path.names_a_file()).map(|l| l.path.to_string()).collect()
}

/// How each load runs, in the order they are written.
fn runs(src: &str) -> Vec<LoadRuns> {
    build_fa(src).file_loads.iter().map(|l| l.runs).collect()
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
fn a_path_a_library_puts_together_is_read_as_the_string_it_gives() {
    for (src, path) in [
        ("my $d = shift; require File::Spec->catfile($d, 'web-lib.pl');", "…/web-lib.pl"),
        ("my $d = shift; my $f = File::Spec->catfile($d, '..', 'web-lib.pl'); do $f;", "…/../web-lib.pl"),
        ("my $d = File::Spec->catdir('/srv/', 'app'); do \"$d/a.pl\";", "/srv/app/a.pl"),
        ("my @in = f(); do File::Spec->catfile(@in, 'a.pl');", "…/a.pl"),
        ("do File::Spec->rel2abs('t/a.pl');", "…/t/a.pl"),
        ("do File::Spec->rel2abs('/t/a.pl', '/srv');", "/t/a.pl"),
        ("require File::Spec->rel2abs(File::Spec->catfile(dirname(__FILE__), '..', 'a.pl'));", "…/../a.pl"),
        ("use Cwd qw(abs_path); my $d = abs_path(shift); do \"$d/a.pl\";", "…/a.pl"),
        ("use Cwd qw(abs_path); do abs_path('/srv/a.pl');", "/srv/a.pl"),
        ("use File::Spec::Functions qw(catfile); do catfile('/srv', 'a.pl');", "/srv/a.pl"),
        ("do File::Spec::Functions::catfile('/srv', 'a.pl');", "/srv/a.pl"),
    ] {
        assert_eq!(paths(src), [path], "{src}");
    }
}

#[test]
fn a_path_nothing_narrows_down_names_no_file() {
    for src in [
        "my ($f) = @_; do $f;",
        "my ($d, $n) = @_; do \"$d/$n\";",
        "my ($d, $n) = @_; do \"$d/$n.pm\";",
        "require File::Spec;",
        "require 5.010;",
        "do { 1 };",
        "eval \"require './x.pl'\";",
        "my $f = 'a.pl'; $f = shift; do $f;",
        "do My::Spec->catfile('/srv', 'a.pl');",
        "sub catfile { shift } do catfile('/srv', 'a.pl');",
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

/// What a file loads, and from which package, is what other files see of it.
#[test]
fn a_load_is_part_of_the_surface() {
    let seen = |src: &str| -> Vec<(String, String)> {
        let loads = crate::model::surface::Surface::project(&build_fa(src)).file_loads;
        loads.iter().map(|(path, package, _)| (path.to_string(), package.clone().unwrap())).collect()
    };
    let of = |path: &str, package: &str| vec![(path.to_string(), package.to_string())];
    assert_eq!(seen("\n\ndo 'a.pl';\nsub f { 1 }\n"), of("a.pl", "main"));
    assert_eq!(seen("package P;\ndo 'a.pl';\nsub f { 1 }\n"), of("a.pl", "P"));
    assert_eq!(seen("sub f { 1 }\n"), []);
}

/// A package's `use` lines are every file of the package's to call.
#[test]
fn what_a_use_brings_is_part_of_the_surface() {
    let brought = |src: &str| -> Vec<String> {
        let rows = crate::model::surface::Surface::project(&build_fa(src)).brought;
        rows.iter()
            .map(|row| {
                let names: Vec<_> = row.names.iter().map(|n| n.local_name.as_str()).collect();
                format!("{}: {} [{}]{}", row.package, row.module, names.join(" "), if row.empty_import { " none" } else { "" })
            })
            .collect()
    };
    assert_eq!(brought("package P;\n\nuse B;\nuse A 'f';\n1;\n"), ["P: B []", "P: A [f]"], "in the order written: the later wins a name");
    assert_eq!(brought("package Q;\nuse A 'g';\nuse B ();\n1;\n"), ["Q: A [g]", "Q: B [] none"]);
    assert_eq!(brought("package Z;\nuse A 'f';\npackage P;\nuse B;\n1;\n"), ["P: B []", "Z: A [f]"]);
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

/// Each choice doubles the spellings of a string that reads it, and each
/// append of a string to itself its length. The part that would pass a limit
/// (1,024 spellings, 4,096 bytes) is unknown and the rest is still read; an
/// append past it leaves the variable unknown.
#[test]
fn a_string_of_many_choices_is_read_as_far_as_the_limit() {
    let chosen = |n: usize| (0..n).map(|i| format!("my $c{i} = $x ? 'a' : 'b'; ")).collect::<String>();
    let read = |n: usize| (0..n).map(|i| format!("$c{i}")).collect::<String>();
    let spelled = paths(&format!("{} do \"{}.pl\";", chosen(11), read(11)));
    assert_eq!(spelled.len(), 1024);
    assert_eq!((spelled[0].as_str(), spelled[1023].as_str()), ("aaaaaaaaaa….pl", "bbbbbbbbbb….pl"));
    // One choice read twice is the same string in both places.
    assert_eq!(paths(&format!("{} do \"$c0$c0.pl\";", chosen(1))), ["aa.pl", "bb.pl"]);
    let appended = |times| paths(&format!("my $s = './'; {} do $s;", "$s .= $x ? 'a' : 'b'; ".repeat(times)));
    assert_eq!((appended(10).len(), appended(10)[0].as_str()), (1024, "./aaaaaaaaaa"));
    assert_eq!(appended(11), [""; 0]);
    // Doubled twelve times it fills the limit, so the thirteenth adds nothing.
    let doubled = paths(&format!("my $d = 'x'; {} do $d;", "$d = \"$d$d\"; ".repeat(13)));
    assert_eq!(doubled, [format!("{}…", "x".repeat(4096))]);
}

/// `do $f;` runs a file nobody can name, which is not the same as running none.
#[test]
fn a_load_of_an_unknown_file_is_still_a_load() {
    assert_eq!(loads("my ($f) = @_; do $f;"), [("…".to_string(), "main".to_string())]);
    assert_eq!(loads("do { 1 };"), []);
}

#[test]
fn a_load_says_whether_it_always_runs() {
    use LoadRuns::{Always, Maybe, OnArm};
    assert_eq!(runs("do 'a.pl'; do 'b.pl' if $x; sub f { do 'c.pl' }"), [Always, Maybe, Maybe]);
    assert_eq!(
        runs("if ($x) { do 'a.pl' } else { do 'b.pl' } if ($y) { do 'c.pl' }"),
        [OnArm { of: 0, nth: 0, arms: 2 }, OnArm { of: 0, nth: 1, arms: 2 }, Maybe],
    );
}
