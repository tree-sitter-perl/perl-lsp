//! What a file's questions answer does not depend on which was asked first:
//! asked from either end, a pass gives the same answers. Each source is one
//! way a hint (`T|…`) used to survive from one end and drop from the other.

use super::*;
use serde_json::json;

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

/// Asserts what the question `asked` answers in a pass over the file's
/// questions, asked first to last and last to first.
fn answers_from_either_end(src: &str, asked: serde_json::Value, answer: serde_json::Value) {
    let fa = analyze(src);
    for reverse in [false, true] {
        let answers = fa.registry_answers(reverse);
        let read = answers.iter().find(|a| a[0] == asked).unwrap_or_else(|| panic!("{asked} is asked"));
        assert_eq!(read[1], answer, "{asked}, asked last first: {reverse}");
    }
}

/// `answers_from_either_end` of the expression spelled `text` (its last one).
fn reads_from_either_end(src: &str, text: &str, answer: Option<InferredType>) {
    let start = at(src, text);
    let end = Point::new(start.row, start.column + text.len());
    let asked = json!(crate::model::witnesses::WitnessAttachment::Expr(Span { start, end }));
    answers_from_either_end(src, asked, answer.map_or(json!(null), |t| json!({ "type": t })));
}

/// The value of the file's first variable, all its writes joined.
fn first_variable() -> serde_json::Value {
    json!({ "Place": { "path": [], "root": { "Lexical": 0 } } })
}

/// How the sub `name` of `package` ends, or what it returns (`aspect`).
fn of_sub(package: &str, name: &str, aspect: &str) -> serde_json::Value {
    json!({ "Member": { "aspect": aspect, "name": name, "owner": package, "space": 0 } })
}

