//! Reading lists: indexes proven and hoped for, tails, measured entries,
//! and how many values a list gives (`docs/adr/sequence-types.md` §Reads).

use super::*;
use crate::model::file_analysis::{format_type_shape, ListValues};

fn at(fa: &FileAnalysis, var: &str, row: usize) -> String {
    fa.inferred_type_via_bag(var, Point::new(row, 0)).as_ref().map_or_else(|| "-".into(), format_type_shape)
}

/// Five lengths of one list: past the union cap they merge to a proven
/// first slot and a rest.
const ONES: &str = "\
sub ones { my $n = shift; return [1] if $n == 1; return [1, 1] if $n == 2; return [1, 1, 1] if $n == 3; return [1, 1, 1, 1] if $n == 4; return [1, 1, 1, 1, 1] }
my $o = ones(3);
my $first = $o->[0];
my $third = $o->[2];
my $last = $o->[-1];
my $t = [1, 'a'];
my $second = $t->[1];
my $past = $t->[5];
my $from_end = $t->[-1];
my $before = $t->[-3];
";

#[test]
fn a_prefix_index_is_proven_and_a_rest_index_hoped_for() {
    let fa = build_fa(ONES);
    assert_eq!(at(&fa, "$o", 10), "Sequence<Numeric, Numeric…>");
    assert_eq!(at(&fa, "$first", 10), "Numeric");
    assert_eq!(at(&fa, "$third", 10), "Hopefully<Numeric>");
    assert_eq!(at(&fa, "$last", 10), "Hopefully<Numeric>");
}

#[test]
fn an_exact_tuple_reads_undef_past_either_end() {
    let fa = build_fa(ONES);
    assert_eq!(at(&fa, "$second", 10), "'a'");
    assert_eq!(at(&fa, "$from_end", 10), "'a'");
    assert_eq!(at(&fa, "$past", 10), "Undef");
    assert_eq!(at(&fa, "$before", 10), "Undef");
}

#[test]
fn a_negative_index_reaches_the_rest_and_the_prefix() {
    use crate::model::file_analysis::{Held, ListForm, Seq, Unordered};
    use crate::solver::value::Value::Numeric as N;
    // `[-1]` is one of the rest, or the Numeric before none of it.
    let seq = Seq::new(vec![Held::new(N)], vec![Held::new(InferredType::Bool)], ListForm::Values, false);
    assert_eq!(format_type_shape(&InferredType::Sequence(seq.clone())), "Sequence<Numeric, Bool…>");
    assert_eq!(format_type_shape(&seq.element_at(-1, &Unordered)), "Hopefully<Bool|Numeric>");
    assert_eq!(seq.element_at(0, &Unordered), N);
    assert_eq!(format_type_shape(&seq.element_at(1, &Unordered)), "Hopefully<Bool>");
}

/// What stands after a part that repeats folds into it: values before a list
/// of unknown length go on, and pairs before pairs are pairs.
#[test]
fn a_list_put_before_another_folds_what_follows_into_its_rest() {
    let fa = build_fa("sub f { my ($h, @given) = @_;\nmy @one = (1);\nunshift @one, map { 'x' } @given;\nmy @pairs = (k => 1);\nunshift @pairs, map { ($_ => qr/x/) } @given;\nmy $k = $pairs[6];\nmy $v = $pairs[7];\nmy $n = 1;\n}\n");
    assert_eq!(at(&fa, "@one", 5), "Sequence<Numeric|'x'…>");
    assert_eq!(at(&fa, "$k", 7), "'k'|…");
    assert_eq!(at(&fa, "$v", 7), "Hopefully<Numeric|Regexp>");
}

#[test]
fn a_slurpy_target_takes_the_tail() {
    let fa = build_fa("my ($a, @rest) = (1, 'x', 2.5);\nmy $n = 1;\n");
    assert_eq!(at(&fa, "$a", 1), "Numeric");
    assert_eq!(at(&fa, "@rest", 1), "Sequence<'x', Numeric>");
}

/// Whatever the right side is, it is given as a list: a value that is no list
/// is one value, undef and a reference included, and nothing is left past it.
#[test]
fn a_target_past_one_value_takes_an_empty_list() {
    let src = "my $x = $c ? 5 : undef;\nmy $r = [1, 'a'];\n\
        my ($a, @zero) = (0);\nmy ($b, @none) = undef;\nmy ($d, @past) = $r;\nmy ($e, @left) = $x;\nmy @all = $x;\nmy ($f, @some) = $c ? (1, 'a') : 5;\n\
        my $n = 1;\n";
    let fa = build_fa(src);
    for empty in ["@zero", "@none", "@past", "@left"] {
        assert_eq!(at(&fa, empty, 8), "Sequence<>", "{empty}");
    }
    assert_eq!(at(&fa, "$e", 8), "Maybe<Numeric>");
    assert_eq!(at(&fa, "@all", 8), "Sequence<Maybe<Numeric>>");
    assert_eq!(at(&fa, "@some", 8), "Sequence<>|Sequence<'a'>");
}

/// `()` is no values where a list is asked for and undef where one value is,
/// on an arm of a choice as on a return; `undef` is one value in both.
#[test]
fn an_empty_list_on_an_arm_gives_no_values() {
    let src = "my @none = $c ? () : (1, 'a');\nmy @one = $c ? undef : 5;\nmy $s = $c ? () : 5;\n\
        my ($p, @rest) = $c ? () : (1, 'a');\nmy @died = eval { die if $c; 5 };\nmy $n = 1;\n";
    let fa = build_fa(src);
    assert_eq!(at(&fa, "@none", 5), "Sequence<>|Sequence<Numeric, 'a'>");
    assert_eq!(at(&fa, "@one", 5), "Sequence<Maybe<Numeric>>");
    assert_eq!(at(&fa, "$s", 5), "Maybe<Numeric>");
    assert_eq!(at(&fa, "@rest", 5), "Sequence<>|Sequence<'a'>");
    assert_eq!(at(&fa, "@died", 5), "Sequence<>|Sequence<Numeric>");
}

