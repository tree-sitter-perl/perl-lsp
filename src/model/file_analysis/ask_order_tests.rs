//! What a file's questions answer does not depend on which was asked first:
//! asked from either end, a pass gives the same answers. Each source is one
//! way a hint (`T|…`) used to survive from one end and drop from the other.

use super::*;

fn analyze(src: &str) -> FileAnalysis {
    let mut parser = crate::build::builder::create_parser();
    let tree = parser.parse(src, None).expect("parse");
    crate::build::builder::build(&tree, src.as_bytes())
}

/// Asserts what the expression spelled `text` (its last one) answers in a
/// pass over the file's questions, asked first to last and last to first.
fn reads_from_either_end(src: &str, text: &str, answer: Option<InferredType>) {
    let fa = analyze(src);
    let start = at(src, text);
    let end = Point::new(start.row, start.column + text.len());
    let asked = serde_json::json!(crate::model::witnesses::WitnessAttachment::Expr(Span { start, end }));
    let answer = serde_json::json!(answer);
    for reverse in [false, true] {
        let answers = fa.registry_answers(reverse);
        let read = answers.iter().find(|a| a[0] == asked).unwrap_or_else(|| panic!("`{text}` is asked"));
        assert_eq!(read[1].get("type").unwrap_or(&serde_json::Value::Null), &answer, "`{text}`, asked last first: {reverse}");
    }
}

/// An object of exactly `class`.
fn an(class: &str) -> InferredType {
    InferredType::ClassName(ObjectOf::exactly(class))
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
    fa.sub_return_type_at_arity_ctx(f, crate::model::witnesses::ArgCount::NoCall, None).map_or("nothing".into(), |t| fa.render_type(&t))
}

/// Asserts what sub `f` returns, as a hover spells it, in a pass over the
/// file's questions, asked first to last and last to first.
fn returned_from_either_end(src: &str, f: &str, text: &str) {
    let fa = analyze(src);
    let sid = fa.symbols().iter().find(|s| s.name == f && s.kind == SymKind::Sub).expect("a sub of the name").id;
    let asked = serde_json::json!(crate::model::witnesses::WitnessAttachment::Symbol(sid));
    for reverse in [false, true] {
        let answers = fa.registry_answers(reverse);
        let read = answers.iter().find(|a| a[0] == asked).unwrap_or_else(|| panic!("`{f}` is asked"));
        let t: InferredType = serde_json::from_value(read[1]["type"].clone()).expect("a type");
        assert_eq!(fa.render_type(&t), text, "`{f}`, asked last first: {reverse}");
    }
}

/// Two subs that return one shape, neither calling the other, each name their
/// own, whichever was asked first.
#[test]
fn two_subs_of_one_shape_go_by_their_own_names() {
    let src = "sub alpha { my $n = shift; return $n ? [ alpha($n - 1) ] : 'x' }
sub beta { my $n = shift; return $n ? [ beta($n - 1) ] : 'x' }
1;
";
    returned_from_either_end(src, "alpha", "Sequence<alpha()>|'x'");
    returned_from_either_end(src, "beta", "Sequence<beta()>|'x'");
}

/// Of two subs that build one type between them only the one asked first is
/// an unknown of the solve, and both are in the running to name it.
#[test]
fn a_type_two_subs_build_goes_by_one_name() {
    let src = "sub outer { my $l = inner(); my $r = { left => $l, val => 1 }; return $r }
sub inner { my $k = outer(); my $q = [$k, 'x']; return $q }
1;
";
    returned_from_either_end(src, "outer", "{ left: Sequence<{ left?: …, val?: Numeric|…, … }|…, 'x'|…, unknown…>, val: Numeric }");
    returned_from_either_end(src, "inner", "Sequence<{ left?: Sequence<{ left?: inner(), val?: Numeric|…, … }|…, 'x'|…, unknown…>|…, val?: Numeric|…, … }, 'x'>");
}

/// `my ($kid, $node)` says nothing of which is first: the type goes by the
/// one filled first.
#[test]
fn a_type_goes_by_the_variable_filled_first() {
    let src = "sub f {
    my ($kid, $node);
    while (@_) {
        $node = [$kid, $node];
        $kid = [$node];
    }
    return $kid;
}
1;
";
    returned_from_either_end(src, "f", "Maybe<Sequence<Sequence<Sequence<Sequence<$node, μT1. Sequence<$node, T1, unknown…>|…, unknown…>|…, unknown…>|…, T1, unknown…>>>");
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
        $o->{style} = style_of($opt);
    }
}
1;
"#;
    assert_eq!(shown(src, "$o", "$o->{style} = style_of($opt)"), "{ style?: 'X'|…, … }");
}

