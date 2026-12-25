//! Which open files are asked again after a file is saved.

use std::path::PathBuf;
use std::sync::Arc;

use super::*;
use crate::util::canonical_path::CanonicalPath;

struct Session(ModuleIndex);

impl Session {
    fn of(files: &[(&str, &str)]) -> Session {
        let session = Session(ModuleIndex::new_for_test());
        for (path, source) in files {
            session.save(path, source);
        }
        session
    }

    fn parsed(path: &str, source: &str) -> FileAnalysis {
        let mut parser = crate::index::module_resolver::create_parser();
        let mut fa = crate::build::builder::build(&parser.parse(source, None).unwrap(), source.as_bytes());
        fa.set_origin(Some(std::path::Path::new(path)));
        fa
    }

    fn save(&self, path: &str, source: &str) -> Stale {
        self.0.register_workspace_resident(PathBuf::from(path), Arc::new(Self::parsed(path, source))).dirty
    }

    fn typed(&self, path: &str, source: &str) {
        self.0.record_and_dirty(std::path::Path::new(path), &Self::parsed(path, source), SurfaceWrite::OpenDoc);
    }

    fn stale(&self, file: &str, after: &Stale) -> bool {
        self.0.is_stale(&CanonicalPath::resolve(file), after)
    }
}

const MAIN: &[(&str, &str)] = &[
    ("/s/run.pl", "require './lib.pl';\nlater();\n"),
    ("/s/lib.pl", "sub helper { 1 }\n1;\n"),
    ("/s/other.pl", "later();\n"),
];

#[test]
fn a_file_of_the_program_is_stale_and_an_unrelated_script_is_not() {
    let s = Session::of(MAIN);
    let after = s.save("/s/lib.pl", "sub helper { 1 }\nsub later { 1 }\n1;\n");
    assert!(s.stale("/s/run.pl", &after));
    assert!(!s.stale("/s/other.pl", &after));
    assert!(!s.stale("/s/lib.pl", &after), "the saved file refreshes itself");
    let body = s.save("/s/lib.pl", "sub helper { 1 }\n\nsub later { 1 }\n1;\n");
    assert!(!s.stale("/s/run.pl", &body), "nothing another file reads moved");
}

#[test]
fn a_load_that_comes_or_goes_reaches_both_ends() {
    let s = Session::of(&[("/j/Core.pm", "package Core;\nsub inner { 1 }\n1;\n"), ("/j/lib.pl", "sub shared { inner() }\n1;\n")]);
    let loads = s.save("/j/Core.pm", "package Core;\ndo './lib.pl';\nsub inner { 1 }\n1;\n");
    assert!(s.stale("/j/lib.pl", &loads));
    let unloads = s.save("/j/Core.pm", "package Core;\nsub inner { 1 }\n1;\n");
    assert!(s.stale("/j/lib.pl", &unloads), "it ran in Core until now");
}

#[test]
fn a_file_of_the_same_package_is_stale() {
    let s = Session::of(&[("/p/A.pm", "package P;\nsub a { floor(1) }\n1;\n"), ("/p/B.pm", "package P;\nuse POSIX ();\n1;\n")]);
    let after = s.save("/p/B.pm", "package P;\nuse POSIX qw(floor);\n1;\n");
    assert!(s.stale("/p/A.pm", &after), "the names of a `use` line are the package's");
}

#[test]
fn a_file_that_arrives_reaches_who_was_waiting_for_it() {
    let s = Session::of(MAIN);
    let after = s.save("/s/more.pl", "require './run.pl';\nsub later { 1 }\n");
    assert!(s.stale("/s/run.pl", &after));
}

/// The record is the buffer's while the file is open, and other files read
/// the copy on disk: the save is when they change.
#[test]
fn saving_an_open_file_reaches_its_readers() {
    let s = Session::of(MAIN);
    s.0.mark_doc_open(std::path::Path::new("/s/lib.pl"));
    let now = "sub helper { 1 }\nsub later { 1 }\n1;\n";
    s.typed("/s/lib.pl", now);
    let after = s.save("/s/lib.pl", now);
    assert!(s.stale("/s/run.pl", &after));
    assert!(s.save("/s/lib.pl", now).is_empty(), "the same text again");
}