/// Each pass of a `map` picks its own arm, so passes of different lengths
/// make a list no count of them fits; pairs or nothing are pairs still.
#[test]
fn a_map_whose_passes_differ_in_length_has_no_length() {
    let src = "my @l = (1, 2, 3);\nmy @pairs = map { $c ? ('k' => 1) : () } @l;\nmy @odd = map { $c ? ('k', 1) : 5 } @l;\nmy @once = map { $c ? ('k', 1) : () } (1);\nmy @same = map { $c ? 'k' : 1 } @l;\nmy %h = map { $c ? ('k' => 1) : () } @l;\nmy $v = $h{k};\nmy $n = 1;\n";
    let fa = build_fa(src);
    assert_eq!(at(&fa, "@pairs", 5), "Sequence<'k', Numeric…>");
    assert_eq!(at(&fa, "$v", 7), "Hopefully<Numeric>");
    assert_eq!(at(&fa, "@odd", 5), "Sequence<Numeric|'k'…>");
    assert_eq!(at(&fa, "@once", 5), "Sequence<>|Sequence<'k', Numeric>");
    assert_eq!(at(&fa, "@same", 5), "Sequence<Numeric|'k', Numeric|'k', Numeric|'k'>");
}

/// A list left empty is empty where it is counted, so what a push may have
/// added is still there after `@args == 0 and …` puts one value in.
#[test]
fn a_list_left_empty_grows_by_what_is_pushed() {
    let fa = build_fa("sub f { my ($p, @args) = (0);\n  while (my $arg = shift) { push @args, $arg; }\n  @args == 0 and @args = (':full');\n  my $n = 1;\n  return \\@args; }\n");
    assert_eq!(at(&fa, "@args", 3), "Sequence<(':full'|…)…>");
}

#[test]
fn an_array_among_entries_splices_its_values() {
    let fa = build_fa(
        "my @a = (1, 2);\nmy $r = ['x', @a, 'y'];\nmy %h = (k => 1);\nmy @flat = (%h);\nmy $n = 1;\n",
    );
    assert_eq!(at(&fa, "$r", 4), "Sequence<'x', Numeric, Numeric, 'y'>");
    // a hash is some number of pairs, as `my @flat = %h` reads it
    assert_eq!(at(&fa, "@flat", 4), "Sequence<String, Numeric…>");
}

#[test]
fn a_list_gives_its_length_and_a_reference_one_value() {
    let fa = build_fa(
        "sub two { my @p = (1, 2); return @p }\nsub pair_ref { return [1, 2] }\nsub pairs { my %h = (a => 1, b => 2); return %h }\n",
    );
    let values = |sub: &str| fa.sub_return_type_at_arity(sub, None).expect("typed").list_values();
    assert_eq!(values("two"), ListValues::Exactly(2));
    assert_eq!(values("pair_ref"), ListValues::Exactly(1));
    assert_eq!(values("pairs"), ListValues::Exactly(4));
    let ones = build_fa(ONES);
    assert_eq!(ones.sub_return_type_at_arity("ones", None).expect("typed").list_values(), ListValues::Exactly(1));
}

#[test]
fn a_call_giving_two_values_moves_the_pairs() {
    let src = "\
package Opts;
sub new { bless {}, shift }
sub two { my @p = (1, 2); return @p }
sub opts { my ($self, $what, %o) = @_; return $o{caller} }
sub run { my ($self) = @_; $self->opts(two(), caller => 1) }
";
    // `$what` takes `two()` as written, so `caller` is a key; the call
    // gives two values, so `caller` lands as a value.
    let fa = build_fa(src);
    let misread = fa.misread_pairs(None);
    assert_eq!(misread.len(), 1, "{misread:?}");
    assert_eq!(misread[0].values, ListValues::Exactly(2));
    assert_eq!(misread[0].key, "caller");
}

/// Nothing says where the names of a callee nobody knows begin, so a list
/// beside the pairs may be pairs of its own; one written as a key's value
/// is not.
#[test]
fn an_unknown_callees_pairs_are_moved_by_a_keys_value_alone() {
    let keys = |call: &str| {
        let fa = build_fa(&format!(
            "sub two {{ my @p = (1, 2); return @p }}\nsub f {{ my ($o) = @_; $o->search({call}) }}\n"
        ));
        fa.misread_pairs(None).into_iter().map(|m| (m.key, m.values)).collect::<Vec<_>>()
    };
    assert_eq!(keys("two(), scroll => 'size', size => 5"), []);
    assert_eq!(keys("'index', two(), scroll => 'size', size => 5"), []);
    let moved = [("size".to_string(), ListValues::Exactly(2))];
    assert_eq!(keys("scroll => two(), size => 5"), moved);
    assert_eq!(keys("scroll => (two()), size => 5"), moved);
}

/// One hash's pairs after a single place put a key where a value was
/// written; two hashes' pairs leave every key a key.
#[test]
fn an_even_number_of_hashes_keeps_the_pairs() {
    let moved = |args: &str| {
        let fa = build_fa(&format!(
            "sub all {{ my %h = @_; return %h }}\nsub opts {{ my ($self, $what, %o) = @_; return $o{{caller}} }}\nsub run {{ my ($self) = @_; $self->opts({args}, caller => 1, @_) }}\n"
        ));
        fa.misread_pairs(None).len()
    };
    assert_eq!(moved("all(@_)"), 1);
    assert_eq!(moved("'x', all(@_), all(@_)"), 0);
}

#[test]
fn a_key_a_shape_does_not_name_reads_its_rest_hoped_for() {
    use crate::model::file_analysis::{Held, KeyRest, ListForm, SharedKeys};
    let map = InferredType::HashWithKeys {
        keys: SharedKeys::new(vec![("id".to_string(), Some(Held::new(InferredType::Numeric)))]),
        rest: Some(KeyRest { key: Held::new(InferredType::String), value: Held::new(InferredType::String) }),
        form: ListForm::Ref, made: false,
    };
    assert_eq!(map.key_value("id"), Some(Some(InferredType::Numeric)));
    assert_eq!(map.key_value("name"), Some(Some(InferredType::hoped(InferredType::String))));
    let hoped = InferredType::hoped(map);
    assert_eq!(hoped.key_value("id"), Some(Some(InferredType::hoped(InferredType::Numeric))));
}


