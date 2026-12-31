//! A run names the files it is slow on: with the limit at nothing every file
//! is slow, so each kind of pass over a file has to be in the list.

#[path = "../src/util/nextest_only.rs"]
mod nextest_only;

use std::path::Path;
use std::process::Command;

/// The files `verb`, given `files` of the project, lists as slow in a project
/// of one script that uses one installed module, without their times and the
/// project's directory, sorted.
fn listed(name: &str, verb: &str, files: &[&str]) -> Vec<String> {
    let mut lines: Vec<String> =
        lines(name, verb, files).iter().map(|l| l.split([':', '(', ';']).next().unwrap().trim_end().to_string()).collect();
    lines.sort();
    lines
}

/// The same lines whole, as they come.
fn lines(name: &str, verb: &str, files: &[&str]) -> Vec<String> {
    let dir = std::env::temp_dir().join(format!("perl-lsp-slow-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (root, inc) = (dir.join("project"), dir.join("inc"));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&inc).unwrap();
    std::fs::write(root.join("app.pl"), "use Dep;\nsub run { return Dep->new }\n").unwrap();
    std::fs::write(inc.join("Dep.pm"), "package Dep;\nsub new { return bless {}, shift }\n1;\n").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_perl-lsp"))
        .args([verb, root.to_str().unwrap()])
        .args(files.iter().map(|f| root.join(f)))
        .env("XDG_CACHE_HOME", dir.join("cache"))
        .env("PERL5LIB", &inc)
        .env("PERL_LSP_STALL_WARN_SECONDS", "0")
        .output()
        .expect("run perl-lsp");
    let err = String::from_utf8(out.stderr).expect("utf8 stderr");
    let at = Path::new(&dir).canonicalize().unwrap().display().to_string();
    let list = err.split_once("Slow files:\n").unwrap_or_else(|| panic!("no list in {err}")).1;
    let lines = list
        .lines()
        .take_while(|l| l.starts_with("  "))
        .map(|l| {
            let (_, what) = l.trim_start().split_once("s ").expect("a time first");
            what.replace(&format!("{at}/"), "")
        })
        .collect();
    let _ = std::fs::remove_dir_all(&dir);
    lines
}

#[test]
fn check_names_the_files_it_reads_and_checks() {
    assert_eq!(listed("check", "--check", &[]), ["checking project/app.pl", "reading inc/Dep.pm", "reading project/app.pl"]);
}

#[test]
fn heatmap_names_the_files_whose_uses_it_counts() {
    assert_eq!(listed("heatmap", "--heatmap", &[]), ["counting uses in project/app.pl", "reading inc/Dep.pm", "reading project/app.pl"]);
}

#[test]
fn a_request_names_the_file_it_is_about() {
    assert_eq!(listed("outline", "--outline", &["app.pl"]), ["answering outline in project/app.pl", "reading inc/Dep.pm", "reading project/app.pl"]);
}

/// `Dep->new` calls a `Dep` of the script if there is one, so that is asked;
/// what `new` gives, no check reads.
#[test]
fn a_file_is_listed_with_the_calls_it_asked() {
    let lines = lines("calls", "--check", &[]);
    let checked = lines.iter().find(|l| l.starts_with("checking project/app.pl")).expect("the script is checked");
    assert!(checked.ends_with("; 1 call asked: Dep (main) once"), "{checked}");
}
