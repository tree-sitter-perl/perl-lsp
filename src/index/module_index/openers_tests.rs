//! What a member of a package means to a file, when several files only open
//! the package (`package Bar;` in a script) and none is the module.

use std::path::PathBuf;
use std::sync::Arc;

use super::*;
use crate::model::file_analysis::{PackVisibility, ScopedLookup};
use crate::util::canonical_path::CanonicalPath;

/// The type `asker` gives its `$x` where its text ends.
fn type_of_x(files: &[(&str, &str)], asker: &str) -> Option<String> {
    let index = ModuleIndex::new_for_test();
    let mut parser = crate::index::module_resolver::create_parser();
    for (path, source) in files {
        let mut fa = crate::build::builder::build(&parser.parse(source, None).unwrap(), source.as_bytes());
        fa.set_origin(Some(std::path::Path::new(path)));
        index.register_workspace_resident(PathBuf::from(path), Arc::new(fa));
    }
    let path = CanonicalPath::resolve(asker);
    let fa = index.core.all_files.get(&path).map(|f| Arc::clone(&f.analysis)).expect("the asker is a file");
    let scope = ScopedLookup::for_origin(&index, &fa, Some(&path), PackVisibility::Host);
    let end = fa.scopes[0].span.end;
    fa.inferred_type_via_bag_ctx("$x", crate::model::witnesses::ReadPoint::position(end), Some(&scope)).map(|t| crate::model::file_analysis::format_inferred_type(&t))
}

const DIES: (&str, &str) = ("/w/a.pl", "package Bar;\nsub new { die 'no' }\nsub size { 5 }\n");
const MAKES: (&str, &str) = ("/w/b.pl", "package Bar;\nsub new { return bless {}, shift }\nsub size { 'big' }\n");

#[test]
fn a_file_that_runs_with_no_opener_reads_what_any_of_them_says() {
    let new = ("/w/c.pl", "my $x = Bar->new;\n");
    assert_eq!(type_of_x(&[DIES, MAKES, new], "/w/c.pl").as_deref(), Some("Bar"));
    let size = ("/w/c.pl", "my $x = Bar->size;\n");
    assert_eq!(type_of_x(&[DIES, MAKES, size], "/w/c.pl").as_deref(), Some("Numeric|String"));
}

#[test]
fn a_file_that_runs_with_one_opener_reads_that_one() {
    let with = |load: &str| format!("require './{load}';\nmy $x = Bar->size;\n");
    let (a, b) = (with("a.pl"), with("b.pl"));
    assert_eq!(type_of_x(&[DIES, MAKES, ("/w/c.pl", &a)], "/w/c.pl").as_deref(), Some("Numeric"));
    assert_eq!(type_of_x(&[DIES, MAKES, ("/w/c.pl", &b)], "/w/c.pl").as_deref(), Some("String"));
}

#[test]
fn an_opener_that_runs_with_the_asker_and_lacks_the_member_leaves_it_to_the_others() {
    let near = ("/w/near.pl", "package Bar;\nsub other { 1 }\n");
    let asker = ("/w/c.pl", "require './near.pl';\nmy $x = Bar->size;\n");
    assert_eq!(type_of_x(&[DIES, near, asker], "/w/c.pl").as_deref(), Some("Numeric"));
}

#[test]
fn an_opener_whose_body_nothing_types_may_return_anything() {
    let untyped = ("/w/u.pl", "package Bar;\nsub size { return elsewhere() }\n");
    let asker = ("/w/c.pl", "my $x = Bar->size;\n");
    assert_eq!(type_of_x(&[DIES, untyped, asker], "/w/c.pl").as_deref(), Some("Numeric|…"));
}

#[test]
fn the_module_itself_hides_its_openers() {
    let module = ("/w/lib/Bar.pm", "package Bar;\nsub size { {} }\n1;\n");
    let asker = ("/w/c.pl", "my $x = Bar->size;\n");
    // `a.pl` sorts before `lib/Bar.pm`.
    assert_eq!(type_of_x(&[DIES, MAKES, module, asker], "/w/c.pl").as_deref(), Some("HashRef"));
}

/// Two apps each add a helper of one name; which app runs a controller is
/// not known.
#[test]
fn a_helper_two_apps_add_may_be_either_one_s() {
    let app = |name: &str, body: &str| {
        format!("package {name};\nuse Mojo::Base 'Mojolicious';\nsub startup {{ my $app = shift; $app->helper(pick => sub {{ {body} }}); }}\n1;\n")
    };
    let (one, two) = (app("One", "die 'no'"), app("Two", "return 5"));
    let asker = ("/w/lib/C.pm", "package C;\nuse Mojo::Base 'Mojolicious::Controller';\nmy $c = C->new;\nmy $x = $c->pick;\n");
    assert_eq!(type_of_x(&[("/w/lib/One.pm", &one), ("/w/lib/Two.pm", &two), asker], "/w/lib/C.pm").as_deref(), Some("Numeric"));
}