/// Perl writes a list of one type and a map as its type libraries do; a
/// tuple and a shape keep the engine's spelling.
#[test]
fn containers_display_in_perls_words() {
    use crate::model::file_analysis::{Held, KeyRest, ListForm, Seq, SharedKeys};
    let fa = build_fa("my $x = 1;\n");
    let held = |t: InferredType| Held::new(t);
    let list = InferredType::Sequence(Seq::new(vec![], vec![held(InferredType::Numeric)], ListForm::Ref, false));
    assert_eq!(fa.render_type(&list), "ArrayRef[Numeric]");
    let tuple =
        InferredType::Sequence(Seq::new(vec![held(InferredType::Numeric), held(InferredType::String)], vec![], ListForm::Ref, true));
    assert_eq!(fa.render_type(&tuple), "Sequence<Numeric, String>");
    let map = InferredType::HashWithKeys {
        keys: SharedKeys::new(vec![]),
        rest: Some(KeyRest { key: held(InferredType::String), value: held(InferredType::Numeric) }),
        form: ListForm::Ref, made: false,
    };
    assert_eq!(fa.render_type(&map), "HashRef[Numeric]");
}

#[test]
fn a_qw_list_is_a_tuple_of_its_words() {
    let fa = build_fa("my $x = [qw(a b c)];\nmy @y = qw(a b);\nmy $n = $x->[1];\n");
    assert_eq!(at(&fa, "$x", 3), "Sequence<'a', 'b', 'c'>");
    assert_eq!(at(&fa, "@y", 3), "Sequence<'a', 'b'>");
    assert_eq!(at(&fa, "$n", 3), "'b'");
}

/// A loop variable, `$_`, and a `sort` block's `$a`/`$b` each hold an
/// element of what they iterate.
#[test]
fn iteration_binds_each_element() {
    let src = "\
package Foo; sub new { bless {}, shift } sub name { 'n' }
package main;
my @xs = (Foo->new, Foo->new);
my $r = [1, 2];
my $h = { items => [Foo->new] };
for my $x (@xs) {
    $x;
}
for my $n (@$r) {
    $n;
}
for my $i (@{ $h->{items} }) {
    $i;
}
for (@xs) {
    $_;
}
my @m = map { $_ } @xs;
my @s = sort { $a; $b } @$r;
";
    let fa = build_fa(src);
    let at = |v: &str, row: usize, col: usize| {
        fa.inferred_type_via_bag(v, Point::new(row, col)).as_ref().map_or_else(|| "-".into(), format_type_shape)
    };
    assert_eq!(at("$x", 6, 4), "Foo");
    assert_eq!(at("$n", 9, 4), "Numeric");
    assert_eq!(at("$i", 12, 4), "Foo");
    assert_eq!(at("$_", 15, 4), "Foo");
    assert_eq!(at("$_", 17, 15), "Foo");
    assert_eq!(at("$a", 18, 16), "Numeric");
    assert_eq!(at("$b", 18, 19), "Numeric");
}

/// A write to a part of a variable is a step in the place's history: the
/// join the CFG mints past a branch or loop holding it folds the arms
/// (`docs/adr/sequence-types.md` §Writes).
#[test]
fn part_writes_join_past_the_construct_holding_them() {
    let src = "\
package User; sub new { bless {}, shift }
package main;
my $x = shift;
my $c = { host => 'db' };
$c->{port} = 5432 if $x;
my $port = $c->{port};
my $d = { host => 'db' };
$d->{host} = User->new if $x;
my $host = $d->{host};
my $t = [1, 'a'];
$t->[0] = User->new if $x;
my $t0 = $t->[0];
my $e = { host => 'db' };
if ($x) { $e->{u} = User->new } else { $e->{u} = 'anon' }
my $u = $e->{u};
my @q;
for my $i (1..3) { push @q, User->new }
my $q1 = $q[1];
my @p = (1, 'a', User->new);
shift @p;
my $p0 = $p[0];
pop @p;
my $n = @p;
";
    let fa = build_fa(src);
    let got: Vec<String> = ["$port", "$host", "$t0", "$u", "$q1", "$p0", "@p"].iter().map(|v| at(&fa, v, 23)).collect();
    assert_eq!(got, ["Hopefully<Numeric>", "User|'db'", "Numeric|User", "User|'anon'", "Hopefully<User>", "'a'", "Sequence<'a'>"]);
}


/// An end edit through a reference or below an element writes the list
/// it reaches: `push @{ $h->{items} }, v`, `push @$r, v`, `shift @$r`.
#[test]
fn end_edits_reach_lists_through_references() {
    let src = "\
package User; sub new { bless {}, shift }
package main;
my $h = { items => [User->new] };
push @{ $h->{items} }, 'x';
push $h->{items}->@*, 1;
my $r = [1];
push @$r, 'a';
shift @$r;
my $first = $r->[0];
my $item = $h->{items}[1];
";
    let fa = build_fa(src);
    let got: Vec<String> = ["$h", "$first", "$item"].iter().map(|v| at(&fa, v, 10)).collect();
    assert_eq!(got, ["{ items: Sequence<User, 'x', Numeric> }", "'a'", "'x'"]);
}

/// A loop inside a loop solves its passes inside the outer loop's: a write
/// in the inner one grows what the outer pass holds so far, and reaches a
/// read past both.
#[test]
fn a_write_in_a_nested_loop_reaches_past_both_loops() {
    let src = "\
package main;
my ($k, $j) = @_;
my %data;
while ($k) { while ($j) { $data{x} = 1; } }
my $n = $data{NEW};
";
    let fa = build_fa(src);
    assert_eq!(at(&fa, "%data", 4), "{ x?: Numeric }");
}

