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
/// (`body_joins`): each write is an arm once per block size, not once per
/// body, and what a body reads is what it reads where every write is an arm
/// of its own, whichever question comes first.
fn sharing_the_writes_changes_no_read(kinds: &[&str], closures: bool) {
    use crate::model::witnesses::{JoinRole, ReadPoint, WitnessAttachment};
    let read = |n: usize| {
        let src = subs_sharing_a_variable(n, kinds, closures);
        let fa = same_from_either_end(&src);
        let answer = fa.inferred_type_via_bag_ctx("$x", ReadPoint::position(at(&src, "$x;")), None);
        let arms = fa.witnesses.all().iter().filter(|w| matches!(&w.attachment, WitnessAttachment::Join { role: JoinRole::Entry | JoinRole::Shared, .. })).count();
        (answer, arms)
    };
    let (alone, _) = read(12);
    let many = 40;
    let (shared, arms) = read(many);
    assert!(alone.is_some(), "a value");
    assert_eq!(shared, alone);
    assert!(arms < many * 20, "{arms} arms for {many} subs");
}

#[test]
fn bodies_that_share_writes_of_one_kind_read_what_each_would_alone() {
    sharing_the_writes_changes_no_read(&["$x + 1"], true);
}

#[test]
fn bodies_that_share_writes_of_two_kinds_read_what_each_would_alone() {
    sharing_the_writes_changes_no_read(&["$x + 1", "'a'"], true);
}

#[test]
fn bodies_that_share_writes_of_an_object_or_undef_read_what_each_would_alone() {
    sharing_the_writes_changes_no_read(&["Foo->new", "undef"], true);
}

/// What `last_one` reads, where `n` subs write `kinds` in turn.
fn read_after_all_writes(classes: &str, n: usize, kinds: &[&str]) -> Option<crate::model::file_analysis::InferredType> {
    let src = format!("{classes}package main;\n{}", subs_sharing_a_variable(n, kinds, false));
    let at = at(&src, "sub last_one");
    let read = Point::new(at.row, at.column + "sub last_one { return ".len());
    same_from_either_end(&src).inferred_type_via_bag_ctx("$x", crate::model::witnesses::ReadPoint::position(read), None)
}

/// The width cap counts every write once, whichever a body shares: 33 subs
/// are a run of the shared writes and one more, and a run cut to `Unknown`
/// by itself left the read naming the one more alone.
#[test]
fn more_kinds_than_the_cap_are_too_many_however_many_writes_share_them() {
    let kinds = ["Dog->new", "Cow->new", "Pig->new", "Hen->new", "Cat->new", "'a'"];
    let classes = "package Dog; sub new { return bless {}, shift }\npackage Cow; sub new { return bless {}, shift }\npackage Pig; sub new { return bless {}, shift }\npackage Hen; sub new { return bless {}, shift }\npackage Cat; sub new { return bless {}, shift }\n";
    let alone = read_after_all_writes(classes, 12, &kinds);
    for n in [17, 33, 37] {
        assert_eq!(read_after_all_writes(classes, n, &kinds), alone, "{n} subs");
    }
}

/// A class takes in its children wherever they are written: five of them in
/// the shared writes and the parent beside those are one class, not too many.
#[test]
fn a_parent_takes_in_the_children_a_shared_run_of_writes_holds() {
    let kinds = ["Dog->new", "Cow->new", "Pig->new", "Hen->new", "Cat->new", "Animal->new"];
    let classes = "package Animal; sub new { return bless {}, shift }\npackage Dog; our @ISA = ('Animal');\npackage Cow; our @ISA = ('Animal');\npackage Pig; our @ISA = ('Animal');\npackage Hen; our @ISA = ('Animal');\npackage Cat; our @ISA = ('Animal');\n";
    let alone = read_after_all_writes(classes, 12, &kinds);
    assert!(format!("{alone:?}").contains("Animal"), "{alone:?}");
    for n in [17, 35] {
        assert_eq!(read_after_all_writes(classes, n, &kinds), alone, "{n} subs");
    }
}

/// No closure beside a list that holds itself: a file of those is slow to
/// solve with or without the sharing.
#[test]
fn bodies_that_share_writes_of_a_list_holding_itself_read_what_each_would_alone() {
    sharing_the_writes_changes_no_read(&["$x + 1", "[$x]", "unknown()"], false);
}