/// A loop entered with a value nothing types still has an entry, so what the
/// body proves of the variable stays a hint beside it.
#[test]
fn a_loop_entered_with_an_untyped_value_keeps_what_its_body_shows() {
    let src = r#"our %opts;
sub f {
    my ($self) = @_;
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
    assert_eq!(shown(src, "%opts", "template_mode}) ."), "{ template_mode?: unknown, … }|…");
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
    assert_eq!(returned(src, "f"), "'x'|…");
}

/// A recursion goes by the sub that returns it, and keeps the name where the
/// answer holds a copy of that value. From Net::Ping.
#[test]
fn a_recursion_keeps_its_name_in_a_copy() {
    let src = r#"sub new {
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
"#;
    assert_eq!(shown(src, "$ip", "$ip;"), "{ host?: String|{ host?: _resolv(), … }|…, … }");
    assert_eq!(returned(src, "_resolv"), "{ host?: String|…, … }");
}

/// A recursion solved with the sub it is the return of keeps the sub's name
/// in a system that reads it afterwards: here the list's writes are asked
/// before the sub. From Unicode::UCD's `_dclone`.
#[test]
fn a_recursion_keeps_its_name_in_a_system_solved_later() {
    let src = r#"sub deep {
    return other(shift) if $plain;
    my $arg = shift;
    foreach my $element (@$arg) { push @return, &deep($element); }
    return \@return;
}
"#;
    let fa = analyze(src);
    let asked = serde_json::json!(crate::model::witnesses::WitnessAttachment::Symbol(crate::model::file_analysis::SymbolId(0)));
    for reverse in [false, true] {
        let answers = fa.registry_answers(reverse);
        let read = answers.iter().find(|a| a[0] == asked).expect("asked")[1]["type"].to_string();
        assert!(read.contains(r#""name":{"Returns":"deep"}"#), "asked last first: {reverse}: {read}");
    }
}

/// `local $h->{k} = V` runs `V` before it stores, as `$h->{k} = V` does. Read
/// as its own value, the slot was `Never` for one order. From
/// ExtUtils::CBuilder.
#[test]
fn a_localized_element_reads_what_it_held() {
    for local in ["", "local "] {
        let src = format!("package A;\nsub f {{\n    my $self = shift;\n    my $cf = $self->{{config}};\n    {local}$cf->{{f}} = $cf->{{f}};\n    my $z = $cf->{{f}};\n    return $z;\n}}\n1;\n");
        let fa = analyze(&src);
        let z = fa.inferred_type_via_bag_ctx("$z", crate::model::witnesses::ReadPoint::position(at(&src, "return")), None);
        assert_eq!(z, Some(InferredType::Unknown), "{local}");
    }
    let src = "sub f { my $h = { k => 'a' }; local $h->{k} = length($h->{k}); my $z = $h->{k}; return $z }\n1;\n";
    let fa = analyze(src);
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
        let fa = analyze(&src);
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
        ("$h->{l}[0]", InferredType::text("a")),
        ("$h->{l}[0] . 'x'", InferredType::String),
        ("scalar @{ $h->{l} }", InferredType::Numeric),
        ("1 + push @{ $h->{l} }, 'b'", InferredType::Numeric),
    ] {
        let src = format!("sub f {{ my $h = {{ l => ['a'] }}; $h->{{l}} = {stored}; my $z = $h->{{l}}; return $z }}\n1;\n");
        let fa = analyze(&src);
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
    assert_eq!(shown(src, "$copy", "$copy->{_m}"), "main|…");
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
    let fa = analyze(src);
    let f2 = fa.symbols().iter().find(|s| s.name == "f2").expect("f2");
    assert_eq!(fa.symbol_ends(f2.id), crate::model::witnesses::Ends::COMPLETES | crate::model::witnesses::Ends::UNWINDS);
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
    assert_eq!(shown(src, "$g", "$g); }"), "never");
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
    assert_eq!(returned(src, "f2"), "Sequence<ArrayRef[μT1. Numeric|ArrayRef[T1]|…], T1…>");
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
    assert_eq!(returned(src, "f1"), "ArrayRef[μT1. { k?: ArrayRef[T1]|…, … }|…]");
    assert_eq!(shown(src, "%h", "1;"), "{ k?: μT1. ArrayRef[{ k?: T1, … }|…]|…, … }");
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
    assert_eq!(returned(src, "f0"), "Sequence<Maybe<Numeric>, unknown…>");
    assert_eq!(shown(src, "$x", "$x, @l"), "Maybe<Numeric>");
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
    // The second arm is a gap: `bless {}, $self` loses the class when `$self`
    // holds it as a string, here the one `unshift` put there.
    let unnamed = serde_json::json!({ "HashWithKeys": {
        "form": 0, "made": false,
        "keys": { "Def": [["sign", { "Hopefully": { "Open": ["String", "Anything"] } }]] },
        "rest": { "key": "Unknown", "value": "Unknown" },
    } });
    let answer = serde_json::json!({ "Optional": { "Union": [{ "ClassName": "main" }, unnamed] } });
    reads_from_either_end(src, "$x->bpow()", Some(serde_json::from_value(answer).expect("a type")));
    reads_from_either_end(src, "$x->{sign}", Some(InferredType::Open(Box::new(InferredType::String), Beside::Anything)));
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
    reads_from_either_end(src, "$class->new()", Some(InferredType::ClassName("main".into())));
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
    let a_meta = InferredType::Open(Box::new(an("Meta")), Beside::Anything);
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

/// What `last_one` reads where `n` subs write `kinds` in turn, and how many
/// arms the bodies' entry joins hold between them.
fn read_past_all_writes(classes: &str, n: usize, kinds: &[&str], closures: bool) -> (String, usize) {
    use crate::model::witnesses::{JoinRole, ReadPoint, WitnessAttachment};
    let src = format!("{classes}{}", subs_sharing_a_variable(n, kinds, closures));
    let fa = analyze(&src);
    let read = fa.inferred_type_via_bag_ctx("$x", ReadPoint::position(at(&src, "$x;")), None).expect("a value");
    let entries = |w: &&crate::model::witnesses::Witness| matches!(&w.attachment, WitnessAttachment::Join { role: JoinRole::Entry | JoinRole::Run, .. });
    (fa.render_type(&read), fa.witnesses.all().iter().filter(entries).count())
}

/// Bodies that see many writes of one variable share the joins of them
/// (`body_joins`), and each still reads every value: the first `0`, and what
/// each sub and closure writes. 36 bodies that each listed the 36 writes
/// would hold over 1,296 arms.
#[test]
fn a_sub_reads_every_value_that_many_subs_write() {
    assert_eq!(read_past_all_writes("", 36, &["$x + 1", "'a'"], true), ("Numeric|'a'".into(), 171));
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
        ("Foo->new", "'a'", false, "Numeric|Foo|'a'"),
        ("Foo->new", "'a'", true, "Numeric|Foo|'a'"),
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
    let kinds = ["Dog->new", "qr/a/", "sub { 1 }", "[]", "{}", "'a'"];
    assert_eq!(read_past_all_writes("package Dog; sub new { return bless {}, shift }\npackage main;\n", 33, &kinds, false).0, "unknown");
}

/// Perl evaluates what a store writes before it stores: code in there reads
/// its own writes to the place, and past the statement the store stands.
#[test]
fn code_in_a_stored_value_reads_its_own_writes_and_the_store_comes_last() {
    for stored in ["do { $h->{v} = [1]; my $r = $h->{v}; $r; 's' }", "eval { $h->{v} = [1]; my $r = $h->{v}; $r; 's' }", "$h->{v} || do { $h->{v} = [1]; my $r = $h->{v}; $r; 's' }"] {
        let src = format!("sub f {{ my $h = {{ v => 0 }}; $h->{{v}} = {stored}; my $z = $h->{{v}}; return $z }}\n1;\n");
        let fa = analyze(&src);
        let read = |v: &str, needle: &str| fa.inferred_type_via_bag_ctx(v, crate::model::witnesses::ReadPoint::position(at(&src, needle)), None).map(|t| fa.render_type(&t));
        let inner = read("$r", "$r; 's'");
        assert!(inner.as_deref().is_some_and(|t| t.starts_with("Sequence")), "{stored}: {inner:?}");
        let past = read("$z", "return");
        assert!(past.as_deref().is_some_and(|t| t.contains("'s'") && !t.contains("Sequence")), "{stored}: {past:?}");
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
        let fa = analyze(&src);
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
        (format!("{written}; return $x->{{v}}"), "'s'"),
        (format!("{{ {written} }} return $x->{{v}}"), "'s'"),
        (format!("{{ {written}; }} return $x->{{v}}"), "'s'"),
        (format!("if ($_[0]) {{ {written} }} return $x->{{v}}"), "Numeric|'s'"),
        (format!("if ($_[0]) {{ {written}; 1 }} return $x->{{v}}"), "Numeric|'s'"),
    ] {
        let fa = analyze(&format!("sub f {{ my $x = {{ v => 0 }}; {body} }}\n1;\n"));
        let got = fa.sub_return_type_at_arity_ctx("f", crate::model::witnesses::ArgCount::NoCall, None).map(|t| crate::model::file_analysis::format_inferred_type(&t));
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
    let shown = |f: &str| fa.sub_return_type_at_arity_ctx(f, crate::model::witnesses::ArgCount::NoCall, None).map(|t| crate::model::file_analysis::format_inferred_type(&t));
    assert_eq!(shown("n").as_deref(), Some("Numeric|…"));
    assert_eq!(shown("m").as_deref(), Some("Numeric|…"));
    assert_eq!(shown("k").as_deref(), Some("unknown"));
}

/// A write whose right side never finishes (a key read off a number) leaves
/// the container standing with a value nothing names in the slot, also where
/// the container is still being solved and the right side is typed as laid.
#[test]
fn a_right_side_that_never_finishes_leaves_the_container_it_writes() {
    let src = "sub f {
    my ($c) = @_;
    my $x = $c ? { a => 1 } : f(0);
    my $n = 1;
    $x->{k} = $n->{k};
    return $x;
}
1;
";
    assert_eq!(returned(src, "f"), "{ a: Numeric, k }");
}

/// More writes to one slot than a union holds kinds, one of them reading the
/// container it writes: the container has the keys written, and none that is
/// only read (`c`). It is a hash and nothing else, as the `exists` before the
/// read used it as one.
#[test]
fn a_slot_with_many_writes_leaves_out_a_key_only_read() {
    let src = "sub new {
  my $self = {@_};
  $self->{c}{a} = $e if $e;
  $self->{c}{b} = $e if $e;
  unless (exists $self->{c}{b}) {
    foreach my $x (@l) {
      if (h($x1)) {
        $self->{c}{b} = $x1;
        $self->{c}{b} = $x2;
      }
    }
    unless (exists $self->{c}{b}) {
      $self->{c}{b} = $self->{c}{c};
    }
  }
}
1;
";
    let fa = analyze(src);
    let start = at(src, "$self->{c}{b}) {");
    let end = Point::new(start.row, start.column + "$self->{c}".len());
    let read = fa.expr_type_at_span(Span { start, end }, None).map(|t| fa.render_type(&t));
    assert_eq!(read.as_deref(), Some("{ a?: unknown, b?: unknown, … }"));
}

/// A hash stored in one slot of itself, whose other keys nobody names: the
/// slot is typed inside the recursion the hash is, which joins no arm that
/// refers back to it. A slot that may be missing over a value that may be is
/// one that may be missing, and the hash goes by `f`, which returns it.
#[test]
fn a_slot_typed_inside_the_hash_it_holds_is_that_hash() {
    let src = "sub f {
    my ($c, $k) = @_;
    my $x = {};
    $x->{k} = $x;
    if ($c > 1) { $x->{k} = f()->{k}; }
    if ($c > 3) { $x->{k} = f(); }
    $x->{$k} = $x for 1..$c;
    return $x->{k};
}
1;
";
    assert_eq!(returned(src, "f"), "{ k?: f(), … }|…");
}

/// Sub classes of one parent, each written to the key on a path of its own
/// beside a recursive call, and the parent last: the slot holds each, none
/// standing for another. The lines the writes stand on say how the set of
/// them parts, and on these the parent is not with the five.
#[test]
fn the_right_sides_of_a_slot_are_widened_as_one_join() {
    let write = |i: usize, class: &str| format!("    $h->{{k}} = ($n > 9 ? {class}->new : pick($n - 1)) if $n == {i};\n");
    let subs: String = (1..=5).map(|i| format!("package A{i}; our @ISA = ('Base');\n")).collect();
    let writes: String = (1..=5).map(|i| write(i, &format!("A{i}"))).chain([write(6, "Base")]).collect();
    let lines = "\n".repeat(9);
    let src = format!("package Base; sub new {{ return bless {{}}, shift }}\n{subs}package Lean;{lines}\nsub pick {{\n    my ($n) = @_;\n    my $h = {{}};\n{writes}    return $h->{{k}};\n}}\n1;\n");
    assert_eq!(returned(&src, "pick"), "Hopefully<Maybe<A1|A2|A3|A4|A5|Base>>");
}

/// The call the key is written from may leave the key unwritten.
#[test]
fn a_key_written_from_a_recursive_call_may_hold_undef() {
    let src = "package Base; sub new { return bless {}, shift }
package Lean;
sub pick {
    my ($n) = @_;
    my $h = {};
    $h->{k} = pick($n - 1) if $n == 4;
    $h->{k} = Base->new if $n == 5;
    return $h->{k};
}
1;
";
    assert_eq!(returned(src, "pick"), "Hopefully<Maybe<Base>>");
}

/// A right side whose value holds the slot it is written to, met while
/// another sub's answer is solved.
#[test]
fn a_right_side_that_holds_its_own_slot_is_solved() {
    let src = "sub f {
    my ($n) = @_;
    my $h = {};
    $h->{k} = f($n - 1) if $n == 4;
    $h->{k} = [f($n)] if $n == 8;
    $h->{k}{m} = { k => 1 } if $n;
    return $h->{k};
}
sub g {
    my ($n) = @_;
    my $h = {};
    $h->{k} = [f($n)] if $n == 3;
    return $h->{k};
}
1;
";
    assert_eq!(returned(src, "g"), "Hopefully<Sequence<Maybe<{ m: { k: Numeric } }|Sequence<f()>>>>");
}

