//! A name nothing declares is reported only where every sub of its package is
//! known (`docs/adr/openness.md`).

use super::*;
use crate::model::checks::Check;
use crate::model::file_analysis::CrossFileLookup;

/// The names reported as unknown in the first of `files`, all of one project.
fn unknown_in(files: &[(&str, &str)]) -> Vec<String> {
    let mut out: Vec<String> = messages_in(files).iter().filter_map(|m| m.split('\'').nth(1).map(str::to_string)).collect();
    out.sort();
    out.dedup();
    out
}

/// What is said of those names.
fn messages_in(files: &[(&str, &str)]) -> Vec<String> {
    let index = crate::index::module_index::ModuleIndex::new_for_test();
    let read = |(path, source): &(&str, &str)| {
        let mut analysis = parse_analysis(source);
        analysis.set_origin(Some(std::path::Path::new(path)));
        analysis
    };
    for file in files {
        index.insert_workspace_for_test(file.0.into(), read(file));
    }
    collect_diagnostics(&read(&files[0]), &index, Default::default())
        .into_iter()
        .filter(|d| {
            let of = |c: Check| d.code == Some(NumberOrString::String(c.name().into()));
            of(Check::UnresolvedFunction) || of(Check::UnresolvedMethod)
        })
        .map(|d| d.message)
        .collect()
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

/// `main` has what every file of the program imports, whatever one file's own
/// `use` of the module leaves out, where that file is sure to be there.
#[test]
fn a_name_another_file_of_the_program_imports_is_known() {
    let dir = ("/p/lib/Dir.pm", "package Dir;\nuse Exporter 'import';\nour @EXPORT_OK = qw(here there nowhere);\nsub here { 1 }\nsub there { 1 }\nsub nowhere { 1 }\n1;\n");
    let hints = |load: &str, lib: &str| {
        let script = format!("use Dir qw(here);\n{load}\nthere();\n");
        messages_in(&[("/p/bin/run.pl", &script), dir, ("/p/bin/lib.pl", lib)])
    };
    let left_out = "'there' is exported by Dir but not imported";
    let maybe = "'there' is exported by Dir but not imported here, only in lib.pl, which may not be loaded";
    assert_eq!(hints("require './lib.pl';", "use Dir qw(there);"), Vec::<String>::new());
    assert_eq!(hints("require './lib.pl';", "sub there { 2 }"), Vec::<String>::new());
    assert_eq!(hints("require './lib.pl';", "use Dir qw(here);"), [left_out]);
    assert_eq!(hints("", "use Dir qw(there);"), [left_out]);
    assert_eq!(hints("require './lib.pl' if $ARGV[0];", "use Dir qw(there);"), [maybe]);
    assert_eq!(hints("require './lib.pl';", "use if $] > 5.020, 'Dir', qw(there);"), [maybe]);
}

/// Either of two files is enough, and a loaded file surely has its loader.
#[test]
fn one_of_the_files_that_import_a_name_is_enough() {
    let dir = ("/p/lib/Dir.pm", "package Dir;\nuse Exporter 'import';\nour @EXPORT_OK = qw(here there);\nsub here { 1 }\nsub there { 1 }\n1;\n");
    let import = "use Dir qw(there);";
    let run = "use Dir qw(here);\nif ($ARGV[0]) { require './a.pl' } else { require './b.pl' }\nthere();\n";
    assert_eq!(messages_in(&[("/p/run.pl", run), dir, ("/p/a.pl", import), ("/p/b.pl", import)]), Vec::<String>::new());
    let part = "use Dir qw(here);\nthere();\n";
    assert_eq!(messages_in(&[("/p/part.pl", part), dir, ("/p/run.pl", "use Dir qw(there);\nrequire './part.pl' if $ARGV[0];\n")]), Vec::<String>::new());
    // The script could load anything; what the project shows is what counts.
    let open = "use Dir qw(there);\ndo $ARGV[1];\nrequire './part.pl' if $ARGV[0];\n";
    assert_eq!(messages_in(&[("/p/part.pl", part), dir, ("/p/run.pl", open), ("/p/other.pl", "do $ARGV[0];\n")]), Vec::<String>::new());
    let maybe = "'there' is exported by Dir but not imported here, only in a.pl and 1 other file, which may not be loaded";
    let run = "use Dir qw(here);\nrequire './a.pl' if $ARGV[0];\nrequire './b.pl' if $ARGV[1];\nthere();\n";
    assert_eq!(messages_in(&[("/p/run.pl", run), dir, ("/p/a.pl", import), ("/p/b.pl", import)]), [maybe]);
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
    let causes = |fa: &crate::model::file_analysis::FileAnalysis| -> Vec<String> {
        fa.open_causes("P", Some(&index as &dyn CrossFileLookup)).iter().map(|c| c.to_string()).collect()
    };
    assert_eq!(causes(&analysis), ["P has AUTOLOAD, which answers any name", "P installs subs named get_…"]);
    index.insert_workspace_for_test("/p/lib/M.pm".into(), parse_analysis("package M;\nour @EXPORT = names();\n1;\n"));
    assert_eq!(causes(&parse_analysis("package P;\nuse M;\n1;\n")), ["M exports names that can't be read"]);
}

/// The names unknown in a file that says `line`, beside a module `M` whose
/// text is `module`.
fn unknown_beside(line: &str, module: &str) -> Vec<String> {
    let user = format!("package P;\n{line}\nget_x();\nput_x();\n1;\n");
    unknown_in(&[("/p/lib/P.pm", &user), ("/p/lib/M.pm", module)])
}

/// A list with a part that can't be read says nothing about a missing name,
/// but only to the `use` that asks for that list.
#[test]
fn an_export_list_that_cannot_be_read_quiets_who_asks_for_it() {
    let both = vec!["get_x", "put_x"];
    let none: Vec<&str> = vec![];
    let module = |lists: &str| format!("package M;\nuse Exporter 'import';\n{lists}\nsub put_y {{ 1 }}\n1;\n");
    for (line, lists, left) in [
        ("use M;", "our @EXPORT = grep { defined &$_ } keys %M::;", &none),
        ("use M;", "our @EXPORT = ('put_y', names());", &none),
        ("use M;", "our @EXPORT = ('put_y');", &both),
        ("use M;", "our @EXPORT = ();", &both),
        ("use M;", "our @EXPORT = our @EXPORT_OK = qw(put_y);", &both),
        ("use M ();", "our @EXPORT = names();", &both),
        ("use M 'put_y';", "our @EXPORT_OK = ('put_y', names());", &both),
        ("use M ':all';", "our %EXPORT_TAGS = (all => \\@names);", &none),
        ("use M ':all';", "our %EXPORT_TAGS = (all => make());", &none),
        // A call's arguments are not the names it gives.
        ("use M ':all';", "my @subs = Package::Stash->new('M')->list_all_symbols('CODE'); our %EXPORT_TAGS = (all => \\@subs);", &none),
        ("use M;", "our @EXPORT = names('put_y');", &none),
        ("use M ':all';", "our %EXPORT_TAGS = (all => ['put_y']);", &both),
        ("use M ':all';", "our @EXPORT_OK = ('put_y'); our %EXPORT_TAGS = (all => \\@EXPORT_OK);", &both),
        ("use M;", "our @EXPORT = names(); our %EXPORT_TAGS = (all => ['put_y']);", &none),
        ("use M ':all';", "our @EXPORT = names(); our %EXPORT_TAGS = (all => ['put_y']);", &both),
        ("use M;", "our @EXPORT = ('put_y', @Gone::EXPORT);", &none),
    ] {
        assert_eq!(&unknown_beside(line, &module(lists)), left, "{line} of {lists}");
    }
}

/// A module's own `import` may put subs in whoever asks.
#[test]
fn an_import_that_installs_computed_names_quiets_its_callers() {
    let maker = "package M;\nsub import { my $to = caller; for my $f (@list) { *{\"${to}::get_$f\"} = sub { 1 } } }\n1;\n";
    assert_eq!(unknown_beside("use M;", maker), ["put_x"]);
    assert_eq!(unknown_beside("use M ();", maker), ["get_x", "put_x"]);
    assert_eq!(unknown_beside("", maker), ["get_x", "put_x"]);
    let any = "package M;\nsub import { my $to = caller; shift; *{\"${to}::$_\"} = \\&$_ for @_ }\n1;\n";
    assert_eq!(unknown_beside("use M 'thing';", any), ["get_x", "put_x"]);
}

/// What a module nobody has would bring by default is anyone's guess. A line
/// that lists its names guesses nothing.
#[test]
fn a_module_nobody_has_quiets_what_it_may_bring() {
    let both = ["get_x", "put_x"];
    assert_eq!(unknown_beside("use Gone;", ""), Vec::<String>::new());
    assert_eq!(unknown_beside("use Gone ':all';", ""), Vec::<String>::new());
    assert_eq!(unknown_beside("use Gone ();", ""), both);
    assert_eq!(unknown_beside("use Gone 'thing';", ""), both);
    // The file is there and says it is something else: `use` brings nothing.
    let files = [("/p/x.pl", "use Gone;\nget_x();\n"), ("/p/lib/Gone.pm", "package Other;\nsub put_x { 1 }\n1;\n")];
    assert_eq!(unknown_in(&files), ["get_x"]);
}

/// A `.pm` file in `main` that nothing loads runs in a program nobody can
/// name. A script is its own program, and a package is the same in all.
#[test]
fn a_module_in_main_that_nothing_loads_is_quiet() {
    let code = "get_x();\n1;\n";
    assert_eq!(unknown_in(&[("/p/FHEM/Dev.pm", code)]), Vec::<String>::new());
    assert_eq!(unknown_in(&[("/p/dev.pl", code)]), ["get_x"]);
    assert_eq!(unknown_in(&[("/p/FHEM/Dev.pm", code), ("/p/run.pl", "require './FHEM/Dev.pm';\n")]), ["get_x"]);
    assert_eq!(unknown_in(&[("/p/lib/P.pm", "package P;\nget_x();\n1;\n")]), ["get_x"]);
}

/// Code that runs only where a test found the sub calls no missing one.
#[test]
fn a_guarded_call_is_not_reported() {
    let none: Vec<&str> = vec![];
    for (code, left) in [
        ("if (defined &get_x) { get_x() }", &none),
        ("get_x() if defined &get_x;", &none),
        ("defined(&get_x) && get_x();", &none),
        ("exists &get_x and get_x();", &none),
        ("my $v = defined &get_x ? get_x() : 0;", &none),
        ("if (defined &P::get_x) { get_x() }", &none),
        ("if (__PACKAGE__->can('get_x')) { get_x() }", &none),
        ("my $has = defined &get_x;", &none),
        ("return unless defined &get_x; get_x();", &none),
        ("if (!defined &get_x) { return } get_x();", &none),
        ("defined &get_x or die; get_x();", &none),
        // Not where the test failed, went unasked or was about another.
        ("if (defined &get_x) { 1 } else { get_x() }", &vec!["get_x"]),
        ("get_x() unless defined &get_x;", &vec!["get_x"]),
        ("if (defined &get_x) { 1 } get_x();", &vec!["get_x"]),
        ("warn 'no' unless defined &get_x; get_x();", &vec!["get_x"]),
        ("if (defined &put_x) { get_x() }", &vec!["get_x"]),
        ("if (defined &Q::get_x) { get_x() }", &vec!["get_x"]),
    ] {
        assert_eq!(&unknown(&format!("package P;\nsub go {{ {code} }}\n1;\n")), left, "{code}");
    }
}

#[test]
fn a_method_a_test_found_is_not_reported() {
    let none: Vec<&str> = vec![];
    for (code, left) in [
        ("$self->get_x if $self->can('get_x');", &none),
        ("return unless $self->can('get_x'); $self->get_x;", &none),
        ("P->get_x if P->can('get_x');", &none),
        ("$self->get_x if __PACKAGE__->can('get_x');", &none),
        ("$self->me->get_x if $self->me->can('get_x');", &none),
        ("$self->get_x if $self->me->can('get_x');", &vec!["get_x"]),
        ("$self->get_x unless $self->can('get_x');", &vec!["get_x"]),
        ("$self->get_x if $other->can('get_x');", &vec!["get_x"]),
        ("$self->get_x if $self->can($name);", &vec!["get_x"]),
    ] {
        let source = format!("package P;\nsub new {{ bless {{}}, shift }}\nsub me {{ P->new }}\nsub go {{ my ($self, $other, $name) = @_; {code} }}\n1;\n");
        assert_eq!(&unknown(&source), left, "{code}");
    }
}
