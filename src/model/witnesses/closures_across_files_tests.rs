//! A closure runs in the file that wrote it, whichever file calls it. Each
//! answer is the one perl gives.

use crate::index::module_index::ModuleIndex;
use crate::model::file_analysis::{CalleeAt, FileAnalysis, RefKind};
use crate::model::witnesses::ReadPoint;

fn build(src: &str) -> FileAnalysis {
    let tree = crate::build::builder::create_parser().parse(src, None).expect("parse");
    crate::build::builder::build(&tree, src.as_bytes())
}

const LIB: &str = "package Lib;
sub new { bless {}, shift }
sub apply { my ($self, $f, $v) = @_; return $f->($v) }
sub plain { my $f = shift; $f->() }
sub maker { return sub { my $v = shift; return $v } }
sub taker { return sub { my %o = @_; return $o{size} } }
1;
";

const USE: &str = "package Dog; sub new { bless {}, shift } sub bark { Cat->new }
package Cat; sub new { bless {}, shift }
package main;
use Lib;
my $kept = Dog->new;
my $made = Lib->new->apply(sub { Dog->new });
my $passed = Lib->new->apply(sub { my $x = shift; return $x->bark }, Dog->new);
my $around = Lib->new->apply(sub { $kept });
my $plain = Lib::plain(sub { Cat->new });
my $given = Lib->maker->(Dog->new);
my $take = Lib->taker;
$take->(size => 1);
";

/// The index `USE` is asked with. `USE` itself is not in it, as an open
/// document with unsaved text is not.
fn lib() -> ModuleIndex {
    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module("/fake/Lib.pm".into(), std::sync::Arc::new(build(LIB)));
    idx
}

#[test]
fn a_closure_answers_a_call_in_another_file() {
    let (idx, fa) = (lib(), build(USE));
    let end = ReadPoint::position(tree_sitter::Point::new(12, 0));
    let held = |name: &str| fa.variable_type_whole(name, end, Some(&idx)).and_then(|t| t.class_name().map(str::to_string));
    let names = ["$made", "$passed", "$around", "$plain", "$given"];
    assert_eq!(names.map(held), ["Dog", "Cat", "Dog", "Cat", "Dog"].map(|c| Some(c.to_string())));
}

/// The names a call passes are looked for in the closure it runs.
#[test]
fn a_call_of_another_files_closure_binds_to_it() {
    let (idx, fa) = (lib(), build(USE));
    let call = fa.refs().every().find(|r| r.span.start.row == 11 && matches!(r.kind, RefKind::Variable)).expect("the call");
    let Some(CalleeAt::There(at)) = fa.callee_of(call, Some(&idx)).and_then(|c| c.at) else { panic!("no closure") };
    assert_eq!((at.module.path.to_string_lossy().into_owned(), at.decl_span.start.row), ("/fake/Lib.pm".to_string(), 5));
}

/// A file that changed or went answers for no closure its old text wrote.
#[test]
fn a_file_is_found_by_the_text_it_holds_now() {
    use crate::model::file_analysis::{CrossFileLookup, Wrote};
    use crate::model::witnesses::SourceMark;
    let idx = lib();
    let holds = |src: &str| matches!(idx.file_of_source(SourceMark::of(src.as_bytes())), Some(Wrote::Held(_)));
    assert!(holds(LIB));
    idx.register_workspace_module("/fake/Lib.pm".into(), std::sync::Arc::new(build("package Lib; 1;")));
    assert_eq!((holds(LIB), holds("package Lib; 1;")), (false, true));
    idx.unregister_workspace_path(std::path::Path::new("/fake/Lib.pm"));
    assert!(!holds("package Lib; 1;"));
}