/// A builtin that hands its operand back hands on the reference stored
/// through, so the slot holds the store; what a sub is passed does not.
#[test]
fn a_reference_a_builtin_hands_on_holds_the_store() {
    let src = "my $n = { a => 1 };\n$n->{me} = bless $n, 'Node';\nmy $m = $n->{me}{me};\n$m;\n";
    assert_eq!(shown(src, "$m", "$m;"), "HashRef|Node|…");
}

/// A list assignment stores past its right side, as any other does: what the
/// right side reads is there from before, and a reference it stores holds the
/// store.
#[test]
fn a_list_assignment_stores_past_its_right_side() {
    let src = "my $h = { b => 'x' };\n($h->{b}, $h->{c}) = map { my $q = $h->{b}; $q; } 1, 2;\n1;\n";
    assert_eq!(shown(src, "$q", "$q;"), "'x'");
    let src = "my $h = { b => 'x' };\n($h->{c}, $h->{b}) = (1, do { my $q = $h->{b}; $q; });\n1;\n";
    assert_eq!(shown(src, "$q", "$q;"), "'x'");
    let src = "my $n = { a => 1 };\n($n->{t}, my $x) = ($n, 1);\nmy $m = $n->{t}{t}{a};\n$m;\n";
    assert_eq!(shown(src, "$m", "$m;"), "Numeric|…");
}

