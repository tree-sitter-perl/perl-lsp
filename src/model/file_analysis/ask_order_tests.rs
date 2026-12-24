//! What a file's questions answer does not depend on which was asked first:
//! asked from either end, a pass gives the same answers. Each source is one
//! way a hint (`T|…`) used to survive from one end and drop from the other.

use super::*;

fn analyze(src: &str) -> FileAnalysis {
    let mut parser = crate::build::builder::create_parser();
    let tree = parser.parse(src, None).expect("parse");
    crate::build::builder::build(&tree, src.as_bytes())
}

/// Asserts both ends agree, and hands back the analysis.
fn same_from_either_end(src: &str) -> FileAnalysis {
    let fa = analyze(src);
    let moved: Vec<String> = std::iter::zip(fa.registry_answers(false), fa.registry_answers(true))
        .filter(|(forward, reverse)| forward != reverse)
        .map(|(forward, reverse)| format!("{forward}\n  asked last first: {}", reverse[1]))
        .collect();
    assert!(moved.is_empty(), "{} answers turn on the ask order:\n{}", moved.len(), moved.join("\n"));
    fa
}

fn at(src: &str, needle: &str) -> Point {
    let byte = src.rfind(needle).expect("needle");
    let row = src[..byte].matches('\n').count();
    Point::new(row, byte - src[..byte].rfind('\n').map_or(0, |n| n + 1))
}

/// One untyped right side is one term however many of a pass's questions
/// meet it: numbered again per question, a store counted it once per number
/// and passed the arm cap.
#[test]
fn an_untyped_write_met_by_two_questions_is_one_arm() {
    same_from_either_end(r#"sub f {
    my ($source) = @_;
    my $file = {};
    $file->{exists} = -e $source ? 1 : 0;
    if ($file->{exists}) {
        $file->{basename} .= $file->{ext} if $file->{ext};
        if (!$file->{is_dir} && $file->{read}) { }
    }
}
1;
"#);
}

/// A right side nothing has typed yet counts toward no width. What it turns
/// out to be does, once the join around it is taken with the answer.
#[test]
fn an_untyped_write_counts_toward_no_width() {
    same_from_either_end(r#"package A;
sub init_options {
    my $self = shift;
    if ($self->{options}{ignore}) { }
    $self->{options}{style} //= 'X';
}
sub parse_option {
    my ($self, $opt) = @_;
    my $o = $self->{options};
    if ($opt =~ /^-s(.*)$/) {
        warn($o->{style}) if $o->{style} ne 'X';
        $o->{style} = $1;
    }
}
1;
"#);
}

/// A loop entered with a value nothing types still has an entry, so what the
/// body proves of the variable stays a hint beside it.
#[test]
fn a_loop_entered_with_an_untyped_value_keeps_what_its_body_shows() {
    let src = r#"sub f {
    my ($self, %opts) = @_;
    my $res = '';
    foreach my $name (sort $self->names()) {
        foreach my $dep (@deps) { }
        foreach my $sym (sort { $a->key() cmp $b->key() } @symbols) {
            next if not $opts{template_mode} and not $sym->concerned($self->arch());
            $res .= $sym->spec($opts{template_mode}) . "\n" if defined wantarray;
        }
    }
    return $res;
}
1;
"#;
    let fa = same_from_either_end(src);
    let read = at(src, "template_mode}) .");
    let opts = fa.inferred_type_via_bag_ctx("%opts", crate::model::witnesses::ReadPoint::position(read), None);
    let shown = opts.as_ref().map(|t| format!("{t:?}")).unwrap_or_default();
    assert!(shown.contains("template_mode"), "{shown}");
}

/// A call handed an object and one of its parts may write either. What it
/// stores in the part is the part's own fact: filed under the object, the
/// part read back as the whole object.
#[test]
fn a_call_handed_an_object_and_its_part_does_not_make_the_part_the_object() {
    let src = r#"sub f {
    my ($h) = @_;
    $h->{kind} = 'x';
    foreach my $i (1 .. 3) {
        $h->note($h, $h->{kind});
    }
    return $h->{kind};
}
1;
"#;
    let fa = same_from_either_end(src);
    let f = fa.symbols().iter().find(|s| s.name == "f").expect("f");
    let returned = fa.symbol_return_type_stated(f.id, None).expect("an answer");
    assert!(!format!("{returned:?}").contains("Hash"), "the part reads as its object: {returned:?}");
}

/// `n` subs that each write and read one file variable, the writes of the
/// kinds in `kinds` in turn, and with `closures` one made after every tenth.
fn subs_sharing_a_variable(n: usize, kinds: &[&str], closures: bool) -> String {
    let mut src = "my $x = 0;\nmy @made;\n".to_string();
    for i in 0..n {
        src += &format!("sub f{i} {{ $x = {}; return $x; }}\n", kinds[i % kinds.len()]);
        if closures && i % 10 == 9 {
            src += &format!("push @made, sub {{ $x = {}; return $x; }};\n", kinds[i % kinds.len()]);
        }
    }
    src + "sub last_one { return $x; }\n1;\n"
}

/// Bodies that see many writes of one variable share the joins of them
/// (`body_joins`), so 37 bodies do not each hold an arm for all 37 writes. A
/// body that runs after any of them reads every value written, the one only
/// the first sub writes and the one only the last does among them.
#[test]
fn bodies_that_share_the_writes_of_a_variable_read_all_of_them() {
    use crate::model::file_analysis::format_type_shape;
    use crate::model::witnesses::{JoinRole, ReadPoint, WitnessAttachment};
    for (first, last, closures, want) in [
        ("$x + 1", "$x + 1", false, "Numeric"),
        ("Foo->new", "'a'", false, "Numeric|String|Foo"),
        ("Foo->new", "'a'", true, "Numeric|String|Foo"),
        ("undef", "Foo->new", false, "Maybe<Numeric|Foo>"),
        // A list that holds the variable holds whatever it held.
        ("[$x]", "unknown()", false, "μT1. Numeric|Sequence<T1, unknown…>|…"),
    ] {
        let mut writes = ["$x + 1"; 36];
        (writes[0], writes[35]) = (first, last);
        let src = subs_sharing_a_variable(36, &writes, closures);
        let fa = analyze(&src);
        let read = fa.inferred_type_via_bag_ctx("$x", ReadPoint::position(at(&src, "$x; }\n1;")), None);
        assert_eq!(read.as_ref().map(format_type_shape).as_deref(), Some(want), "{first}, {last}");
        let arms = fa.witnesses.all().iter().filter(|w| matches!(&w.attachment, WitnessAttachment::Join { role: JoinRole::Entry, .. })).count();
        assert!(arms < 37 * 16, "{arms} arms: 37 bodies that share nothing hold 38 each");
    }
}