/// A push under a branch, or in a loop of its own, inside a loop is run
/// by every pass of that loop: the list past it has any number of the
/// values pushed, whichever construct stands between the push and the
/// loop's head.
#[test]
fn a_push_under_a_construct_in_a_loop_grows_each_pass() {
    let src = "\
package main;
my ($c, $sth, $x) = @_;
my @a; while ($c) { if ($c) { push @a, 1; } }
my @b; for my $i (@$c) { push @b, 1 if $i; }
my @d; while ($c) { push @d, 1; }
my @e; while (my $raw = $sth->fetchrow_arrayref) { if ($raw->[2] eq 'x') { push(@e, $raw->[4]); } }
my @g; while ($c) { if ($c) { push @g, 1; } else { push @g, 'a'; } }
my @h; while ($c) { while ($c) { push @h, 1; } }
my @i; while ($c) { if ($c) { if ($c) { push @i, 1; } } }
my @j; while ($c) { unless ($c) { next; } push @j, 1; }
my @k; push @k, $x->[4];
my $n = 1;
";
    let fa = build_fa(src);
    let got: Vec<String> = ["@a", "@b", "@d", "@e", "@g", "@h", "@i", "@j", "@k"].iter().map(|v| at(&fa, v, 11)).collect();
    assert_eq!(
        got,
        [
            "Sequence<Numeric…>",
            "Sequence<Numeric…>",
            "Sequence<Numeric…>",
            "Sequence<unknown…>",
            "Sequence<Numeric|'a'…>",
            "Sequence<Numeric…>",
            "Sequence<Numeric…>",
            "Sequence<Numeric…>",
            "Sequence<unknown>",
        ]
    );
}

/// A slot's writes run in any order, any number of times: a push onto the
/// list a constructor left there holds any number of the values pushed,
/// read from the method that pushes or from another.
#[test]
fn a_push_onto_a_slot_holds_any_number_of_values() {
    let src = "\
package H;
sub new { my $c = shift; return bless { list => [], seen => [] }, $c }
sub add { my ($self, $x) = @_; push @{$self->{list}}, H->new; push @{$self->{seen}}, $x; my $z = $self->{list};
  return $self }
sub first { my $self = shift; my $l = $self->{list}; my $k = $self->{list}[1]; my $s = $self->{seen}; my $u = $self->{seen}[0];
  return }
";
    let fa = build_fa(src);
    assert_eq!(at(&fa, "$z", 3), "Sequence<(H|…)…>");
    let got: Vec<String> = ["$l", "$k", "$s", "$u"].iter().map(|v| at(&fa, v, 5)).collect();
    assert_eq!(got, ["Sequence<(H|…)…>|…", "H|…", "ArrayRef|…", "unknown"]);
}

/// An element read off a value that may be one of several lists reads
/// each: where one holds the position with nothing typing it, the others'
/// answers are not the whole, so a list that lacks it proves no undef.
#[test]
fn an_untyped_element_on_one_arm_opens_the_read() {
    let src = "\
package H; sub new { bless {}, shift }
package main;
my ($c, $x) = @_;
my @f; if ($c) { push @f, $x } my $k = $f[0];
my $g = []; if ($c) { $g = [$x] } my $j = $g->[0];
my $t = []; if ($c) { $t = [H->new] } my $i = $t->[0];
my $n = 1;
";
    let fa = build_fa(src);
    let got: Vec<String> = ["$k", "$j", "$i"].iter().map(|v| at(&fa, v, 7)).collect();
    // `$x` is read past the arguments (`@_` has no call site), so it may be
    // missing: the top of a read.
    assert_eq!(got, ["unknown", "unknown", "Hopefully<H>"]);
}

/// A rest slot that is open ends in its own `…`: it is grouped, so the
/// rest's mark reads apart from it.
#[test]
fn an_open_rest_slot_is_grouped() {
    use crate::model::file_analysis::{Held, ListForm, Seq};
    let open = InferredType::Open(Box::new(InferredType::Numeric), Beside::Anything);
    let seq = Seq::new(vec![Held::new(InferredType::String)], vec![Held::new(open)], ListForm::Values, false);
    assert_eq!(format_type_shape(&InferredType::Sequence(seq)), "Sequence<String, (Numeric|…)…>");
}

#[test]
fn a_reference_declared_in_a_gate_calls_arguments_builds() {
    // A gate call is emitted after the walk, with no scope stack.
    let fa = build_fa("use Text::CSV qw(csv);\nmy $rows = csv(in => 'x', keep_headers => \\my @headers);\nmy $n = 1;\n");
    assert_eq!(at(&fa, "$n", 3), "Numeric");
}

/// A ternary assigned to an array is read as the array reads any value:
/// each arm's values, a lone value a list of one.
#[test]
fn a_ternary_assigned_to_an_array_is_each_arms_values() {
    let fa = build_fa("my ($c) = @_;\nmy @t = $c ? (1) : (1, 2);\nmy $n = 1;\n");
    assert_eq!(at(&fa, "@t", 2), "Sequence<Numeric>|Sequence<Numeric, Numeric>");
}

/// A write lands on whichever list the place holds: past a branch that
/// left two, each grows.
#[test]
fn a_push_lands_on_every_list_the_place_may_hold() {
    let src = "\
package main;
my ($c) = @_;
my @a; if ($c) { push @a, 1; } push @a, 'a';
my @b; if ($c) { push @b, 1; } else { push @b, 2, 3; } push @b, 'a';
my @u = $c ? (1) : (1, 2); push @u, 'a';
my $n = 1;
";
    let fa = build_fa(src);
    let got: Vec<String> = ["@a", "@b", "@u"].iter().map(|v| at(&fa, v, 6)).collect();
    assert_eq!(
        got,
        [
            "Sequence<Numeric, 'a'>|Sequence<'a'>",
            "Sequence<Numeric, Numeric, 'a'>|Sequence<Numeric, 'a'>",
            "Sequence<Numeric, Numeric, 'a'>|Sequence<Numeric, 'a'>",
        ]
    );
}