/// A hash's type lists its keys in one order, whichever way the hash was
/// filled: `2` is a number and comes before `1.4`, a string.
#[test]
fn a_hash_lists_its_keys_in_one_order_however_it_was_filled() {
    let keys = |src: &str| match analyze(src).inferred_type_via_bag_ctx("%f", crate::model::witnesses::ReadPoint::position(Point::new(1, 0)), None) {
        Some(InferredType::HashWithKeys { keys, .. }) => keys.iter().map(|(k, _)| k.to_string()).collect::<Vec<_>>(),
        other => panic!("{other:?}"),
    };
    assert_eq!(keys("my %f = ('2' => 1, '1.4' => 'a');\n1;\n"), ["2", "1.4"]);
    assert_eq!(keys("my %f = ('2' => 1); $f{'1.4'} = 'a';\n1;\n"), ["2", "1.4"]);
}

/// Which object a write lands on does not wait on how long a list the object
/// holds is: a test of that list stands between the two, and the list is
/// filled by the write. From Pod::Simple::PullParser.
#[test]
fn an_object_is_known_past_a_test_of_a_list_it_holds() {
    let src = r#"package P;
{ @ISA = ('Q') }
sub filter { ($self) = @_; $self->new }
sub new { $class = shift->SUPER::new->{tokens} ||= [] }
sub get_token { my $self = shift; (@{$self->{tokens}} ? $self->{tokens}[1] : undef) }
1;
"#;
    reads_from_either_end(src, "shift->SUPER::new->{tokens}", Some(InferredType::Open(Box::new(InferredType::ArrayRef), Beside::Anything)));
}

