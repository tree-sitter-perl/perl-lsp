//! What the editor offers on an expression used where it stands: the same
//! methods, keys and signature as on a variable holding it.

use super::*;

const LIB: &str = "package Lib;
use Exporter 'import';
our @EXPORT_OK = qw(mk conf);
sub mk { return Far->new }
sub conf { return { host => 'h', port => 1 } }
1;
";

const HERE: &str = "use Lib qw(mk conf);
package Far;
sub new { return bless {}, shift }
sub go { my ($self, $speed, $where) = @_; return $self }
sub set { my ($self, %args) = @_; return $args{size} + $args{colour} }
package main;
use Lib qw(mk conf);
sub near { my ($x) = @_; return $x }
my $far = Far->new;
my %h = (host => 1);
";

/// The document as served, the cursor at `^`.
fn served(line: &str) -> (Tree, String, FileAnalysis, Position, ModuleIndex) {
    let text = format!("{HERE}{line}\n");
    let at = text.find('^').expect("a cursor");
    let text = text.replacen('^', "", 1);
    let before = &text[..at];
    let pos = Position {
        line: before.matches('\n').count() as u32,
        character: (at - before.rfind('\n').map_or(0, |i| i + 1)) as u32,
    };
    let idx = ModuleIndex::new_for_test();
    let lib = crate::build::builder::create_parser().parse(LIB, None).unwrap();
    idx.register_workspace_module(std::path::PathBuf::from("/fake/Lib.pm"), std::sync::Arc::new(crate::build::builder::build(&lib, LIB.as_bytes())));
    let tree = crate::build::builder::create_parser().parse(&text, None).unwrap();
    let mut analysis = crate::build::builder::build(&tree, text.as_bytes());
    analysis.enrich_imported_types_with_keys(Some(&idx));
    (tree, text, analysis, pos, idx)
}

/// Which of `among` completion offers at `^`.
fn offered(line: &str, among: &[&str]) -> Vec<String> {
    let (tree, text, analysis, pos, idx) = served(line);
    let mut labels: Vec<String> = completion_items_for_test(&analysis, &tree, &text, pos, &idx, None)
        .into_iter()
        .map(|i| i.label)
        .filter(|l| among.contains(&l.as_str()))
        .collect();
    labels.sort();
    labels
}

fn signature(line: &str) -> Option<String> {
    let (tree, text, analysis, pos, idx) = served(line);
    signature_help_for_test(&analysis, &tree, &text, pos, &idx).map(|s| s.signatures[0].label.clone())
}

#[test]
fn an_expression_offers_the_methods_of_its_value() {
    for receiver in ["near($far)", "(near($far))", "Far->new->go", "'Far'->new", "mk()", "mk", "($far || Far->new)", "$far->$m"] {
        let line = format!("my $m = 'go';\n{receiver}->^");
        assert_eq!(offered(&line, &["go", "set"]), ["go", "set"], "{receiver}");
    }
}

#[test]
fn an_expression_offers_the_keys_of_its_value() {
    for hash in ["conf()", "(conf())", "near(conf())", "($far ? conf() : conf())", "{ host => 1, port => 2 }"] {
        for open in ["->{^", "->{^};"] {
            assert_eq!(offered(&format!("{hash}{open}"), &["host", "port"]), ["host", "port"], "{hash}{open}");
        }
    }
    assert_eq!(offered("my $r = \\%h;\n$r->{^", &["host", "port"]), ["host"]);
}

#[test]
fn a_call_on_an_expression_shows_its_signature() {
    for receiver in ["near($far)", "Far->new->go", "mk()", "mk", "$far->$m"] {
        let line = format!("my $m = 'go';\n{receiver}->go(^);");
        assert_eq!(signature(&line).as_deref(), Some("go($speed, $where)"), "{receiver}");
    }
}

#[test]
fn a_call_on_an_expression_offers_the_keys_its_method_reads() {
    for receiver in ["near($far)", "Far->new->go", "mk()"] {
        assert_eq!(offered(&format!("{receiver}->set(^);"), &["colour =>", "size =>"]), ["colour =>", "size =>"], "{receiver}");
    }
}

/// A word before an arrow is the sub its package has under that name, its
/// own or one a `use` brings with no list, and else the class it spells. A
/// module nobody loads exports `stray`, which is no answer; a sub that
/// returns such a call was found, and may return anything.
#[test]
fn a_word_before_an_arrow_is_a_sub_its_package_has_or_a_class() {
    let idx = ModuleIndex::new_for_test();
    let build = |source: &str| {
        let tree = crate::build::builder::create_parser().parse(source, None).unwrap();
        crate::build::builder::build(&tree, source.as_bytes())
    };
    for (path, source) in [
        ("/words/Far.pm", "package Far;\nsub new { return bless {}, shift }\nsub go { return 3 }\n1;\n"),
        ("/words/Lib.pm", "package Lib;\nuse Exporter 'import';\nour @EXPORT = qw(mk);\nsub mk { return Far->new }\n1;\n"),
        ("/words/Foo.pm", "package Foo;\nuse Lib;\nsub own { return Far->new }\n1;\n"),
        ("/words/Word.pm", "package Word;\nuse Exporter 'import';\nour @EXPORT = qw(Word);\nsub Word { return Far->new }\n1;\n"),
        ("/words/Via.pm", "package Via;\nuse Lib;\nsub via { return mk->new }\nsub none { return stray->go }\n1;\n"),
        ("/words/Stray.pm", "package Stray;\nuse Exporter 'import';\nour @EXPORT = qw(stray);\nsub stray { return Far->new }\n1;\n"),
        ("/words/other.pl", "sub theirs { return Far->new }\n"),
    ] {
        idx.register_workspace_module(std::path::PathBuf::from(path), std::sync::Arc::new(build(source)));
    }
    for (word, class) in [
        ("mk", Some("Far")),
        ("Foo::mk", Some("Far")),
        ("Foo::own", Some("Far")),
        ("Word", Some("Far")),
        ("Via::via", Some("Far")),
        ("Far", Some("Far")),
        ("stray", None),
        ("Foo::stray", None),
        ("theirs", None),
        ("Via::none", None),
    ] {
        let source = format!("use Lib;\nuse Word;\nmy $got = {word}->go;\n$got;\n");
        let analysis = build(&source);
        let got = analysis.variable_type_whole("$got", crate::model::witnesses::ReadPoint::position(tree_sitter::Point { row: 3, column: 0 }), Some(&idx));
        let returned = match word {
            "Via::none" => Some(InferredType::Unknown),
            _ => class.map(|_| InferredType::Numeric),
        };
        assert_eq!(got, returned, "{word}->go");
        let point = tree_sitter::Point { row: 2, column: 10 };
        let written = crate::model::file_analysis::WrittenReceiver::name(word, point);
        let classes: Vec<String> = analysis.written_receiver_classes(Some(&written), Some(&idx)).anywhere().map(str::to_string).collect();
        assert_eq!(classes, [class.unwrap_or(word)], "{word}->");
    }
}