/// Callbacks writing parts of a place another callback reads: nothing says
/// which runs first, so the reader reads the place open (`EntryOpen`).
const CALLBACKS: &str = "\
package Foo; sub new { bless {}, shift } sub bar { 1 }
package main;
my @q;
my $first = sub {
    my $f = $q[0];
    my $n = scalar @q;
};
my $add = sub { push @q, Foo->new };
my @w;
my $later = sub {
    my $g = $w[0];
};
$w[0] = Foo->new;
my $t = Foo->new;
my $log = sub {
    push $t->{log}->@*, 1;
    my $u = $t;
};
";

#[test]
fn a_part_another_callback_writes_reads_open() {
    let fa = build_fa(CALLBACKS);
    // Not `Undef`: the empty list it was made with may have grown.
    assert_eq!(at(&fa, "$f", 5), "unknown");
    // A part written past the making, outside any callback, is an arm.
    assert_eq!(at(&fa, "$g", 11), "Hopefully<Foo>");
    // Opening a part keeps the class.
    assert_eq!(at(&fa, "$u", 17), "Foo");
}

/// One object: a pair, a hash and an empty list written in `new`, read in
/// `f` (row 6), beside a package hash and a list written where it is read.
const STORED: &str = "\
package H;
sub new { my $c = shift; return bless { pair => [1, 'a'], conf => { a => 1, db => { x => 1 } }, none => [] }, $c }
our %G = (a => 1);
sub pair { my $self = shift; return $self->{pair} }
sub all { my $self = shift; return @{ $self->{pair} } }
sub f { my $self = shift;
my $p = $self->{pair}; my $first = $p->[0]; my $past = $p->[5]; my $last = $p->[-1]; my $before = $self->{pair}[-2];
my $none_last = $self->{none}[-1]; my $none_first = $self->{none}[0];
my ($a, $b, $c) = @{ $self->{pair} }; my ($d, @rest) = @{ $self->{none} };
my $h = $self->{conf}; my $db = $h->{db}; my $g = \\%G;
my $got = $self->pair; my $got_past = $got->[5];
my $spare = 1;
my @l = (1); my $l3 = $l[3];
return }
";

#[test]
fn a_list_read_out_of_a_slot_is_open_past_what_was_written() {
    let fa = build_fa(STORED);
    // The slot is open, and a use as a list meets its `…` with any list.
    assert_eq!(at(&fa, "$p", 13), "Sequence<(Numeric|'a'|…)…>");
    assert_eq!(at(&fa, "$first", 13), "Numeric|'a'|…");
    assert_eq!(at(&fa, "$past", 13), "Numeric|'a'|…");
    assert_eq!(at(&fa, "$none_first", 13), "unknown");
    // The same list written in the sub that reads it is all there is.
    assert_eq!(at(&fa, "$l3", 13), "Undef");
}

#[test]
fn an_index_from_the_end_of_an_open_list_is_not_the_last_written_slot() {
    let fa = build_fa(STORED);
    assert_eq!(at(&fa, "$last", 13), "Numeric|'a'|…");
    assert_eq!(at(&fa, "$before", 13), "Numeric|'a'|…");
    assert_eq!(at(&fa, "$none_last", 13), "unknown");
}

#[test]
fn targets_past_an_open_list_are_untyped() {
    let fa = build_fa(STORED);
    assert_eq!((at(&fa, "$a", 13), at(&fa, "$b", 13), at(&fa, "$c", 13)), ("Numeric|'a'|…".into(), "Numeric|'a'|…".into(), "Numeric|'a'|…".into()));
    assert_eq!(at(&fa, "$d", 13), "unknown");
    assert_eq!(at(&fa, "@rest", 13), "Sequence<unknown…>");
}

#[test]
fn an_open_list_gives_any_number_of_values() {
    let fa = build_fa(STORED);
    assert_eq!(fa.sub_return_type_at_arity("all", None).expect("typed").list_values(), ListValues::Any);
}

#[test]
fn openness_travels_with_the_value_read_out() {
    let fa = build_fa(STORED);
    // `$db` and `$h->{db}` hold one hash and nothing else takes it: what
    // `db` holds stays as written, open only as the slot's value is.
    assert_eq!(at(&fa, "$h", 13), "{ a?: Numeric|…, db?: { x: Numeric }|…, … }");
    // A part of an open value is opened where it is read.
    assert_eq!(at(&fa, "$db", 13), "{ x?: Numeric|…, … }|…");
    // A package variable is open past the sub's entry, as well as inside.
    assert_eq!(at(&fa, "%G", 13), "{ a?: Numeric|…, … }|…");
    // A getter returns what the slot holds, open as the slot is.
    assert_eq!(at(&fa, "$got", 13), "Sequence<(Numeric|'a'|…)…>");
    assert_eq!(at(&fa, "$got_past", 13), "Numeric|'a'|…");
}

/// Writes through values read out of an object's storage: an accessor's
/// result, a slot alias, a slot read off `shift`; read in `r` (row 11).
const THROUGH: &str = "\
package Item; sub new { bless {}, shift }
package Cart;
use Mojo::Base -base;
has items => sub { [] };
has conf => sub { { a => 1 } };
has kept => sub { [] };
sub add { my $self = shift; push @{ $self->items }, Item->new; $self->conf->{b} = Item->new; }
sub alias { my $self = shift; my $h = $self->{area}; $h->{typo} = Item->new; my $l = $self->{lines}; push @$l, Item->new; }
sub moved { my $self = shift; my $k = $self->{kept}; $k = []; push @$k, Item->new; }
sub off { shift->{deep}{x} = Item->new }
sub r { my $self = shift;
my $i = $self->items->[0]; my $c = $self->conf; my $t = $self->{area}{typo}; my $n = $self->{lines}[0]; my $kept = $self->kept->[0]; my $x = $self->{deep}{x};
return }
";