fn an(class: &str) -> InferredType {
    InferredType::ClassName(class.into())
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

/// A recursion goes by the name of the variable it is the value of, and
/// keeps it where the answer holds a copy of that value. From Net::Ping.
#[test]
fn a_recursion_keeps_its_name_in_a_copy() {
    same_from_either_end(r#"sub new {
    my ($this) = @_;
    my $class = ref($this) || $this;
    bless($self, $class);
    my $host = $self->{'host'};
    my $ip = $self->_resolv($host) or carp("could not resolve host $host");
    $self->{host} = $ip;
}
sub _resolv {
    my ($self, $name) = @_;
    if ($name =~ /^\[.*\]:\d{1,5}$/) {
        $h{host} = $name
    }
    return \%h;
}
1;
"#);
}

/// A reference to a list that may hold more is one to a list, whether the
/// list was typed before the reference or is still being solved. From
/// ExtUtils::MM_VMS.
#[test]
fn a_reference_to_an_open_list_reads_one_way() {
    same_from_either_end(r#"sub init {
    my($self) = @_;
    for my $macro (qw/ C O_FILES H /) {
        next unless defined $self->{$macro};
        for my $val (@{$self->{$macro}}) {
            push(@tmp,$self->fixpath($val,0));
        }
        $self->{$macro} = \@tmp;
    }
}
1;
"#);
}

/// Whether a sub comes back is worked out while the subs on the path are
/// assumed never to. An answer built on that assumption is no answer once
/// they have closed. From IO::Socket::IP.
#[test]
fn an_answer_built_on_a_sub_never_ending_is_not_kept() {
    same_from_either_end(r#"package IO::Socket::IP;
sub configure
{
   bless $self, "IO::Socket::IP";
   $self->configure( { %$arg, Family => Socket::AF_INET() } );
}
package # hide from indexer
   IO::Socket::IP::_ForINET6;
use base qw( IO::Socket::IP );
sub configure
{
   $self->configure( { %$arg, Family => Socket::AF_INET6() } );
}
1;
"#);
}

/// A variable whose write says nothing holds anything: an answer remembered
/// while that was being worked out reads the same. Read as no value, `$g`
/// was `undef` for one order. From English.
#[test]
fn a_write_nothing_types_is_not_a_missing_one() {
    let src = "my $g;\nsub i { $g ||= f(); }\n1;\n";
    let fa = same_from_either_end(src);
    let g = fa.inferred_type_via_bag_ctx("$g", crate::model::witnesses::ReadPoint::position(at(src, "$g ||=")), None);
    assert!(!matches!(g, Some(InferredType::Undef)), "{g:?}");
}

/// A call that answers nothing hands on nothing: the variable it is written
/// to reads no better for being remembered while the call was worked out.
/// From Test::Builder.
#[test]
fn a_call_that_answers_nothing_types_no_variable() {
    same_from_either_end(r#"sub parent {
    my $self = shift;
    my $ctx = $self->ctx;
    my $chub = $self->{Hub} || $ctx->hub;
    my $meta = $chub->meta(__PACKAGE__, {});
    my $parent = $meta->{parent};
    return bless {
        Stack => $self->{Stack},
        Hub => $parent,
    }, blessed($self);
}
1;
"#);
}

/// `local $h->{k} = V` runs `V` before it stores, as `$h->{k} = V` does. Read
/// as its own value, the slot was `Never` for one order. From
/// ExtUtils::CBuilder.
#[test]
fn a_localized_element_reads_what_it_held() {
    for local in ["", "local "] {
        let src = format!("package A;\nsub f {{\n    my $self = shift;\n    my $cf = $self->{{config}};\n    {local}$cf->{{f}} = $cf->{{f}};\n    my $z = $cf->{{f}};\n    return $z;\n}}\n1;\n");
        let fa = same_from_either_end(&src);
        let z = fa.inferred_type_via_bag_ctx("$z", crate::model::witnesses::ReadPoint::position(at(&src, "return")), None);
        assert!(!matches!(z, Some(InferredType::Never)), "{local}: {z:?}");
    }
    let src = "sub f { my $h = { k => 'a' }; local $h->{k} = length($h->{k}); my $z = $h->{k}; return $z }\n1;\n";
    let fa = same_from_either_end(src);
    let z = fa.inferred_type_via_bag_ctx("$z", crate::model::witnesses::ReadPoint::position(at(src, "return")), None);
    assert_eq!(z, Some(InferredType::Numeric));
}

/// `ref($i) || $i` is a class's name where `$i` is an object and `$i` itself
/// where it is a name: both arms name the child, so `SUPER::new` blesses into
/// the child and not into the package the constructor sits in.
#[test]
fn a_parent_constructor_blesses_into_the_class_either_arm_names() {
    for class in ["ref($i) || $i", "$i", "ref $i ? ref $i : $i"] {
        let src = format!(
            "package Base;\nsub new {{ my $class = shift; my $od = shift || {{}}; return bless $od, $class; }}\n\
             package Child;\nour @ISA = ('Base');\nsub new {{ my $i = shift; my $class = {class}; return $class->SUPER::new(@_); }}\n\
             sub check {{ my $class = shift; return $class->new(@_); }}\n\
             package main;\nmy $made = Child->new(1);\nmy $again = $made->new(2);\nmy $checked = Child->check(3);\n1;\n"
        );
        let fa = same_from_either_end(&src);
        for var in ["$made", "$again", "$checked"] {
            let t = fa.inferred_type_via_bag_ctx(var, crate::model::witnesses::ReadPoint::position(Point::new(11, 0)), None);
            assert_eq!(t.as_ref().and_then(|t| t.class_name()), Some("Child"), "{class}: {var} is {t:?}");
        }
    }
}

/// A part stored over from a read through itself is what the read gave: the
/// read makes the slot an array first, and the store lands after it.
#[test]
fn a_part_stored_over_holds_the_value_stored() {
    for (stored, want) in [
        ("$h->{l}[0]", InferredType::String),
        ("$h->{l}[0] . 'x'", InferredType::String),
        ("scalar @{ $h->{l} }", InferredType::Numeric),
        ("1 + push @{ $h->{l} }, 'b'", InferredType::Numeric),
    ] {
        let src = format!("sub f {{ my $h = {{ l => ['a'] }}; $h->{{l}} = {stored}; my $z = $h->{{l}}; return $z }}\n1;\n");
        let fa = same_from_either_end(&src);
        let z = fa.inferred_type_via_bag_ctx("$z", crate::model::witnesses::ReadPoint::position(at(&src, "return")), None);
        assert_eq!(z, Some(want), "{stored}");
    }
}

/// `ref $x` where `$x` is an object, or a hash by what is read of it: the
/// string names the object's class whichever of the two was known first.
/// From Math::BigFloat.
#[test]
fn a_ref_of_an_object_that_may_be_a_hash_names_its_class() {
    let src = r#"sub copy {
    my ($x, $class);
    if (ref($_[0])) {
        $x = shift;
        $class = ref($x);
    }
    my $copy = bless {}, $class;
    $copy->{_m} = $LIB->_copy($x->{_m});
    $x->{_m} = $LIB->_lsft($x->{_m}, $x->{_e}, 10);
    sub bdec {
        $x->{sign} = "+" if $LIB->_is_zero($x->{_m});
    }
}
1;
"#;
    let made = analyze(src).inferred_type_via_bag_ctx("$copy", crate::model::witnesses::ReadPoint::position(at(src, "$copy->{_m}")), None);
    assert!(made.as_ref().is_some_and(|t| t.receiver_arms().iter().any(|a| a.class_name() == Some("main"))), "{made:?}");
    let start = at(src, "ref($x)");
    let named = InferredType::Open(Box::new(InferredType::FirstParam { package: "main".into() }));
    let tag = InferredType::RefTagOf {
        subject: Some("$x".into()),
        site: Span { start, end: Point::new(start.row, start.column + "ref($x)".len()) },
        via: RefTagFn::Ref,
        of: None,
        names: Some(Box::new(named)),
    };
    reads_from_either_end(src, "ref($x)", Some(tag));
}

/// A call that answers nothing is a value nothing types where a loop joins
/// it: closed as "no answer", the loop read the `undef` it was entered with.
#[test]
fn a_loop_over_a_call_nothing_types_is_untyped() {
    let src = r#"my $x;
while ($c--) { $x = f1($x); }
1;
"#;
    answers_from_either_end(src, first_variable(), json!(null));
}

/// A sub that only calls itself gives nothing, at each call and as a whole:
/// one call read as "no answer" beside the other read as nothing.
#[test]
fn two_calls_a_sub_makes_of_itself_are_one_value() {
    let src = r#"sub f2 { my ($self, $c) = @_;
    return f2($g);
    $self->f2($g);
}
1;
"#;
    answers_from_either_end(src, of_sub("main", "f2", "Returns"), json!(null));
    reads_from_either_end(src, "$self->f2($g)", Some(InferredType::Never));
}