/// A `splice` met while the loop round it is solved adds what one met on its
/// own does: the reference it is given, one value of a list whose others
/// nothing names.
#[test]
fn a_splice_in_a_loop_adds_what_it_adds_outside_one() {
    let src = r#"while ($more) {
    for my $n (@names) {
        my $q = $deep ? [@Stack] : 0;
        splice @Stack, $top, 0, [1];
    }
}
"#;
    reads_from_either_end(src, "[@Stack]", Some(InferredType::Sequence(Seq::new(vec![], vec![Held::new(InferredType::Unknown)], ListForm::Ref, true))));
}

#[test]
fn a_spliced_in_reference_is_one_value() {
    let src = r#"my @list = ('a');
splice @list, 1, 0, [1];
my $put = $list[1];
my $all = 0;
"#;
    assert_eq!(shown(src, "$put", "my $all"), "Hopefully<Sequence<Numeric>>");
}

/// `$self->{$k} = {}` may land on `line`, so what `line` holds is open and
/// the `{}` is one value of it. The dereference past it leaves a list and
/// nothing else, whichever question comes first. From ExtUtils::ParseXS.
#[test]
fn a_dereference_types_the_right_sides_an_open_slot_holds() {
    let src = r#"while ($self->f) {
  while (z()) {
    { $self->{$k} = {}; }
    my @x = grep(1, @{ $self->{line} });
    my @y = grep(2, @{ $self->{line} });
  }
}
"#;
    reads_from_either_end(src, "$self->{line}", Some(InferredType::ArrayRef));
}

/// A recursion that passes its own calls a different number of arguments
/// answers them all, the last one asked too. From Math::BigFloat's `bpow`.
#[test]
fn a_recursion_that_counts_its_arguments_in_two_ways_answers_every_call() {
    let src = r#"package P;
sub bpow {
    if (0) {
        $x = P->new;
        if (0) {
            $x = $x->bpow(1)->bpow($r)->bpow;
        }
    }
    $x
}
"#;
    reads_from_either_end(src, "$x->bpow(1)->bpow($r)->bpow", Some(InferredType::Open(Box::new(an("P")), Beside::Anything)));
}