#[test]
fn a_write_through_an_accessors_result_lands_on_its_slot() {
    let fa = build_fa(THROUGH);
    assert_eq!(at(&fa, "$i", 12), "Item|…");
    assert_eq!(at(&fa, "$c", 12), "{ a?: Numeric|…, b?: Item|…, … }|…");
}

#[test]
fn a_write_through_a_slot_alias_lands_on_the_slot() {
    let fa = build_fa(THROUGH);
    assert_eq!(at(&fa, "$t", 12), "Item|…");
    assert_eq!(at(&fa, "$n", 12), "Item|…");
    assert_eq!(at(&fa, "$x", 12), "Item|…");
}

#[test]
fn a_reassigned_alias_writes_nothing_back() {
    let fa = build_fa(THROUGH);
    assert_eq!(at(&fa, "$kept", 12), "unknown");
}

#[test]
fn a_list_assignment_into_an_accessors_slot_builds() {
    // The list binder records its element writes after the walk.
    let fa = build_fa("package C; sub new { bless {}, shift } sub stash { $_[0]{s} //= {} }\nsub f { my $c = shift; (my $u, $c->stash->{back}) = (1, 2); $u }\n");
    assert!(fa.symbols().iter().any(|s| s.name == "f"));
}

/// A read inside a recursion answers the same asked first or after the
/// recursion has been solved under one memo: what the memo keeps from the
/// passes is the fixed point's, never the first pass's.
#[test]
fn a_read_inside_a_solved_recursion_is_its_fixed_points() {
    let src = "\
package W;
sub new { bless {}, shift }
sub walk { my ($s, $d) = @_; return ('leaf', $s) unless $d; my @r = $s->walk($d - 1); my $first = $r[0]; my $second = $r[1];
  return ($first, $s, $second) }
1;
";
    let fa = build_fa(src);
    let fresh = (at(&fa, "$first", 3), at(&fa, "$second", 3));
    let _scope = crate::model::witnesses::FoldMemoScope::enter();
    let _ = fa.sub_return_type_at_arity("walk", None);
    assert_eq!((at(&fa, "$first", 3), at(&fa, "$second", 3)), fresh);
    // Every list the recursion returns has a first value: a string.
    assert_eq!(fresh.0, "'leaf'");
}

/// A sub's return is one question whoever asks: in a framework's package,
/// a call read through a variable and one read as an expression share the
/// entry.
#[test]
fn a_subs_return_is_one_memo_entry_whoever_asks() {
    use crate::model::witnesses::{fold_memo_entries, WitnessAttachment};
    let src = "\
package Tree;
use Moo;
sub parse { my ($self, $t) = @_; return ('leaf', $t) }
sub top { my ($self, $t) = @_; return [ $self->parse($t) ] }
sub inner { my ($self, $t) = @_; my @right = $self->parse($t);
  return \\@right }
1;
";
    let fa = build_fa(src);
    assert_eq!(fa.package_framework("Tree"), Some(crate::model::witnesses::FrameworkFact::Moo));
    let parse = fa.symbols().iter().position(|s| s.name == "parse").expect("the sub");
    let entry = WitnessAttachment::Symbol(crate::model::file_analysis::SymbolId(parse as u32));
    let _scope = crate::model::witnesses::FoldMemoScope::enter();
    assert!(fa.sub_return_type_at_arity("top", None).is_some());
    let asked_once = fold_memo_entries(&entry);
    assert!(asked_once > 0, "the memo holds the sub's return");
    assert_ne!(at(&fa, "@right", 5), "-");
    assert_eq!(fold_memo_entries(&entry), asked_once, "a second asker filed the same question again");
}

/// A loop head entered holding two lists merges them with each pass's
/// append as it does one list.
#[test]
fn a_head_entered_with_two_lists_settles_as_one() {
    use crate::model::witnesses::ReadPoint;
    let src = "\
package main;
my ($c) = @_;
my @u = $c ? (1) : (1, 2); while ($c) { push @u, 'a' }
my @s = (1); while ($c) { push @s, 'a' }
my $n = 1;
";
    let fa = build_fa(src);
    let ask = |var: &str| {
        let t = fa.inferred_type_via_bag_ctx(var, ReadPoint::position(Point::new(4, 0)), None);
        t.as_ref().map(format_type_shape)
    };
    let two = ask("@u");
    let one = ask("@s");
    assert_eq!(two.as_deref(), Some("Sequence<Numeric, Numeric|'a'…>"));
    assert_eq!(one.as_deref(), Some("Sequence<Numeric, 'a'…>"));
}

const TAKES: &str = "\
my @q = ('tea', 2);
my $word = shift @q;
my @r = ('tea', 2);
my $last = pop(@r);
my @s = (1, 2);
my $n = @s;
my $m = scalar @s;
print \"@s\";
";

#[test]
fn shift_and_pop_give_the_slot_they_take() {
    // The take reads the list as it stood before its own edit.
    let fa = build_fa(TAKES);
    assert_eq!(at(&fa, "$word", 8), "'tea'");
    assert_eq!(at(&fa, "$last", 8), "Numeric");
}

#[test]
fn a_list_read_as_one_value_is_its_count() {
    let fa = build_fa(TAKES);
    assert_eq!(at(&fa, "$n", 8), "Numeric");
    assert_eq!(at(&fa, "$m", 8), "Numeric");
}

/// Entries nothing types: one whose syntax can give a list (a call, an
/// array, a deref, a slice by a list of keys) leaves every position after it
/// unknown; one whose syntax gives one value still counts as one.
const UNTYPED_ENTRIES: &str = "\
package User; sub new { bless {}, shift } sub name { 'n' }
package main;
sub f { my ($n, $o, $cb, $h, $s, $one) = @_;
my ($a, $b, $c) = (@$n, User->new);
my @m = ($o->list, User->new); my $m2 = $m[2];
my @k = ($cb->(), User->new); my $k2 = $k[2];
my @e = (ext_fn(), User->new); my $e2 = $e[2];
my @sl = (@$h{@$n}, User->new); my $sl2 = $sl[2];
my @pd = ($n->@*, User->new); my $pd2 = $pd[2];
my @sp = (split(/,/, $s), User->new); my $sp2 = $sp[2];
my @lt = (localtime(), User->new); my $lt2 = $lt[2];
our @G; my @g = (@G, User->new); my $g2 = $g[2];
my $r = [ @$n ]; my $r3 = $r->[3];
my @one = ($one, User->new); my $one1 = $one[1]; my $one2 = $one[2];
my @el = ($h->{x}, $n->[0], 'lit', -$one, User->new); my $el4 = $el[4];
my @sh = (shift, User->new); my $sh1 = $sh[1];
return }
";

