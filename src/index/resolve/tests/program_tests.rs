//! `main` is one package per program: what a script and the files it loads
//! share, and what two scripts that never load each other do not.

use super::*;
use crate::index::module_index::ModuleIndex;
use crate::lsp::symbols::collect_diagnostics;
use crate::util::canonical_path::CanonicalPath;
use tower_lsp::lsp_types::NumberOrString;

struct Project {
    index: ModuleIndex,
    files: Vec<(CanonicalPath, &'static str)>,
}

impl Project {
    fn of(files: &[(&str, &'static str)]) -> Project {
        let index = ModuleIndex::new_for_test();
        for (path, source) in files {
            index.insert_workspace_for_test(PathBuf::from(path), Self::parsed(path, source));
        }
        Project { index, files: files.iter().map(|(p, s)| (CanonicalPath::resolve(p), *s)).collect() }
    }

    fn parsed(path: &str, source: &str) -> FileAnalysis {
        let mut analysis = parse(source);
        analysis.set_origin(Some(std::path::Path::new(path)));
        analysis
    }

    fn source(&self, path: &str) -> &'static str {
        let path = CanonicalPath::resolve(path);
        self.files.iter().find(|(p, _)| *p == path).unwrap().1
    }

    /// The projections at the first `token` in `path`.
    fn at<T>(&self, path: &str, token: &str, read: impl Fn(&CandidateSet<'_>) -> T) -> T {
        self.at_point(path, token, |set, _| read(&set))
    }

    /// `at`, with the point asked at.
    fn at_point<T>(&self, path: &str, token: &str, read: impl Fn(CandidateSet<'_>, tree_sitter::Point) -> T) -> T {
        let source = self.source(path);
        let byte = source.find(token).unwrap();
        let row = source[..byte].matches('\n').count();
        let column = byte - source[..byte].rfind('\n').map_or(0, |n| n + 1);
        let analysis = Self::parsed(path, source);
        let store = OpenDocs::new();
        let key = FileKey::Path(CanonicalPath::resolve(path));
        let point = tree_sitter::Point { row, column };
        read(resolve(&store, &analysis, key, point, Some(&self.index), OverrideScope::Hierarchy).with_source(source), point)
    }

    fn files_of(sites: Vec<RefLocation>) -> Vec<String> {
        let mut files: Vec<String> =
            sites.iter().map(|s| s.key.canonical_path().unwrap().file_name().unwrap().to_str().unwrap().to_string()).collect();
        files.dedup();
        files
    }

    fn references(&self, path: &str, token: &str) -> Vec<String> {
        Self::files_of(self.at(path, token, |set| set.references()))
    }

    fn renamed(&self, path: &str, token: &str) -> Vec<String> {
        Self::files_of(self.at(path, token, |set| {
            set.rename_edits("fresh").unwrap().into_iter().map(|(site, _)| site).collect()
        }))
    }

    /// The functions `path` calls that nothing it can see declares.
    fn unknown(&self, path: &str) -> Vec<String> {
        self.flagged(path, "unresolved-function")
    }

    /// The names `path`'s `code` diagnostics quote.
    fn flagged(&self, path: &str, code: &str) -> Vec<String> {
        let analysis = Self::parsed(path, self.source(path));
        collect_diagnostics(&analysis, &self.index, Default::default())
            .into_iter()
            .filter(|d| matches!(&d.code, Some(NumberOrString::String(c)) if c == code))
            .map(|d| d.message.split('\'').nth(1).unwrap().to_string())
            .collect()
    }
}

/// Two programs with a `helper` each; the second is run in two files.
fn two_scripts() -> Project {
    Project::of(&[
        ("/two/bin/report.pl", "our $verbose = 1;\nsub helper { $main::verbose }\nhelper();\n"),
        ("/two/cron/clean.pl", "require './steps.pl';\nour $verbose = 0;\nhelper();\nsweep();\n"),
        ("/two/cron/steps.pl", "sub helper { $main::verbose }\nsub sweep { helper() }\n1;\n"),
    ])
}

#[test]
fn a_name_in_main_is_never_renamed_in_another_program() {
    let p = two_scripts();
    assert_eq!(p.renamed("/two/bin/report.pl", "helper"), ["report.pl"]);
    assert_eq!(p.renamed("/two/bin/report.pl", "$verbose"), ["report.pl"]);
    assert_eq!(p.renamed("/two/cron/clean.pl", "helper"), ["clean.pl", "steps.pl"]);
    assert_eq!(p.renamed("/two/cron/clean.pl", "$verbose"), ["clean.pl", "steps.pl"]);
    assert_eq!(p.references("/two/cron/steps.pl", "helper"), ["clean.pl", "steps.pl"]);
}

#[test]
fn a_function_of_main_is_known_across_the_files_of_its_program_only() {
    let p = Project::of(&[
        ("/fn/run.pl", "do \"$dir/parts/$part.pm\";\nstart();\nabsent();\n"),
        ("/fn/parts/a.pm", "package main;\nsub start { finish() }\n1;\n"),
        ("/fn/parts/b.pm", "sub finish { 1 }\n1;\n"),
        ("/fn/other.pl", "start();\n"),
    ]);
    assert_eq!(p.unknown("/fn/run.pl"), ["absent"]);
    // Two parts of one program, neither of which loads the other.
    assert_eq!(p.unknown("/fn/parts/a.pm"), [""; 0]);
    assert_eq!(p.unknown("/fn/other.pl"), ["start"]);

    let landed = p.at("/fn/parts/a.pm", "finish", |set| set.definitions());
    assert_eq!(Project::files_of(landed), ["b.pm"]);
    assert!(p.at("/fn/other.pl", "start", |set| set.definitions()).is_empty());
}

/// `use vars` declares for the package in every file of it; `our` for its own
/// block alone.
#[test]
fn use_vars_declares_a_variable_for_the_whole_program() {
    let p = Project::of(&[
        ("/uv/run.pl", "use v5.12;\nuse vars qw(%modules $quiet);\nour $mine = 1;\ndo './part.pm';\n"),
        ("/uv/part.pm", "package main;\nuse v5.12;\n$modules{part} = 1;\nprint $mine;\npackage Part;\nprint $quiet;\n"),
        ("/uv/other.pl", "use v5.12;\nprint $modules{part};\n"),
    ]);
    assert_eq!(p.flagged("/uv/part.pm", "missing-declaration"), ["$mine", "$quiet"]);
    assert_eq!(p.flagged("/uv/other.pl", "missing-declaration"), ["%modules"]);
    assert_eq!(Project::files_of(p.at("/uv/part.pm", "$modules", |set| set.definitions())), ["run.pl"]);
    assert_eq!(p.renamed("/uv/part.pm", "$modules"), ["part.pm", "run.pl"]);
}

#[test]
fn a_library_two_programs_load_is_renamed_in_both() {
    let p = Project::of(&[
        ("/lib2/a.pl", "require './web.pl';\nheader();\nlocal_a();\nsub local_a { 1 }\n"),
        ("/lib2/b.pl", "require './web.pl';\nheader();\nlocal_a();\n"),
        ("/lib2/web.pl", "sub header { 1 }\n1;\n"),
        ("/lib2/c.pl", "sub header { 2 }\nheader();\n"),
    ]);
    // From one caller: leaving the other out would break it.
    assert_eq!(p.renamed("/lib2/a.pl", "header"), ["a.pl", "b.pl", "web.pl"]);
    // What a script declares for itself stays its own.
    assert_eq!(p.renamed("/lib2/a.pl", "local_a"), ["a.pl"]);
    assert_eq!(p.unknown("/lib2/b.pl"), ["local_a"]);
}

/// With nothing to say what runs together, a file is alone.
#[test]
fn every_spelling_of_a_main_variable_renames_in_its_file() {
    let src = "our $gv = 1;\nprint $gv;\nsub f { return $gv + 1 }\nprint $main::gv;\nprint $::gv;\n";
    let analysis = parse(src);
    let store = OpenDocs::new();
    let set = resolve(&store, &analysis, FileKey::Path(CanonicalPath::fixture("/gv/a.pl")), tree_sitter::Point { row: 0, column: 5 }, None, OverrideScope::Hierarchy);
    let mut rows: Vec<usize> = set.highlights().iter().map(|h| h.span.start.row).collect();
    rows.sort_unstable();
    assert_eq!(rows, [0, 1, 2, 3, 4]);
}

#[test]
fn a_named_package_is_one_package_in_every_program() {
    let p = Project::of(&[
        ("/named/a.pl", "package Shop;\nsub price { 1 }\npackage main;\nShop::price();\n"),
        ("/named/b.pl", "Shop::price();\n"),
    ]);
    assert_eq!(p.renamed("/named/a.pl", "price"), ["a.pl", "b.pl"]);
}

/// `use` fills the package it is written in, so what one file of a program
/// imports is there for the rest of it.
#[test]
fn an_import_reaches_every_file_of_its_package() {
    let p = Project::of(&[
        ("/imp/lib/Tools.pm", "package Tools;\nuse Exporter 'import';\nour @EXPORT = qw(shine $polish);\nour @EXPORT_OK = qw(grind);\nour $polish = 1;\nsub shine { 1 }\nsub grind { 1 }\n1;\n"),
        ("/imp/run.pl", "use lib 'lib';\nuse Tools;\nrequire './part.pl';\n"),
        ("/imp/part.pl", "use v5.12;\nshine();\nsand();\nprint $polish, $rough;\n1;\n"),
        ("/imp/other.pl", "shine();\n"),
        ("/imp/lib/Shop.pm", "package Shop;\nuse Tools qw(grind);\nrequire Shop::Part;\n1;\n"),
        ("/imp/lib/Shop/Part.pm", "package Shop;\nsub open_up { grind() }\n1;\n"),
    ]);
    assert_eq!(p.unknown("/imp/part.pl"), ["sand"]);
    assert_eq!(p.flagged("/imp/part.pl", "missing-declaration"), ["$rough"]);
    assert_eq!(p.unknown("/imp/other.pl"), ["shine"]);
    assert_eq!(p.unknown("/imp/lib/Shop/Part.pm"), [""; 0]);
    let goes_to = |path, token| Project::files_of(p.at(path, token, |set| set.definitions()));
    assert_eq!(goes_to("/imp/part.pl", "shine"), ["Tools.pm"]);
    assert_eq!(goes_to("/imp/lib/Shop/Part.pm", "grind"), ["Tools.pm"]);
}

/// A file that names no package is read in the package that loads it.
#[test]
fn a_file_with_no_package_is_in_the_package_that_loads_it() {
    let p = Project::of(&[
        ("/join/Core.pm", "package Core;\ndo './lib.pl';\nsub inner { shared_helper() }\n1;\n"),
        ("/join/lib.pl", "sub shared_helper { inner() }\n1;\n"),
        ("/join/user.pl", "use Core;\nCore::shared_helper();\n"),
        ("/join/other.pl", "shared_helper();\n"),
    ]);
    assert_eq!(p.unknown("/join/Core.pm"), [""; 0]);
    assert_eq!(p.unknown("/join/lib.pl"), [""; 0]);
    // It is not in `main`, nor in reach of a file that never loads it.
    assert_eq!(p.unknown("/join/other.pl"), ["shared_helper"]);
    assert_eq!(Project::files_of(p.at("/join/Core.pm", "shared_helper", |set| set.definitions())), ["lib.pl"]);
    assert_eq!(Project::files_of(p.at("/join/user.pl", "shared_helper", |set| set.definitions())), ["lib.pl"]);
    assert_eq!(p.renamed("/join/lib.pl", "shared_helper"), ["Core.pm", "lib.pl", "user.pl"]);
}

/// A name a package has by import is the one its declarer declares, however
/// many packages hand it on.
#[test]
fn a_name_handed_on_is_answered_by_its_declarer() {
    let p = Project::of(&[
        ("/hand/Files.pm", "package Files;\nuse Exporter 'import';\nour @EXPORT_OK = qw(read_file);\nsub read_file { 1 }\n1;\n"),
        ("/hand/Core.pm", "package Core;\nuse Exporter 'import';\nuse Files qw(read_file);\nour @EXPORT = qw(read_file);\n1;\n"),
        ("/hand/run.pl", "use Core;\nread_file();\n"),
        ("/hand/spelled.pl", "use Core;\nCore::read_file();\n"),
    ]);
    for caller in ["/hand/run.pl", "/hand/spelled.pl"] {
        assert_eq!(p.unknown(caller), [""; 0]);
        assert_eq!(Project::files_of(p.at(caller, "read_file", |set| set.definitions())), ["Files.pm"], "{caller}");
    }
    assert_eq!(p.renamed("/hand/Files.pm", "read_file"), ["Core.pm", "Files.pm", "run.pl", "spelled.pl"]);
    let edited: Vec<(String, usize)> = p.at("/hand/Files.pm", "read_file", |set| {
        let edits = set.rename_edits("fresh").unwrap();
        edits.iter().map(|(site, _)| (Project::files_of(vec![site.clone()]).remove(0), site.span.start.row)).collect()
    });
    let expected = [("Core.pm", 2), ("Core.pm", 3), ("Files.pm", 2), ("Files.pm", 3), ("run.pl", 1), ("spelled.pl", 1)];
    assert_eq!(edited, expected.map(|(file, row)| (file.to_string(), row)));
}

/// Packages that import from each other end the walk.
#[test]
fn packages_that_hand_each_other_a_name_answer_nothing() {
    let p = Project::of(&[
        ("/ring/A.pm", "package A;\nuse Exporter 'import';\nuse B qw(lost);\nour @EXPORT_OK = qw(lost);\n1;\n"),
        ("/ring/B.pm", "package B;\nuse Exporter 'import';\nuse A qw(lost);\nour @EXPORT_OK = qw(lost);\n1;\n"),
        ("/ring/run.pl", "use A qw(lost);\nlost();\n"),
    ]);
    let landed = Project::files_of(p.at("/ring/run.pl", "lost();", |set| set.definitions()));
    assert!(!landed.contains(&"B.pm".to_string()), "{landed:?}");
}

/// Which of the files that match a run-time path a program loads is not
/// known, so a call may run the sub of any of them.
mod several_files_may_declare_it {
    use super::*;

    const APP: (&str, &str) = ("/p/app.pl", "do \"./$ENV{OS}-lib.pl\";\nmy $jobs = list_jobs(1);\n");
    const BSD: (&str, &str) = ("/p/bsd-lib.pl", "sub only_bsd { 1 }\nsub list_jobs { my ($user) = @_; return [1] }\n1;\n");
    const LINUX: (&str, &str) = ("/p/linux-lib.pl", "sub list_jobs { my ($queue, $all) = @_; return 'none' }\n1;\n");

    fn lands(project: &Project, path: &str, token: &str) -> Vec<(String, usize)> {
        let sites = project.at(path, token, |set| set.definitions());
        sites.iter().map(|s| (Project::files_of(vec![s.clone()]).remove(0), s.span.start.row)).collect()
    }

    fn at(file: &str, row: usize) -> (String, usize) {
        (file.to_string(), row)
    }

    #[test]
    fn a_call_lands_in_each_of_them() {
        let project = Project::of(&[APP, LINUX, BSD]);
        assert_eq!(lands(&project, "/p/app.pl", "list_jobs"), [at("bsd-lib.pl", 1), at("linux-lib.pl", 0)]);
    }

    #[test]
    fn a_method_and_a_full_name_land_in_each_that_opens_the_package() {
        let project = Project::of(&[
            ("/p/app.pl", "do \"./$ENV{OS}-lib.pl\";\nJobs->list;\nJobs::list();\n"),
            ("/p/bsd-lib.pl", "package Jobs;\nsub list { 1 }\n1;\n"),
            ("/p/linux-lib.pl", "package Jobs;\n\nsub list { 2 }\n1;\n"),
        ]);
        let both = [at("bsd-lib.pl", 1), at("linux-lib.pl", 2)];
        assert_eq!(lands(&project, "/p/app.pl", "list;"), both);
        assert_eq!(lands(&project, "/p/app.pl", "list()"), both);
    }

    /// The file's own sub comes first: a hooks file may replace it.
    #[test]
    fn a_default_lands_with_the_sub_that_may_replace_it() {
        let project = Project::of(&[
            ("/p/app.pl", "sub limits { 1 }\ndo \"./$ENV{SITE}-hooks.pl\";\nlimits(2);\n"),
            ("/p/acme-hooks.pl", "sub limits { 2 }\n1;\n"),
        ]);
        assert_eq!(lands(&project, "/p/app.pl", "limits(2)"), [at("app.pl", 0), at("acme-hooks.pl", 0)]);
    }

    /// A module's own file is the one a load finds; a script that opens the
    /// package to stand in for a sub is not offered.
    #[test]
    fn a_module_s_own_file_answers_alone() {
        let project = Project::of(&[
            ("/p/app.pl", "use lib 'lib';\nuse Jobs;\nJobs::list();\n"),
            ("/p/lib/Jobs.pm", "package Jobs;\nsub list { 1 }\n1;\n"),
            ("/p/t/jobs.t", "package Jobs;\nsub list { 2 }\n"),
        ]);
        assert_eq!(lands(&project, "/p/app.pl", "list()"), [at("Jobs.pm", 1)]);
    }

    /// A script this one never runs with declares nothing for it.
    #[test]
    fn another_program_s_sub_is_not_offered() {
        let project = Project::of(&[APP, BSD, ("/p/other.pl", "sub list_jobs { 3 }\n")]);
        assert_eq!(lands(&project, "/p/app.pl", "list_jobs"), [at("bsd-lib.pl", 1)]);
    }

    #[test]
    fn a_lexical_sub_answers_alone() {
        let project = Project::of(&[("/p/app.pl", "do \"./$ENV{OS}-lib.pl\";\nmy sub list_jobs { 1 }\nlist_jobs(1);\n"), BSD]);
        assert_eq!(lands(&project, "/p/app.pl", "list_jobs(1)"), [at("app.pl", 1)]);
    }

    #[test]
    fn hover_shows_each_with_its_type() {
        let project = Project::of(&[APP, LINUX, BSD]);
        let docs = ModuleIndex::new_for_test();
        let hover = project.at_point("/p/app.pl", "list_jobs", |set, _| crate::lsp::symbols::perl_hover_markdown(&set, &docs, None));
        assert_eq!(
            hover.unwrap(),
            "```perl\nsub list_jobs($user) → Sequence<Numeric>\n```\n\n*from `main`*\n\n— `bsd-lib.pl`\n\n---\n\n\
             ```perl\nsub list_jobs($queue, $all) → 'none'\n```\n\n— `linux-lib.pl`"
        );
    }

    #[test]
    fn signature_help_shows_what_each_takes() {
        let project = Project::of(&[APP, LINUX, BSD]);
        let taken: Vec<Vec<String>> = project.at_point("/p/app.pl", "list_jobs", |set, point| {
            let signatures = set.origin_analysis().signatures_for_call("list_jobs", false, None, point, set.scoped_index());
            signatures.into_iter().map(|s| s.params.into_iter().map(|p| p.name).collect()).collect()
        });
        assert_eq!(taken, [vec!["$user"], vec!["$queue", "$all"]]);
    }
}