/// `Rat->new` builds a Rat and nothing else, also where its answer was still
/// being worked out when the call took it: putting the object it was called
/// on into that answer waits for it. From Math::BigRat.
#[test]
fn an_answer_still_worked_out_is_about_the_object_it_was_called_on() {
    let src = r#"package Rat;
sub new {
    my ($class, $n) = @_;
    my $self = bless {}, $class;
    if (ref($n)) { return }
    $self
}
sub root {
    my $x = $_[0];
    my $text = $lib->str($x->{n});
    my $other = Rat->new($text);
    $x->{n} = $other;
}
"#;
    reads_from_either_end(src, "Rat->new($text)", Some(InferredType::Optional(Box::new(an("Rat")))));
}

/// The object a method was called on goes into an answer that holds itself.
#[test]
fn an_answer_that_holds_itself_is_about_the_object_it_was_called_on() {
    let src = "package Tree;\nsub new { bless {}, shift }\nsub node { my $self = shift; return { tag => 1, next => Tree->new->node }; }\n1;\n";
    assert_eq!(returned(src, "node"), "{ next: node(), tag: Numeric }");
}

/// `with` answers the box it was called on, whatever it was passed: a call
/// still being worked out that can hold no box of `go`'s own is not waited
/// for, so nothing is set aside for the solver.
#[test]
fn a_known_answer_waits_for_no_argument_that_cannot_be_its_object() {
    let src = r#"package Box;
sub with { my ($self, $x) = @_; $self->{v} = $x; return $self }
package Walk;
sub go {
    my ($n, $box) = @_;
    return 1 unless $n;
    my $inner = go($n - 1, $box);
    return unless $box->isa('Box');
    return [$box->with($inner)];
}
"#;
    let of = InferredType::ClassName(ObjectOf::or_below("Box"));
    let (_, waited) = crate::util::ghost_stats::counted("solver.aux.settled", || reads_from_either_end(src, "$box->with($inner)", Some(of)));
    assert_eq!(waited, 0, "answers set aside for what the call passes");
}