/// `exit` and `die` past a call that comes back only through this sub: each
/// way it ends is found once the one before it is.
#[test]
fn how_a_sub_ends_can_hang_on_how_it_ended() {
    let src = r#"sub f0 { my ($self, $c) = @_;
    if ($self->f2($x)) { }
}
$h{k} = f0($y);
sub f2 {
    if ($c) { return { }; }
    $x = A->f2($g);
    f0($y);
    die 'e';
}
1;
"#;
    // comes back or dies
    answers_from_either_end(src, of_sub("main", "f2", "Effects"), json!({ "ends": 3 }));
}

/// Every write of `$g` is a call that never comes back: a join only its own
/// arms enter holds nothing, not anything.
#[test]
fn a_write_of_a_call_that_exits_is_no_value() {
    let src = r#"package A;
my ($g, @l, %h);
sub f0 { $g = f1($g); $g ||= f1($g); }
sub f1 { exit; }
1;
"#;
    answers_from_either_end(src, of_sub("A", "f0", "Returns"), json!(null));
    reads_from_either_end(src, "f1($g)", Some(InferredType::Never));
}

/// The same where the only arm is the join's own place.
#[test]
fn a_join_its_own_place_enters_holds_nothing() {
    let src = r#"my ($g, @l, %h);
sub f1 {
    return f3($x);
}
sub f2 { $g->{k} = [$x, f1($g)]; }
sub f3 {
    exit;
}
1;
"#;
    reads_from_either_end(src, "$g", None);
    reads_from_either_end(src, "f3($x)", Some(InferredType::Never));
}

