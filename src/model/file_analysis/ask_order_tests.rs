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

/// What `var` reads at the last `needle`, as a hover spells it.
fn shown(src: &str, var: &str, needle: &str) -> String {
    let fa = analyze(src);
    let t = fa.inferred_type_via_bag_ctx(var, crate::model::witnesses::ReadPoint::position(at(src, needle)), None);
    t.map_or("nothing".into(), |t| fa.render_type(&t))
}

/// What sub `f` returns, spelled the same way.
fn returned(src: &str, f: &str) -> String {
    let fa = analyze(src);
    fa.sub_return_type_at_arity_ctx(f, None, None).map_or("nothing".into(), |t| fa.render_type(&t))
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
    let src = r#"package A;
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
"#;
    assert_eq!(shown(src, "$o", "$o->{style} = $1"), "HashRef|{ style: Hopefully<String|…>, … }");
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
    assert_eq!(shown(src, "%opts", "template_mode}) ."), "{ template_mode, … }|…");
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
    assert_eq!(returned(src, "f"), "Hopefully<String|…>");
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

/// What `last_one` reads where `n` subs write `kinds` in turn, and how many
/// arms the bodies' entry joins hold between them.
fn read_past_all_writes(classes: &str, n: usize, kinds: &[&str], closures: bool) -> (String, usize) {
    use crate::model::witnesses::{JoinRole, ReadPoint, WitnessAttachment};
    let src = format!("{classes}{}", subs_sharing_a_variable(n, kinds, closures));
    let fa = analyze(&src);
    let read = fa.inferred_type_via_bag_ctx("$x", ReadPoint::position(at(&src, "$x;")), None).expect("a value");
    let entries = |w: &&crate::model::witnesses::Witness| matches!(&w.attachment, WitnessAttachment::Join { role: JoinRole::Entry | JoinRole::Shared, .. });
    (fa.render_type(&read), fa.witnesses.all().iter().filter(entries).count())
}

/// Bodies that see many writes of one variable share the joins of them
/// (`body_joins`), and each still reads every value: the first `0`, and what
/// each sub and closure writes. 36 bodies that each listed the 36 writes
/// would hold over 1,296 arms.
#[test]
fn a_sub_reads_every_value_that_many_subs_write() {
    assert_eq!(read_past_all_writes("", 36, &["$x + 1", "'a'"], true), ("Numeric|String".into(), 171));
    assert_eq!(read_past_all_writes("", 36, &["Foo->new", "undef"], true), ("Maybe<Numeric|Foo>".into(), 172));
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

/// The width cap counts every write once, whichever a body shares: 33 subs
/// are a run of the shared writes and one more, and a run cut to `Unknown`
/// by itself left the read naming the one more alone.
#[test]
fn more_kinds_than_the_cap_are_too_many_to_name() {
    let classes: String = ["Dog", "Cow", "Pig", "Hen", "Cat"].map(|c| format!("package {c}; sub new {{ return bless {{}}, shift }}\n")).concat();
    let kinds = ["Dog->new", "Cow->new", "Pig->new", "Hen->new", "Cat->new", "'a'"];
    assert_eq!(read_past_all_writes(&format!("{classes}package main;\n"), 33, &kinds, false).0, "unknown");
}