#[test]
fn an_untyped_entry_that_can_give_a_list_opens_the_positions_after_it() {
    let fa = build_fa(UNTYPED_ENTRIES);
    let row = 16;
    for var in ["$c", "$m2", "$k2", "$e2", "$sl2", "$pd2", "$lt2", "$g2"] {
        assert_eq!(at(&fa, var, row), "User|…", "{var}");
    }
    // What `split` gives is any number of strings.
    assert_eq!(at(&fa, "$sp2", row), "Hopefully<String|User>");
    assert_eq!(at(&fa, "@m", row), "Sequence<unknown, (User|…)…>");
    assert_eq!(at(&fa, "$r", row), "ArrayRef");
    assert_eq!(at(&fa, "$r3", row), "unknown");
}

#[test]
fn an_untyped_entry_that_gives_one_value_counts_as_one() {
    let fa = build_fa(UNTYPED_ENTRIES);
    let row = 16;
    assert_eq!(at(&fa, "@one", row), "Sequence<unknown, User>");
    assert_eq!(at(&fa, "$one1", row), "User");
    assert_eq!(at(&fa, "$one2", row), "Undef");
    assert_eq!(at(&fa, "$el4", row), "User");
    assert_eq!(at(&fa, "$sh1", row), "User");
}

#[test]
fn an_autoquoted_bareword_gives_one_value_by_its_syntax() {
    let src = "my @l = (key => 1, -flag => 2);";
    let mut parser = crate::build::builder::create_parser();
    let tree = parser.parse(src, None).expect("parse");
    for word in ["key", "-flag"] {
        let at = src.find(word).unwrap();
        let node = tree.root_node().named_descendant_for_byte_range(at, at + word.len()).unwrap();
        assert_eq!(node.utf8_text(src.as_bytes()).unwrap(), word);
        assert_eq!(crate::cst::entry_gives(node, &|_| None), crate::model::file_analysis::EntryGives::One, "{word}");
    }
}

#[test]
fn a_long_list_counts_the_slots_it_leaves_out() {
    let fa = build_fa("my ($n) = @_;\nmy $t = [1, 2, 3, 4, 5, 6];\nmy $o = [1, 2, 3, 4, 5, @$n];\nmy $z = 1;\n");
    assert_eq!(at(&fa, "$t", 3), "Sequence<Numeric, Numeric, Numeric, Numeric, 2 more>");
    assert_eq!(at(&fa, "$o", 3), "Sequence<Numeric, Numeric, Numeric, Numeric, 2 more…>");
}

/// A call nothing types is one value by guess: what follows it stands at
/// the position it is written at, open, in every kind of list.
const UNKNOWN_CALLS: &str = "\
package User; sub new { bless {}, shift }
package main;
sub second { my ($a, $b) = @_; return $b }
sub third { return $_[2] }
sub half { my ($n) = @_; return $n ? 1 : mystery() }
sub f { my ($n, $x, $y, $o) = @_;
my $m = [mystery(), 3, 'a']; my $m1 = $m->[1]; my $m2 = $m->[2]; my $m3 = $m->[3];
my ($p, $q) = (mystery(), 3);
my ($t, @rest) = ($o->list, 3, 'a');
my %into; ($into{a}, $into{b}) = (mystery(), 3); my $ib = $into{b};
my ($g, $h) = map half($_), $x, $y;
my $arg = second(mystery(), 3); my $third = third($o->list, 3, 'a');
my @push; push @push, mystery(), 3; my $push1 = $push[1];
my @un = ('a'); unshift @un, mystery(), 3; my $un1 = $un[1];
my $r = {}; push @{$r->{k}}, mystery(), 3; my $r1 = $r->{k}[1];
my @tern = ($n ? mystery() : 3, 'a'); my $tern1 = $tern[1];
my @one = (half(1), 3); my $one1 = $one[1];
my @long = (@$n, mystery(), 5); my $long1 = $long[1];
my %pairs = (a => mystery(), b => 1); my $pb = $pairs{b};
return }
";

#[test]
fn an_unknown_call_is_guessed_one_value_and_opens_what_follows() {
    let fa = build_fa(UNKNOWN_CALLS);
    for (var, reads) in [
        ("$m1", "Numeric|…"),
        ("$m2", "'a'|…"),
        // the call may give more, so the last value may stand past its place
        ("$m3", "'a'|…"),
        ("$q", "Numeric|…"),
        ("$ib", "Numeric|…"),
        ("$h", "Numeric|…"),
        ("$arg", "Numeric|…"),
        ("$third", "'a'|…"),
        ("$push1", "Numeric|…"),
        // what `unshift` puts in front is a list of its own, of unknown
        // length, so the value after it may stand anywhere
        ("$un1", "Numeric|'a'|…"),
        ("$r1", "Numeric|…"),
        ("$tern1", "'a'|…"),
        ("$one1", "Numeric|…"),
        // a list before it already leaves no position known
        ("$long1", "Numeric|…"),
        // a pair's value is one value where it is written
        ("$pb", "Numeric"),
    ] {
        assert_eq!(at(&fa, var, 19), reads, "{var}");
    }
}