/// Each object an answer is settled on is put into what the answer holds, and
/// an answer that holds itself meets its own members again: they are settled
/// a bounded number of times, whatever was asked first. Math::BigInt's `new`,
/// `round` and `bfround`, half typed; it ran on past any budget.
#[test]
fn an_object_goes_into_an_answer_that_holds_itself_once() {
    let src = r#"package Math
sub new
    my$self=shift;my@r;$self->round}sub round{($self)=ref?():objectify(@_;if(~$/) {
        $self = $self->bfround(int }
    $self;
}
sub bfround {($x) =  ( @_)objectify(1,$x; $mant   = $x ;
    $mant {value}
      =( $mant unless wantarray;
     =new}
sub objectify { @a = @_;{$class = __PACKAGE__;
    }
    unshift @a, $class;for($count) {
        $a[$i] = $a[0] -> new}
    return @a"#;
    let fa = analyze(src);
    let before = crate::util::query_budget::cuts();
    fa.registry_answers(true);
    assert_eq!(crate::util::query_budget::cuts() - before, 0, "questions given up on");
}

/// A read makes no key where the hash's other keys already may hold anything,
/// whichever question the value those hold was solved by.
#[test]
fn a_read_of_a_key_that_may_hold_anything_lists_no_key() {
    let src = r#"sub pi {
    unless (blessed($_[0]) && $_[0]->isa(__PACKAGE__)) { }
    my $self = shift;
    my $class = $ref || $self;
    if ($n) { $pi = bless {}; }
    for my $key (qw/_es _e/) { $self->{$key} = $pi->{$key}; }
    return $down if $self->is_int;
    return $self;
}
sub atan {
    my ($class, $x) = ref($_[0]) ? (ref($_[0]), @_) : objectify(1, @_);
    my $pi = $class->pi;
    $x->{_es} = $pi->{_es};
}
"#;
    let answer = serde_json::json!({ "Open": [{ "Union": [
        { "ClassName": "main" },
        { "HashWithKeys": { "form": 0, "made": false, "keys": { "Def": [] }, "rest": { "key": { "Open": ["String", "Anything"] }, "value": "Unknown" } } },
    ] }, "Anything"] });
    reads_from_either_end(src, "$pi", Some(serde_json::from_value(answer).expect("a type")));
}

/// What a class itself writes to a key stands beside what its parent's
/// methods leave there, where the parent's part is still being solved: it may
/// come to nothing.
#[test]
fn what_a_class_writes_stands_beside_a_parent_still_being_solved() {
    let src = r#"package Num;
our @ISA = ('Int');
sub pi {
    my $self = shift;
    my $class = $ref || $self;
    if ($n) { $pi = bless { _es => '-' }, $class; }
    for my $key (qw/_es _e/) { $self->{$key} = $pi->{$key}; }
    return $down->new($self->bdstr) if $down;
    return $self;
}
sub nok {
    my ($class, $x) = ref($_[0]) ? (ref($_[0]), @_) : objectify(2, @_);
    my $f = Flt->new($i);
    $x->{_es} = $f->{_es};
}
sub atan {
    my ($class, $x) = ref($_[0]) ? (ref($_[0]), @_) : objectify(1, @_);
    my $pi = $class->pi;
    $x->{_e} = $pi->{_e};
    $x->{_es} = $pi->{_es};
}
"#;
    reads_from_either_end(src, "$pi->{_es}", Some(InferredType::Open(Box::new(InferredType::Text("-".into())), Beside::Anything)));
}

/// A key's right side is typed where the key is read, an answer remembered
/// from before the right side was put in it included.
#[test]
fn a_remembered_answer_types_the_right_side_it_is() {
    let src = r#"package Rat;
sub new {
    my $proto = shift;
    my $class = $ref || $proto;
    unless (defined $d) {
        if ($n->isa('Rat')) {
            return $class->copy($n);
        }
    }
}
sub copy {
    my $copy = bless {}, $class;
    $copy->{_d} = $LIB->_copy($self->{_d});
    return $copy if $done;
    my ($class, $x) = ref($_[0]) ? (undef, $_[0]) : objectify(1, @_);
    ($x->{_n}, $x->{_d}) = ($x->{_d}, $x->{_n}) if $y->is_negative;
    my $rat = Rat->new($i);
    $x->{_d} = $rat->{_d};
    my $flt = Flt->new($LIB->_str($x->{_n}))->bdiv($xd);
    $flt->{sign} = $x->{sign};
}
"#;
    let answer = serde_json::json!({ "Union": [
        { "ClassName": "Rat" },
        { "HashWithKeys": { "form": 0, "made": false, "keys": { "Def": [["_d", null], ["_n", { "Hopefully": "Unknown" }]] }, "rest": { "key": "Unknown", "value": "Unknown" } } },
    ] });
    reads_from_either_end(src, "$x", Some(serde_json::from_value(answer).expect("a type")));
}

/// `{PARENT}` holds a value read out of itself, which the solver still holds by
/// name when it is typed. The use as a hash noted on it meets that name as a
/// term, so it is a hash once solved. From ExtUtils::MakeMaker.
#[test]
fn a_noted_use_meets_a_value_still_being_solved() {
    let src = r#"my ($class, $self) = @_;
{
    $self->{ARGS}{$key} eq $self->{$key};
    $self->{$key} = $self->{PARENT}{$key};
    $self->{$key} = $value;
}
if ($self->{PARENT}) {
    $self->{PARENT}{CHILDREN}{$new} = $self;
    foreach my $opt (qw(A B)) {
        if (exists $self->{PARENT}{$opt} and not exists $self->{$opt}) {
            $self->{$opt} = $self->{PARENT}{$opt};
        }
    }
}
f($self);
"#;
    let fa = analyze(src);
    let start = at(src, "$self->{PARENT}{$opt}");
    let end = Point::new(start.row, start.column + "$self->{PARENT}".len());
    let asked = serde_json::json!(crate::model::witnesses::WitnessAttachment::Expr(Span { start, end }));
    for reverse in [false, true] {
        let answers = fa.registry_answers(reverse);
        let read = &answers.iter().find(|a| a[0] == asked).expect("asked")[1]["type"];
        assert!(read.get("HashWithKeys").is_some(), "asked last first: {reverse}: {read}");
    }
}

/// `$key` is one of two names: the object's class is asked for each, also
/// where the object is one a loop is still solving. From Math::BigFloat's `bpi`.
#[test]
fn a_read_under_one_of_several_names_asks_the_class_for_each() {
    let src = r#"package Num;
sub new { my $self = bless {}, shift; $self->{sign} = '+'; $self->{size} = 1; return $self; }
sub pi {
    my ($self, $n) = @_;
    my $pi = $n ? $self->pi($n - 1) : Num->new;
    return $pi;
}
sub half {
    my ($self, $n) = @_;
    for my $key (qw(sign size)) { $self->{$key} = $self->pi->{$key}; }
    return $self->{sign};
}
"#;
    let either = crate::model::file_analysis::join_all(&[InferredType::Numeric, InferredType::Text("+".into())], &Unordered).expect("a type");
    reads_from_either_end(src, "$self->pi->{$key}", Some(InferredType::Open(Box::new(either), Beside::Anything)));
}

/// Arms that all leave beside one that gives `undef`: `undef` comes back,
/// and a recursion's own name is no reason to say nothing.
#[test]
fn arms_that_leave_beside_undef_give_undef() {
    assert_eq!(returned("sub f { my ($x) = @_; return die() if $x; return undef }\n", "f"), "Undef");
    let src = "sub mk {\n    my $sub = mk();\n    return $sub if $sub;\n    if ($x) { }\n}\nmk();\n";
    reads_from_either_end(src, "mk()", Some(InferredType::Undef));
}

/// The class `bless` is given is a string still being solved: it makes an
/// object of the class the string names, also where `mk` was asked with no
/// argument first. From Unicode::UCD.
#[test]
fn a_string_still_being_solved_names_the_class_of_a_blessed_object() {
    let src = r#"package Folk;
sub mk {
    my ($class, $list) = @_;
    $o = mk("Kid");
    if ($o) { return }
    $held = $o;
    bless { list => $list, held => $held }, $class;
}
$first = mk();
$all{first} = $first;
"#;
    reads_from_either_end(src, r#"mk("Kid")"#, Some(InferredType::Optional(Box::new(an("Kid")))));
}

/// `make` calls itself for a `Kid`, from the top of the file and from its own
/// body: the call gives a `Kid`, not what the call around it gives. The same
/// with a third argument the sub never reads. From Unicode::UCD's `SWASHNEW`.
#[test]
fn a_recursive_call_gives_what_its_own_arguments_give() {
    for (unknown, kid) in [("make($t, 1)", r#"make("Kid", 2)"#), (r#"make($t, "", 0)"#, r#"make("Kid", $c, 0)"#)] {
        let src = format!(
            r#"package Folk;
sub make {{
    my ($class, $list) = @_;
    for ($extras) {{
        my $sub;
        if ($c) {{ $sub = {unknown} }}
        elsif ($name) {{ $sub = {kid} }}
        if ($sub) {{ return }}
        $defined = $sub->{{DEFINED}};
    }}
    bless {{ LIST => $list, DEFINED => $defined }}, $class;
}}
{{
    my $swash = make();
    $kept{{''}} = $swash;
}}
"#
        );
        reads_from_either_end(&src, kid, Some(InferredType::Optional(Box::new(an("Kid")))));
    }
}

/// Two calls of one recursion whose answers go into each other: each gives
/// both classes, though the answer of one was read while the other was open.
#[test]
fn two_recursive_calls_give_what_either_gives() {
    let src = r#"package Folk;
sub make {
    my ($class) = @_;
    my $sub;
    if ($c) { $sub = make($name); }
    elsif ($d) { $sub = make("Kid"); }
    return $sub if $e;
    return bless {}, $class;
}
"#;
    let either = InferredType::Optional(Box::new(join_all(&[InferredType::ClassName("Folk".into()), an("Kid")], &Unordered).expect("a type")));
    reads_from_either_end(src, "make($name)", Some(either.clone()));
    reads_from_either_end(src, r#"make("Kid")"#, Some(either));
}

/// Two subs that walk a list and a hash call back the one that called them.
/// A call that comes round once more, after its arguments were read, still
/// gives what the walks give. From Test::More's `_deep_check`.
#[test]
fn a_call_that_comes_round_after_its_arguments_were_read_is_answered() {
    let src = r#"my $none = bless [], 'None';
sub outer {
    if (deep($got, $expected)) { }
}
sub in_list {
    my $ok = 1;
    for (0 .. $max) {
        my $two = $_ > $#$list ? $none : $list->[$_];
        $ok = deep($one, $two);
    }
    return $ok;
}
sub deep {
    my ($one, $two) = @_;
    if ($type eq 'ARRAY') { $ok = in_list($one, $two); }
    elsif ($type eq 'HASH') { $ok = in_hash($one, $two); }
}
sub in_hash {
    my ($x, $y) = @_;
    my $ok = 1;
    foreach my $k (keys %$bigger) {
        my $two = exists $y->{$k} ? $y->{$k} : $none;
        $ok = deep($one, $two);
    }
    return $ok;
}
"#;
    reads_from_either_end(src, "deep($one, $two)", Some(InferredType::Optional(Box::new(InferredType::Numeric))));
}

/// `find` calls itself on the list it was passed, and `info` has it search two
/// lists, one after the other. What it finds in the second is not what it
/// found in the first. From Unicode::UCD's `_search`.
#[test]
fn a_recursion_that_finished_answers_no_later_call() {
    let src = r#"package Table;
my (@names, @sizes);
sub info {
    push @names, [1, "Unknown"];
    my $name = find(\@names);
    my $size = size_of($code);
    return { name => $name, size => $size };
}
sub size_of {
    push @sizes, [1, 2];
    return find(\@sizes);
}
sub find {
    my ($table) = @_;
    if ($table->[0]->[0] < 5) { return find($table); }
    return $table->[0]->[1];
}
"#;
    reads_from_either_end(src, "size_of($code)", Some(InferredType::Open(Box::new(InferredType::Numeric), Beside::Anything)));
}

/// A slot's right side nobody has typed yet takes what a use says of the slot
/// too: `shift @{ $self->{line} }` leaves a list there, whatever the write
/// around the loop turns out to have put in it.
#[test]
fn a_use_of_a_slot_holds_of_a_right_side_not_typed_yet() {
    let src = "while ($self->fetch) {
    while (more() && g(shift @{ $self->{line} }, $self->{line})) {
        $self = $self->{$member} = {};
    }
}
";
    reads_from_either_end(src, "$self->{line}", Some(InferredType::ArrayRef));
}