/// `||` past a key nothing wrote: a value that is only undef or missing has
/// no defined part, marked missing or not.
#[test]
fn a_missing_key_is_not_defined() {
    let src = r#"my ($g, @l, %h);
my ($x, $y);
while ($c--) { $g ||= $x->{k}; }
1;
"#;
    answers_from_either_end(src, first_variable(), json!({ "type": { "Hopefully": "Undef" } }));
}

/// A reference taken to a list the solver still holds is solved with it,
/// whatever stands beside the name.
#[test]
fn a_reference_to_a_list_still_being_solved_waits_for_it() {
    let src = r#"package A;
my ($g, @l, %h);
sub f0 { my ($self, $c) = @_; push @l, [$g, $self->f0($c)]; }
sub f1 { push @l, 1; $g->{k} = \@l; return [$c, 1]; }
sub f2 { @l = (\@l, @l); }
1;
"#;
    // a list of numbers and references to itself
    let list = json!({ "Sequence": { "form": 0, "layout": [1, 0], "slots": { "Def": [{ "RecVar": 0 }] } } });
    let item = json!({ "Rec": { "defs": { "Def": [{ "Open": { "Union": ["Numeric", list] } }] }, "names": null, "root": 0 } });
    let answer = json!({ "Sequence": { "form": 0, "layout": [1, 0], "slots": { "Def": [item] } } });
    reads_from_either_end(src, "\\@l", Some(serde_json::from_value(answer).expect("a type")));
}

/// The list, the hash in it and the reference back are one recursion from
/// each of its members.
#[test]
fn a_list_holds_a_hash_that_holds_the_list() {
    let src = r#"my ($g, @l, %h);
sub f1 {
    push @l, \%h;
    return \@l;
}
sub f2 {
    $h{k} = \@l;
}
1;
"#;
    let hash = json!({ "Open": { "HashWithKeys": {
        "form": 0,
        "keys": { "Def": [["k", { "Hopefully": { "RecVar": 1 } }]] },
        "rest": { "key": "Unknown", "value": "Unknown" },
    } } });
    let list = json!({ "Open": { "Sequence": { "form": 0, "layout": [1, 0], "slots": { "Def": [{ "RecVar": 0 }] } } } });
    let item = json!({ "Rec": { "defs": { "Def": [hash, list] }, "names": null, "root": 0 } });
    let answer = json!({ "type": { "Sequence": { "form": 0, "layout": [1, 0], "slots": { "Def": [item] } } } });
    answers_from_either_end(src, of_sub("main", "f1", "Returns"), answer.clone());
    answers_from_either_end(src, of_sub("main", "f2", "Returns"), answer);
}

/// `$x = f0($c)` asks for one value of the list `f1` gives: how many it
/// holds, never the list, though the call is on its own path.
#[test]
fn a_recursive_call_for_one_value_is_not_the_list() {
    let src = r#"package A;
use strict;
sub f0 {
    f1($x);
}
sub f1 { my ($x, $y);
    if ($c) { $x = f0($c); }
    @l = ($x, @l);
}
1;
"#;
    reads_from_either_end(src, "f0($c)", Some(InferredType::Numeric));
}