/// A call whose result is known gives the values it gives.
#[test]
fn a_known_call_is_counted_exactly() {
    let fa = build_fa(
        "sub two { return (1, 'x') }\nsub none { return () }\nsub ref2 { return [1, 2] }\nsub second { my ($a, $b) = @_; return $b }\nsub f {\n\
         my ($r, $s) = (two(), 3);\nmy ($t, $u) = (ref2(), 3);\nmy ($v, $w) = (none(), 3, 'a');\nmy $arg = second(two(), 3);\n\
         my @p; push @p, two(), 3; my $p2 = $p[2];\nmy @d = (two(), 3); my $past = $d[3];\nmy $h = {}; push @{$h->{k}}, two(); my $h1 = $h->{k}[1];\nreturn }\n",
    );
    for (var, reads) in [("$s", "'x'"), ("$u", "Numeric"), ("$v", "Numeric"), ("$w", "'a'"), ("$arg", "'x'"), ("$p2", "Numeric"), ("$past", "Undef"), ("$h1", "'x'")] {
        assert_eq!(at(&fa, var, 12), reads, "{var}");
    }
}

/// A group `x` repeats gives its values again where it stands among others;
/// a string it repeats is one value.
#[test]
fn a_repeated_group_splices_where_it_is_written() {
    let fa = build_fa(
        "sub f {\nmy @r = (0, ('q') x 3, 1); my $r1 = $r[1]; my $r4 = $r[4]; my $r5 = $r[5];\n\
         my @w = (0, qw(q) x 2, 1); my $w1 = $w[1]; my $w3 = $w[3];\nmy @s = (0, 'q' x 3, 1); my $s1 = $s[1]; my $s2 = $s[2];\n\
         my @g = (0, (('q')) x 2); my $g2 = $g[2];\nmy @t = (0, ($_[0] ? ('q') x 2 : 'q'), 1); my $t1 = $t[1];\nreturn }\n",
    );
    for (var, reads) in [("$r1", "'q'"), ("$r4", "Numeric"), ("$r5", "Undef"), ("$w1", "'q'"), ("$w3", "Numeric"), ("$s1", "String"), ("$s2", "Numeric"), ("$g2", "'q'"), ("$t1", "'q'")] {
        assert_eq!(at(&fa, var, 6), reads, "{var}");
    }
}

/// The guess is added to what a call is known to give and does not replace
/// it: `(two_or(), 3)` holds at 1 the 'x' of `(1, 'x')` or the 3 after one
/// value.
#[test]
fn a_guess_stands_beside_the_list_a_call_may_give() {
    let fa = build_fa("sub two_or { return $_[0] ? (1, 'x') : mystery() }\nsub f { my ($n) = @_;\nmy @l = (two_or($n), 3); my $l1 = $l[1];\nreturn }\n");
    assert_eq!(at(&fa, "$l1", 3), "Numeric|'x'|…");
}

/// `(@a, 3)` has a first value whatever `@a` holds, and no more for sure.
#[test]
fn a_value_after_an_unmeasured_list_makes_the_first_position_certain() {
    let fa = build_fa("sub f { my ($n) = @_;\nmy @a = map { \"x$_\" } @$n; my @l = (@a, 3); my $l0 = $l[0]; my $l1 = $l[1];\nreturn }\n");
    assert_eq!(at(&fa, "$l0", 2), "Numeric|String");
    assert_eq!(at(&fa, "$l1", 2), "Hopefully<Numeric|String>");
}

/// A list pushed its own values inside the loop that reads it, then read as
/// an entry of another list. The loop is asked first, so the second list is
/// laid out over a push that is already solved.
#[test]
fn a_push_of_a_value_still_being_solved_is_solved_with_it() {
    let src = "package P;\nsub i { my $self = shift;\n $self->{P} = ['lib', $self->{B}];\n my (@p) = @{$self->{P}};\n foreach my $q (@p) {\n push @{$self->{P}}, $q;\n }\n my @z = (1, @{$self->{P}});\n my $z1 = $z[1];\n return }\n";
    let fa = build_fa(src);
    assert_eq!(at(&fa, "$q", 5), "'lib'|…");
    assert_eq!(at(&fa, "$z1", 9), "'lib'|…");
}

/// An array or hash is its values, whatever stood in it before a write: a
/// global nothing else is known of, one another file may have filled, an
/// array handed out before the write. Only a scalar or an element is made a
/// reference.
#[test]
fn a_write_into_an_array_or_hash_leaves_its_values() {
    let cases = [
        ("push @g, 'x'; my ($v) = @g;", "$v", "'x'|…"),
        ("push @main::g, 'x'; my ($v) = @main::g;", "$v", "'x'|…"),
        ("unshift @g, 'x'; my ($v) = @g;", "$v", "'x'|…"),
        ("$g[0] = 'x'; my ($v) = @g;", "$v", "'x'|…"),
        ("$g[3] = 'x'; my ($v) = @g;", "$v", "'x'|…"),
        ("$g[0]{k} = 'x'; my ($v) = @g;", "$v", "{ k?: 'x'|…, … }|…"),
        ("$h{b} = 'x'; my @l = %h;", "@l", "Sequence<(Hopefully<String|…>)…>"),
        ("$h{b}{c} = 'x'; my ($v) = values %h;", "$v", "{ c?: 'x'|…, … }|…"),
        ("push @g, 'x'; my $r = \\@g; my $v = $r->[0];", "$v", "'x'|…"),
        ("push @g, 'x'; my $v; for my $p (@g) { $p =~ s/a/b/; $v = $p }", "$v", "String|…"),
        ("my @l = (1); ext(\\@l); @l = ext() if $h; push @l, 'x'; my $v = [@l];", "$v", "Sequence<(Numeric|'x'|…)…>"),
        // What a write makes below the array, or through a scalar, is a
        // reference still.
        ("push @{ $g[0] }, 'x'; my $v = $g[0];", "$v", "Sequence<('x'|…)…>"),
        ("push @$s, 'x'; my ($v) = $s;", "$v", "Sequence<('x'|…)…>"),
    ];
    for (code, var, want) in cases {
        let fa = build_fa(&format!("our (@g, %h, $s);\nsub f {{ {code}\nreturn }}\n1;\n"));
        assert_eq!(at(&fa, var, 2), want, "{code}");
    }
}
