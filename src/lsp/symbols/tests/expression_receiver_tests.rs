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
    signature_help(&analysis, &tree, &text, pos, &idx).map(|s| s.signatures[0].label.clone())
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