/// `ref $x` names the class `$x` is, still being solved: the call on the
/// string runs in each class it names, asked first or last, and is never
/// read as a call that answers nothing.
#[test]
fn a_call_on_the_class_of_what_a_loop_writes_answers_that_class() {
    let either = InferredType::Union(super::types::UnionArms::unjoined(vec![an("A1"), an("B1")]));
    for (call, answer, source) in [
        ("$c->new", an("A1"), r#"package A1; sub new { return bless {}, shift; }
package main;
sub f { my $x = A1->new;
    while ($_[1]) { my $c = ref $x; $x = $c->new; }
    return $x;
}
1;
"#),
        ("$c->new", either, r#"package A1; sub new { return bless {}, shift; }
package B1; sub new { return bless {}, shift; }
package main;
sub f { my $x = A1->new;
    while ($_[1]) { my $c = ref $x; $x = $c->new; $x = B1->new if $_[2]; }
    return $x;
}
1;
"#),
        ("$x->new", an("A1"), r#"package A1; sub new { my $class = shift; my $self = bless {}, ref $class || $class; return $self; }
package main;
sub f { my $x = A1->new;
    while ($_[1]) { $x = $x->new; }
    return $x;
}
1;
"#),
    ] {
        reads_from_either_end(source, call, Some(answer));
    }
}

/// The answer of one call brings another into the system being solved:
/// that one is dispatched on its receivers too, not read as answering
/// nothing.
#[test]
fn a_call_met_while_another_is_answered_is_answered_too() {
    let src = r#"sub conv {
    my $self  = shift;
    my $x = $self;
    if ($c) {
        $mant = $self->bpow($t);
        $x = $x->bpow()->bmul($mant);
    }
    $self->{sign} = $x->{sign};
    $self->{_e}   = $x->{_e};
}
sub binf {
    unshift @_, __PACKAGE__;
    my $self  = shift;
    $self = bless {}, $self;
    $self->{sign} = $sign . 'inf';
    return $self;
}
sub bdiv {
    my ($class, $x) = (ref(), @_);
    $quo = $x->binf($x->{sign});
}
sub bpow {
    my ($class, $x) = (ref(), @_);
    $x->{_e} = $LIB->_mul($x->{_e});
    if ($y->{sign} eq '-') {
        return $x->bdiv();
    }
}
1;
"#;
    reads_from_either_end(src, "$x->bpow()", Some(InferredType::Optional(Box::new(an("main")))));
    reads_from_either_end(src, "$x->{sign}", Some(InferredType::Open(Box::new(InferredType::String))));
}

/// A question waits for the frames it reads, never for a call that reads
/// it: that call may answer through a frame open above, and its value then
/// says nothing of the question's.
#[test]
fn a_question_does_not_wait_for_a_call_that_reads_it() {
    let src = r#"my $LOG_10 = my $LOG_2 = my $HALF = '0.5';
sub binf {
    unless (@_ && (defined(blessed()) && $_[0] || $_[0] =~ /^[a-z]\w*()*$/i)) { }
    if (${"${class}::_trap_inf"}) { }
}
sub copy { my $copy = bless {} }
sub bdiv {
    my ($class, $x) = (ref(), @_);
    $quo = $x->binf($x->{sign});
}
sub bpow {
    my ($class, $x) = (ref(), @_);
    $x->{_e} = $LIB->_mul($x->{_e});
}
sub bexp {
    my ($class, $x) = ref() ? (ref(), @_) : objectify();
    my $x_org = $x->copy();
    if ($scale <= 75) { $x->{sign} }
    $x = $x->bpow(scalar $x_org->bdiv())
}
sub _log {
    my ($x) = @_;
    $x = $x->bdiv();
    $x->bmul();
}
sub _log_10 {
    my ($x) = @_;
    my $class = ref $x;
    $x = $x->bsub($LOG_10);
    $l_2 = $LOG_2->copy();
    $LOG_2 = $l_2->copy();
    $l_10 = $class->new();
    $l_10 = $l_10->_log();
    $l_10 = $l_10->badd($l_2);
    $LOG_10 = $l_10->copy();
    $LIB->_ssub($x->{_e}, $x->{_es}, $LIB->_new());
}
1;
"#;
    reads_from_either_end(src, "$class->new()", Some(an("main")));
    // nothing says what `badd` gives, which is not that it gives nothing
    reads_from_either_end(src, "$l_10->badd($l_2)", None);
    reads_from_either_end(src, "$l_10->copy()", None);
}

/// Three methods that call each other round, each round wrapping the
/// arguments it was given in one more hash: the calls of a method on a class
/// that come back round to it share one call for whatever they pass, so the
/// round is gone through once more and not once per depth of the arguments,
/// which has no end.
#[test]
fn calls_that_come_round_with_their_arguments_wrapped_share_one() {
    let src = r#"
package Meta;
sub make {
    my $class = shift;
    my $options = @_ == 1 ? $_[0] : {@_};
    $class = ref $class ? $class->real_name : $class;
    return $class->build($options);
}
sub build {
    my $class = shift;
    return Meta->start($class)->remake(@_) if $class ne 'Meta';
    return bless {};
}
sub start {
    my $class = shift;
    return known($class) || $class->make(package => $class, @_);
}
sub remake {
    my $class = shift;
    return $class->make(@_);
}
1;
"#;
    let a_meta = InferredType::Open(Box::new(an("Meta")));
    for call in ["$class->build($options)", "$class->make(package => $class, @_)", "Meta->start($class)->remake(@_)"] {
        reads_from_either_end(src, call, Some(a_meta.clone()));
    }
}

/// The call `syms` makes to itself passes another type, so it has a round
/// call, whose equation names nothing of the call it is in. Reading `object`
/// solves a system of `look` meanwhile: closing the round call with that one,
/// before its own calls were dispatched, made the list anything at all (`…|…`)
/// when nobody had asked `look` first.
#[test]
fn another_systems_solve_closes_no_round_call_early() {
    let src = r#"package S;
sub names { my $self = shift; return keys %{$self->{objects}} }
sub syms {
    my ($self, $n) = @_;
    if (defined $n) {
        my $o = $self->object($n);
        return $o ? values %{$o->{syms}} : ();
    }
    my @syms;
    foreach my $n ($self->names()) { push @syms, $self->syms($n) }
    return @syms;
}
sub object {
    my ($self, $n) = @_;
    return ref($n) ? $n : $self->{objects}{$n};
}
sub merge {
    my ($self) = @_;
    foreach my $s ($self->syms(5)) { }
}
sub look {
    my ($self, $list) = @_;
    foreach my $n ((ref($list) eq 'ARRAY') ? @$list : $list) { my $o = $self->object($n); my $s = $o->{syms}{a}; }
}
1;
"#;
    let call = at(src, "$self->syms(5)");
    let span = Span { start: call, end: Point::new(call.row, call.column + "$self->syms(5)".len()) };
    let list = analyze(src).expr_type_at_span(span, None).expect("a list");
    assert_eq!(crate::model::file_analysis::format_inferred_type(&list), "Sequence<unknown…>");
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

/// Perl evaluates what a store writes before it stores: code in there reads
/// its own writes to the place, and past the statement the store stands.
#[test]
fn code_in_a_stored_value_reads_its_own_writes_and_the_store_comes_last() {
    for stored in ["do { $h->{v} = [1]; my $r = $h->{v}; $r; 's' }", "eval { $h->{v} = [1]; my $r = $h->{v}; $r; 's' }", "$h->{v} || do { $h->{v} = [1]; my $r = $h->{v}; $r; 's' }"] {
        let src = format!("sub f {{ my $h = {{ v => 0 }}; $h->{{v}} = {stored}; my $z = $h->{{v}}; return $z }}\n1;\n");
        let fa = same_from_either_end(&src);
        let read = |v: &str, needle: &str| fa.inferred_type_via_bag_ctx(v, crate::model::witnesses::ReadPoint::position(at(&src, needle)), None).map(|t| fa.render_type(&t));
        let inner = read("$r", "$r; 's'");
        assert!(inner.as_deref().is_some_and(|t| t.starts_with("Sequence")), "{stored}: {inner:?}");
        let past = read("$z", "return");
        assert!(past.as_deref().is_some_and(|t| t.contains("String") && !t.contains("Sequence")), "{stored}: {past:?}");
    }
}

/// Of several names a loop binds, each takes its own places of the list
/// (`for my ($k, $v) (%h)`), and past the end of one that runs out, nothing.
#[test]
fn each_of_several_loop_names_takes_its_own_places() {
    for (list, k, v) in [
        ("%h", "String", "It"),
        ("(1, It->new)", "Numeric", "It"),
        ("@a", "Numeric", "It"),
        ("@$r", "Numeric", "It"),
        ("(1, It->new, 2)", "Numeric", "Hopefully<It>"),
        ("(1, It->new, 2, It->new, %h)", "Numeric|String", "It"),
    ] {
        let src = format!(
            "package It; sub new {{ bless {{}}, shift }}\npackage main;\nsub f {{ my %h = (tea => It->new); my @a = (1, It->new); my $r = [1, It->new];\nfor my ($k, $v) ({list}) {{ $k; $v; last }} }}\n1;\n"
        );
        let fa = same_from_either_end(&src);
        let read = |v: &str| fa.inferred_type_via_bag_ctx(v, crate::model::witnesses::ReadPoint::position(at(&src, "last")), None).map(|t| fa.render_type(&t));
        assert_eq!((read("$k").as_deref(), read("$v").as_deref()), (Some(k), Some(v)), "{list}");
    }
}
/// The same store in a nested block: the join past the construct it stores
/// and the store itself land at one place, and the store runs last.
#[test]
fn a_store_in_a_block_runs_after_the_construct_it_stores() {
    let written = "$x->{v} = do { $x->{v} = [1]; 's' }";
    for (body, want) in [
        (format!("{written}; return $x->{{v}}"), "String"),
        (format!("{{ {written} }} return $x->{{v}}"), "String"),
        (format!("{{ {written}; }} return $x->{{v}}"), "String"),
        (format!("if ($_[0]) {{ {written} }} return $x->{{v}}"), "Numeric|String"),
        (format!("if ($_[0]) {{ {written}; 1 }} return $x->{{v}}"), "Numeric|String"),
    ] {
        let fa = analyze(&format!("sub f {{ my $x = {{ v => 0 }}; {body} }}\n1;\n"));
        let got = fa.sub_return_type_at_arity_ctx("f", None, None).map(|t| crate::model::file_analysis::format_inferred_type(&t));
        assert_eq!(got.as_deref(), Some(want), "{body}");
    }
}

/// Where a string names a container (`no strict 'refs'`), an object is still
/// the object: its slot is its class's.
#[test]
fn an_object_keeps_its_slots_outside_strict_refs() {
    let fa = analyze(
        "package Num;\nno strict 'refs';\nsub new { my $c = shift; return bless { n => 1 }, $c }\nsub n { my $self = shift; return $self->{n} }\nsub m { my $c = shift; return ref($c) ? Num->new->{n} : ${\"${c}::n\"} }\nsub k { my $h = 'Num'; return $h->{n} }\n1;\n",
    );
    let shown = |f: &str| fa.sub_return_type_at_arity_ctx(f, None, None).map(|t| crate::model::file_analysis::format_inferred_type(&t));
    assert_eq!(shown("n").as_deref(), Some("Numeric|…"));
    assert_eq!(shown("m").as_deref(), Some("Numeric|…"));
    assert_eq!(shown("k").as_deref(), Some("unknown"));
}
