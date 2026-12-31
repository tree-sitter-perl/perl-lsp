//! The operations that make a list or hash from others (the Operations
//! tab of the array-types design): concatenation and spread, keyed merge,
//! list/hash conversion, `map`/`grep`/`sort`/`reverse`, `keys`/`values`/
//! `each`, references and dereferences.

use super::*;

/// What `f` returns, as a hover writes it.
fn returns(subs: &str, f: &str) -> String {
    let fa = build_fa(&format!("package Q;\nsub new {{ bless {{}}, shift }}\n{subs}\n1;\n"));
    let t = fa.sub_return_type_at_arity(f, None).unwrap_or_else(|| panic!("`{f}` has no return type"));
    fa.render_type(&t)
}

#[test]
fn concatenation_measures_each_part() {
    let src = "sub f { my @a = (1, 'a'); my @b = (Q->new); my @c = (@a, @b); return @c }";
    assert_eq!(returns(src, "f"), "Sequence<Numeric, 'a', Q>");
}

#[test]
fn a_keyed_merge_takes_later_keys_over_earlier() {
    let src = "sub f { my %d = (a => 1, k => 2); my %h = (%d, k => 'x'); return %h }";
    assert_eq!(returns(src, "f"), "{ a: Numeric, k: 'x' }");
}

#[test]
fn a_pair_list_and_a_hash_convert_both_ways() {
    let src = "\
sub to_list { my %h = (a => 1); my @l = %h; return @l }
sub to_hash { my @l = (a => 1, b => 'x'); my %h = @l; my $v = $h{zz}; return $v }
sub one { my @l = 'x'; return @l }";
    assert_eq!(returns(src, "to_list"), "Sequence<String, Numeric…>");
    // The list names its keys, and `zz` is none of them.
    assert_eq!(returns(src, "to_hash"), "Undef");
    assert_eq!(returns(src, "one"), "Sequence<'x'>");
}

/// A sub of a class may be called on one of its objects, so the first
/// argument is guessed to be one. In `my (%args) = @_` it stands where a key
/// does, and says nothing of what a key holds.
#[test]
fn the_front_argument_of_a_hash_of_arguments_is_a_key() {
    let src = "\
sub f { my (%args) = @_; my $v = $args{c}; return $v }
sub front { my (@args) = @_; my $v = $args[0]; return $v }";
    let fa = build_fa(&format!("package Q;\nsub new {{ bless {{}}, shift }}\n{src}\n1;\n"));
    let of = |f| fa.sub_return_type_at_arity(f, None).map(|t| fa.render_type(&t));
    assert_eq!(of("front").as_deref(), Some("Q"));
    assert_eq!(of("f").as_deref(), Some("unknown"));
}

#[test]
fn map_gives_each_pass_per_element() {
    let src = "\
sub ids { my @us = (Q->new, Q->new); my @r = map { $_->new } @us; return @r }
sub pairs { my @xs = ('a'); my @m = map { ($_, 1) } @xs; return @m }
sub block { my @xs = (1, 2); my @m = map { $_ * 2 } @xs; return @m }
sub expr { my @xs = (1, 2); my @m = map $_ * 2, @xs; return @m }
sub seen { my @xs = ('a', 'b'); my %s = map { $_ => 1 } @xs; my $v = $s{q}; return $v }
sub deref { my $r = [1, 2]; my @m = map { 'x' } @$r; return @m }";
    assert_eq!(returns(src, "ids"), "Sequence<Q, Q>");
    assert_eq!(returns(src, "pairs"), "Sequence<'a', Numeric>");
    assert_eq!(returns(src, "block"), "Sequence<Numeric, Numeric>");
    // Its `$_` reads untyped (TODO(expression-pass-topic)), so may be an object.
    assert_eq!(returns(src, "expr"), "Sequence<Numeric|…, Numeric|…>");
    assert_eq!(returns(src, "seen"), "Hopefully<Numeric>");
    assert_eq!(returns(src, "deref"), "Sequence<'x', 'x'>");
}

#[test]
fn grep_sort_and_reverse_keep_the_elements() {
    let src = "\
sub greps { my @xs = (1, 2); my @r = grep { $_ } @xs; return @r }
sub sorts { my @xs = (1, 'a'); my @r = sort @xs; return @r }
sub revs { my @xs = (1, 'a', Q->new); my @r = reverse @xs; return @r }";
    assert_eq!(returns(src, "greps"), "ArrayRef[Numeric]");
    assert_eq!(returns(src, "sorts"), "Sequence<Numeric|'a', Numeric|'a'>");
    assert_eq!(returns(src, "revs"), "Sequence<Q, 'a', Numeric>");
}

#[test]
fn grep_keeps_the_elements_its_test_passes() {
    let src = "\
sub isa { my @xs = (P->new, Q->new, 'x'); my @r = grep { ref($_) && $_->isa('Q') } @xs; return @r }
sub refs { my @xs = (P->new, Q->new, 'x'); my @r = grep { ref $_ } @xs; return @r }
sub first { my @xs = (P->new, Q->new); my ($r) = grep { $_->isa('Q') } @xs; return $r }
sub piped { my @xs = (P->new, Q->new); my @r = map { $_ } grep { $_->isa('Q') } @xs; return @r }
sub untyped { my ($xs) = @_; my @r = grep { $_->isa('Q') } @$xs; return @r }
sub counted { my @xs = (P->new, Q->new); my $n = grep { $_->isa('Q') } @xs; return $n }";
    assert_eq!(returns(src, "isa"), "ArrayRef[Q]");
    assert_eq!(returns(src, "refs"), "ArrayRef[P|Q]");
    assert_eq!(returns(src, "first"), "Hopefully<Q>");
    assert_eq!(returns(src, "piped"), "ArrayRef[Q]");
    assert_eq!(returns(src, "untyped"), "ArrayRef[Q]");
    assert_eq!(returns(src, "counted"), "Numeric");
}

#[test]
fn keys_values_and_each_view_a_container() {
    let src = "\
sub ks { my %h = (a => 1, b => 'x'); my @k = keys %h; return @k }
sub vs { my %h = (a => 1, b => 'x'); my @v = values %h; return @v }
sub ea { my %h = (a => 1); my ($k, $v) = each %h; return $v }
sub kref { my $h = { a => 1 }; my @k = keys %$h; return @k }
sub kl { my @l = (1, 2); my @k = keys @l; return @k }";
    assert_eq!(returns(src, "ks"), "Sequence<String, String>");
    assert_eq!(returns(src, "vs"), "Sequence<Numeric|'x', Numeric|'x'>");
    assert_eq!(returns(src, "ea"), "Numeric");
    assert_eq!(returns(src, "kref"), "Sequence<String>");
    assert_eq!(returns(src, "kl"), "Sequence<Numeric, Numeric>");
}

#[test]
fn a_reference_is_the_container_and_a_dereference_its_values() {
    let src = "\
sub rh { my %h = (a => 1); return \\%h }
sub rl { my @l = (1, 'x'); my $r = \\@l; return $r->[1] }
sub dl { my $r = [1, 'a']; my @l = @$r; return @l }
sub dl2 { my $r = [1, 'a']; my @l = $r->@*; return @l }";
    // Taking the reference hands the hash on: anything may be added.
    assert_eq!(returns(src, "rh"), "{ a: Numeric }");
    assert_eq!(returns(src, "rl"), "'x'|…");
    assert_eq!(returns(src, "dl"), "Sequence<Numeric, 'a'>");
    assert_eq!(returns(src, "dl2"), "Sequence<Numeric, 'a'>");
}

/// A computed list past 64 positions keeps those and a rest (pick 7), the
/// passes of a `map` as a repeated group; a written one keeps every slot.
#[test]
fn a_computed_list_past_its_room_folds_into_a_rest() {
    let many = (0..70).map(|_| "1").collect::<Vec<_>>().join(", ");
    let joined = format!("sub g {{ my @a = ({many}); my @b = (@a, 'x'); return @b }}");
    assert_eq!(returns(&joined, "g"), "Sequence<Numeric, Numeric, Numeric, Numeric, 61 more…>");
    let xs = (0..40).map(|_| "1").collect::<Vec<_>>().join(", ");
    let src = format!("sub f {{ my @xs = ({xs}); my @m = map {{ ($_, 'a') }} @xs; return @m }}");
    assert_eq!(returns(&src, "f"), "Sequence<Numeric, 'a', Numeric, 'a', 62 more…>");
}

/// A hash written in a branch stores the hash the list makes, so the join
/// after the branch is of hashes.
#[test]
fn a_hash_assigned_a_list_stores_the_hash() {
    let src = "sub f { my %h = (a => 1); if ($_[0]) { %h = (%h, b => 'x') } return \\%h }";
    assert_eq!(returns(src, "f"), "{ a: Numeric, b?: 'x' }");
}

/// `$a[N] = v` writes the slot of the named array.
#[test]
fn an_element_write_on_a_named_array_retypes_its_slot() {
    let src = "sub f { my @a = (1, 2); $a[0] = 'x'; return @a }";
    assert_eq!(returns(src, "f"), "Sequence<'x', Numeric>");
}

#[test]
fn unshift_and_splice_are_deltas() {
    let src = "\
sub u { my @a = (1); unshift @a, 'a', Q->new; return @a }
sub s { my @a = (1, 2); splice @a, 1, 0, 'x'; return @a }
sub t { my @a = (1, 2); splice @a, 1; return @a }";
    assert_eq!(returns(src, "u"), "Sequence<'a', Q, Numeric>");
    assert_eq!(returns(src, "s"), "Sequence<Numeric, Numeric|'x'…>");
    assert_eq!(returns(src, "t"), "Sequence<Numeric, Numeric…>");
}

#[test]
fn a_reversed_tuple_edits_from_its_front() {
    // An exact list is all prefix whichever way it was built, so `shift`
    // takes the first value `reverse` gave.
    let src = "\
sub z { my @r = reverse('a', 1); shift @r; my $z = $r[0]; return $z }
sub w { my @r = reverse('a', 1); shift @r; my $w = $r[1]; return $w }";
    assert_eq!(returns(src, "z"), "'a'");
    assert_eq!(returns(src, "w"), "Undef");
}

#[test]
fn a_range_is_one_value_per_step() {
    // Written whole-number ends give the length; any other end leaves it
    // unknown, so a read past the first is only hoped for.
    let src = "\
sub a { my @r = (1 .. 10); my $a = $r[9]; return $a }
sub b { my @r = (1 .. 10); my $b = $r[10]; return $b }
sub c { my ($n) = @_; my @r = (0 .. $n); my $c = $r[2]; return $c }
sub d { my @r = ('a' .. 'e'); my $d = $r[0]; return $d }";
    assert_eq!(returns(src, "a"), "Numeric");
    assert_eq!(returns(src, "b"), "Undef");
    assert_eq!(returns(src, "c"), "Hopefully<Numeric>");
    assert_eq!(returns(src, "d"), "Hopefully<String>");
}

#[test]
fn a_list_repeated_repeats_its_slots() {
    // `(LIST) x N` in a list repeats the slots; with no written count, or
    // past the cap, it is any of them, how many unknown. In scalar demand
    // it is the string repetition it always was.
    let src = "\
package Item; sub new { bless {}, shift }
package main;
sub a { my @w = (Item->new, 'x') x 2; my $a = $w[2]; return $a }
sub b { my @w = (Item->new) x 2; my $b = $w[2]; return $b }
sub c { my ($n) = @_; my @w = (Item->new) x $n; my $c = $w[0]; return $c }
sub d { my @w = (0) x 100; my $d = $w[99]; return $d }
sub e { my $e = ('-') x 3; return $e }
sub f { my @w = qw(a b) x 2; my $f = $w[3]; return $f }";
    assert_eq!(returns(src, "a"), "Item");
    assert_eq!(returns(src, "b"), "Undef");
    assert_eq!(returns(src, "c"), "Hopefully<Item>");
    assert_eq!(returns(src, "d"), "Hopefully<Numeric>");
    assert_eq!(returns(src, "e"), "String");
    assert_eq!(returns(src, "f"), "'b'");
}

/// `mid(7)` leaves `$more` unset: `count` still gets four values, the
/// missing one an undef, though how many `other()` gives is not known.
#[test]
fn an_argument_the_caller_left_out_is_passed_on_as_undef() {
    let subs = "sub count { my ($a, $b, $c, $d) = @_; return [$b, $c]; }\n\
                sub mid { my ($x, $more) = @_; return count(1, $more, $x, other()); }\n\
                sub top { return mid(7); }\n\
                sub top2 { return mid(7, 'a'); }";
    assert_eq!(returns(subs, "top"), "Sequence<Undef, Numeric>");
    assert_eq!(returns(subs, "top2"), "Sequence<'a', Numeric>");
}

/// A list copied or added from something nothing types has no known length:
/// no slot past it reads as undef, and none is dropped. Each want is perl's.
#[test]
fn a_list_nothing_types_has_no_known_length() {
    let holds = |body: &str| {
        let src = format!("package A; sub new {{ bless {{}}, shift }}\nsub f {{ my ($q) = @_; {body} }}\n");
        let fa = build_fa(&src);
        fa.sub_return_type_at_arity("f", None).as_ref().map_or_else(|| "-".into(), crate::model::file_analysis::format_type_shape)
    };
    for (body, want) in [
        ("my @l = @$q; return $l[3];", "unknown"),
        ("my @l = @{$q->{k}}; return $l[3];", "unknown"),
        ("my @l = $q->m; return $l[3];", "unknown"),
        ("my @l; push @l, @$q; return $l[3];", "unknown"),
        ("my @l; unshift @l, @$q; return $l[1];", "unknown"),
        ("my @l = (1); splice @l, 0, 1, @$q; return $l[1];", "unknown"),
        ("my @l = (1); splice @l, 1, 0, @$q; return $l[1];", "unknown"),
        ("my @l = (1); splice @l, 1, 0, @$q; return $l[0];", "Numeric"),
        ("my @l = (1); splice @l, $main::i, 0, @$q; return $l[1];", "Numeric|…"),
        ("my $l = ['a']; push @$l, @$q; return $l;", "Sequence<'a', unknown…>"),
        ("my $h = {}; push @{$h->{l}}, @$q; return $h->{l}[1];", "unknown"),
        // One value is one slot, whatever it is.
        ("my @l = $q; return $l[1];", "Undef"),
        ("my @l; push @l, $q; return $l[1];", "Undef"),
        ("my @l; push @l, A->new; return $l[1];", "Undef"),
        // A push into a missing list splices as one onto a standing list.
        ("my @k = (1, A->new); my $h = {}; push @{$h->{l}}, @k; return $h->{l}[1];", "A"),
        ("my @k = (1, A->new); my $h = {}; unshift @{$h->{a}{b}}, @k; return $h->{a}{b};", "Sequence<Numeric, A>"),
    ] {
        assert_eq!(holds(body), want, "{body}");
    }
}

/// A write in a loop's test runs on every pass, so the next pass's test
/// starts from what it left. Each want is perl's.
#[test]
fn a_loop_test_that_takes_from_a_list_takes_the_next_one_each_pass() {
    let src = "\
sub taken { my @q = (1, Q->new); my $r; while (my $k = shift @q) { $r = $k } return $r }
sub popped { my @q = (Q->new, 1); my $r; while (my $k = pop @q) { $r = $k } return $r }
sub behind { my $q = [1, Q->new]; my $r; while (my $k = shift @$q) { $r = $k } return $r }
sub counted { my @q = (1, Q->new); my $r; for (; my $k = shift @q;) { $r = $k } return $r }
sub scalar_too { my $h = 1; my $r; while (do { $r = $h; $h = Q->new; 1 }) { last if rand > 1 } return $r }";
    assert_eq!(returns(src, "taken"), "Maybe<Numeric|Q>");
    assert_eq!(returns(src, "popped"), "Maybe<Numeric|Q>");
    assert_eq!(returns(src, "behind"), "Maybe<Numeric|Q>");
    assert_eq!(returns(src, "counted"), "Maybe<Numeric|Q>");
    assert_eq!(returns(src, "scalar_too"), "Numeric|Q");
}

/// A test written after what it guards runs first, so the statement reads
/// what the test assigned, never what the variable held before it.
#[test]
fn a_statement_reads_what_the_test_written_after_it_assigned() {
    let src = "\
sub returned { my $v; return $v if $v = Q->new; return 2 }
sub kept { my $v = 'x'; my $r = 1; $r = $v if $v = Q->new; return $r }
sub refused { my $v = 'x'; my $r = 1; $r = $v unless $v = Q->new; return $r }
sub listed { my $v = 'x'; my $r = 1; $r = $v if ($v) = Q->new; return $r }
sub looped { my $v = 'x'; my $r = 1; $r = $v while $v = Q->new; return $r }
sub taken { my @q = (Q->new, 2); my $r = 1; my $v = 'x'; $r = $v while $v = shift @q; return $r }";
    for sub in ["returned", "kept", "refused", "listed", "looped", "taken"] {
        assert_eq!(returns(src, sub), "Numeric|Q", "{sub}");
    }
}

/// `unshift` moves the positions after what it adds and keeps each one's
/// value, also on a list whose length is not known (a sub's arguments).
#[test]
fn an_unshift_keeps_the_positions_of_a_list_of_unknown_length() {
    let src = "\
sub open_list { my ($o) = @_; my @q = (1, @$o); unshift @q, Q->new; return @q }
sub two { my ($o) = @_; my @q = (1, @$o); unshift @q, Q->new, 'a'; return @q }
sub maybe { my ($o) = @_; my @q = (1, @$o); unshift @q, Q->new if rand > 1; return @q }";
    assert_eq!(returns(src, "open_list"), "Sequence<Q, Numeric, unknown…>");
    assert_eq!(returns(src, "two"), "Sequence<Q, 'a', Numeric, unknown…>");
    assert_eq!(returns(src, "maybe"), "Sequence<Numeric|Q, (Numeric|…)…>");
}

/// A list a write the source does not spell as one may have filled is never
/// proven empty: a slice hands its elements out, a `\@` prototype takes its
/// argument by reference, an `s///e` replacement is code, and `redo` runs a
/// body again.
#[test]
fn a_loop_over_a_list_something_else_may_fill_runs() {
    let run = "my $r = 'x'; for my $x";
    let src = format!("\
sub fill(\\@@) {{ my $a = shift; push @$a, @_ }}
sub slice_ref {{ my $s = {{ e => [], w => [] }}; my ($e, $w) = @$s{{qw(e w)}}; push @$e, Q->new; {run} (@{{$s->{{e}}}}) {{ $r = $x }} return $r }}
sub slice_hash {{ my %s = (e => []); my ($e) = @s{{'e'}}; push @$e, Q->new; {run} (@{{$s{{e}}}}) {{ $r = $x }} return $r }}
sub slice_array {{ my @s = ([], []); my ($e) = @s[0, 1]; push @$e, Q->new; {run} (@{{$s[0]}}) {{ $r = $x }} return $r }}
sub slice_postfix {{ my $s = {{ e => [] }}; my ($e) = $s->@{{qw(e)}}; push @$e, Q->new; {run} (@{{$s->{{e}}}}) {{ $r = $x }} return $r }}
sub slice_pairs {{ my $s = {{ e => [] }}; my %c = %$s{{e}}; push @{{$c{{e}}}}, Q->new; {run} (@{{$s->{{e}}}}) {{ $r = $x }} return $r }}
sub slice_deep {{ my $s = {{ a => {{ e => [] }} }}; my ($e) = @{{$s->{{a}}}}{{qw(e)}}; push @$e, Q->new; {run} (@{{$s->{{a}}{{e}}}}) {{ $r = $x }} return $r }}
sub by_reference {{ my @l; fill @l, Q->new; {run} (@l) {{ $r = $x }} return $r }}
sub replacement {{ my @l; my $t = '<a>'; $t =~ s/<(\\w+)>/push @l, Q->new; ''/ge; {run} (@l) {{ $r = $x }} return $r }}
sub again {{ my @l; my $r = 'x'; my $n = 0; for my $i (1) {{ for my $x (@l) {{ $r = $x }} push @l, Q->new; redo if $n++ < 1; }} return $r }}");
    for sub in ["slice_ref", "slice_hash", "slice_array", "slice_postfix", "slice_pairs", "slice_deep", "by_reference", "replacement"] {
        assert_eq!(returns(&src, sub), "'x'|\u{2026}", "{sub}");
    }
    assert_eq!(returns(&src, "again"), "Q|'x'");
}

/// A slice whose elements something else holds by name or by reference has
/// each of them, whatever holds it writes there: a reference taken, a loop
/// or a `map` over it, a call handed it.
#[test]
fn a_slice_handed_on_has_the_elements_it_names() {
    let run = "my $r = 'x'; for my $x";
    let hands = [
        "$d->bind(\\@l[0, 1])",
        "$d->bind(\\(@l[0 .. 2]))",
        "$d->bind(\\(my $n, @l[0]))",
        "$_ = Q->new for @l[0, 1]",
        "$d->bind(map { \\$_ } @l[0, 1])",
        "init(@l[0, 1])",
        "filled { 1 } @l",
    ];
    for hand in hands {
        let src = format!("\
sub init {{ $_[0] = Q->new }}
sub filled(&\\@) {{ my ($c, $l) = @_; push @$l, $c->() }}
sub at {{ my $d = shift; my @l; {hand}; {run} (@l) {{ $r = $x }} return $r }}");
        assert_ne!(returns(&src, "at"), "String", "{hand}");
        if hand.starts_with("filled") {
            continue;
        }
        let hash = hand.replace("@l[", "@{$h->{k}}{").replace(']', "}");
        let src = format!("\
sub init {{ $_[0] = Q->new }}
sub at {{ my $d = shift; my $h = {{ k => {{}} }}; {hash}; {run} (values %{{$h->{{k}}}}) {{ $r = $x }} return $r }}");
        assert_ne!(returns(&src, "at"), "String", "{hash}");
    }
}

/// `local $h{k}` holds what it assigns to the end of its block, and what it
/// held before past it, however the block is left.
#[test]
fn a_localized_element_is_given_back_where_its_block_is_left() {
    let src = "\
sub closed { my $s = { l => 1 }; { local $s->{l} = Q->new; } return $s->{l} }
sub hash { my %s = (l => 1); { local $s{l} = Q->new; } return $s{l} }
sub deep { my $s = { a => { l => 1 } }; { local $s->{a}{l} = Q->new; } return $s->{a}{l} }
sub later_write { my $s = { l => 1 }; { local $s->{l}; $s->{l} = Q->new; } return $s->{l} }
sub jumped { my $s = { l => 1 }; for (1, 2) { local $s->{l} = Q->new; last; } return $s->{l} }
sub maybe_jumped { my $s = { l => 1 }; for (1, 2) { local $s->{l} = Q->new; last if rand > 1; $s->{l} = 'x' } return $s->{l} }
sub jumped_last { my $s = { l => 1 }; for (1, 2) { local $s->{l} = Q->new; last if rand > 1; } return $s->{l} }
sub inside { my $s = { l => 1 }; { local $s->{l} = Q->new; return $s->{l} } }
sub whole_sub { my $s = { l => 1 }; local $s->{l} = Q->new; return $s->{l} }
sub filled { my $s = { l => [Q->new] }; { local $s->{l} = []; } my $r = 'x'; for my $x (@{$s->{l}}) { $r = $x } return $r }";
    for sub in ["closed", "hash", "deep", "later_write", "jumped", "maybe_jumped", "jumped_last"] {
        assert_eq!(returns(src, sub), "Numeric", "{sub}");
    }
    assert_eq!(returns(src, "inside"), "Q");
    assert_eq!(returns(src, "whole_sub"), "Q");
    assert_eq!(returns(src, "filled"), "Q|'x'");
}

/// `each` gives no values where no entry is left, so what a list assignment
/// takes from it may be undef unless an entry is proven; a loop whose test
/// is that assignment runs its body only on an entry.
#[test]
fn each_gives_nothing_where_no_entry_is_proven() {
    let src = "\
sub key_of_none { my $h = {}; my ($k) = each %$h; return $k }
sub value_of_none { my %h; my ($k, $v) = each %h; return $v }
sub proven { my %h = (a => Q->new); my ($k, $v) = each %h; return $v }
sub hoped { my $h = {}; $h->{$_[0]} = Q->new; my ($k, $v) = each %$h; return $v }
sub looped { my $h = {}; $h->{$_[0]} = Q->new; my $r = 1; while (my ($k, $v) = each %$h) { $r = $v } return $r }
sub looped_after { my $h = {}; $h->{$_[0]} = Q->new; my ($r, $k, $v) = (1); $r = $v while ($k, $v) = each %$h; return $r }";
    assert_eq!(returns(src, "key_of_none"), "Undef");
    assert_eq!(returns(src, "value_of_none"), "Undef");
    assert_eq!(returns(src, "proven"), "Q");
    assert_eq!(returns(src, "hoped"), "Hopefully<Q>");
    assert_eq!(returns(src, "looped"), "Numeric|Q");
    assert_eq!(returns(src, "looped_after"), "Numeric|Q");
}

/// A guard proves something of the value under it. One that tests a value
/// nothing typed yet says nothing, and hides nothing the rest of the test
/// found: `$c && $c->{p}` tests `$c` before `->{p}` uses it as a hash.
#[test]
fn a_guard_that_says_nothing_hides_nothing_the_test_found() {
    for test in ["$c && $c->{p}", "defined $c && $c->{p}", "ref $c && $c->{p}", "$c and $c->{p} and $c->{q}", "$c->{p} && $c"] {
        let src = format!("sub f {{ my ($s, $c) = @_; if ({test}) {{ my $y = $c; return $y }} die }}");
        assert_eq!(returns(&src, "f"), "HashRef", "{test}");
    }
    assert_eq!(returns("sub f { my ($s, $c) = @_; if ($c && $c->[0]) { my $y = $c; return $y } die }", "f"), "ArrayRef");
}

/// Calls in a row handed parts of one hash: each part may be what a call
/// that writes its arguments left, whichever of them it is and whatever
/// parts the calls between are handed, and a part only readers are handed
/// stays as it was.
#[test]
fn a_part_handed_to_calls_in_a_row_is_what_any_of_them_leaves() {
    let at = |calls: &str, read: &str| {
        let src = format!("\
sub put {{ $_[0] = Q->new; return }}
sub get {{ my ($x) = @_; return }}
sub f {{ my $k = shift; my $h = {{ a => 1, b => 'x' }}; {calls}; return $h->{{{read}}} }}");
        returns(&src, "f")
    };
    let (any_a, any_b) = ("Numeric|\u{2026}", "'x'|\u{2026}");
    for (calls, a, b) in [
        ("get($h->{a}, $h->{b}); get($h->{a}, $h->{b})", "Numeric", "'x'"),
        ("put($h->{a}); get($h->{b}); get($h->{a})", any_a, "'x'"),
        ("get($h->{a}); get($h->{b}); put($h->{a}); get($h->{b})", any_a, "'x'"),
        ("put($h->{a}); put($h->{b}); put($h->{a})", any_a, any_b),
        ("get($h->{a}); put($h->{$k}); get($h->{a})", any_a, any_b),
        ("put($h->{$k}); get($h->{b}); get($h->{$k})", any_a, any_b),
        ("get($h->{$k}); put($h->{b}); get($h->{$k}); get($h->{a})", "Numeric", any_b),
        ("$k->go($h->{a}, $h->{b})->go($h->{b}, $h->{a})", any_a, any_b),
        ("$k->go($h->{a})->go($h->{$k})->go($h->{a})", any_a, any_b),
    ] {
        assert_eq!((at(calls, "a"), at(calls, "b")), (a.to_string(), b.to_string()), "{calls}");
    }
}

/// A guard that takes away all that was known of a value leaves what the
/// test proves: what stood before it does not come back.
#[test]
fn a_failed_ref_test_leaves_any_plain_value() {
    for body in [
        "if (ref $x) { die } else { my $y = $x; return $y }",
        "unless (ref $x) { my $y = $x; return $y } die",
        "die if ref $x; my $y = $x; return $y",
    ] {
        let src = format!("sub f {{ my $x = $_[0] ? {{ a => 1 }} : foo(); {body} }}");
        assert_eq!(returns(&src, "f"), "Maybe<Numeric|String>", "{body}");
    }
}

/// An object known by what it holds, or a regexp, is always a reference. A
/// value typed by its class alone may be the class's name, which `ref` gives
/// nothing for.
#[test]
fn a_failed_ref_test_leaves_no_object() {
    let subs = "\
package P; sub make { my ($k, $v) = @_; my $s = bless { v => $v }, ref($k) || $k; return $s }
package main; sub plain { my ($x) = @_; die if ref $x; return $x }";
    for (value, left) in [("P->make(3)", "'x'"), ("qr/a/", "'x'"), ("P->new", "P|'x'")] {
        let src = format!("{subs}\nsub f {{ my $x = $_[0] ? {value} : 'x'; return plain($x) }}");
        assert_eq!(returns(&src, "f"), left, "{value}");
        let src = format!("{subs}\nsub f {{ my ($n) = @_; my $x = $n ? f($n - 1) : $_[1] ? {value} : 'x'; die if ref $x; return $x }}");
        assert_eq!(returns(&src, "f"), left, "round a circle: {value}");
    }
}

#[test]
fn a_grep_that_counts_none_proves_every_value() {
    let src = "\
sub isa { my @xs = (P->new, Q->new, 'x'); die if grep { !$_->isa('Q') } @xs; return @xs }
sub refs { my @xs = (P->new, $_[0] ? Q->new : 'x'); die if grep { !ref $_ } @xs; return @xs }
sub plain { my @xs = ($_[0] ? [1] : 'y', 'x'); return if grep { ref $_ } @xs; return @xs }
sub set { my @xs = (P->new, $_[0] ? undef : 'x'); die if scalar(grep { !defined $_ } @xs); return @xs }
sub expr { my @xs = (P->new, $_[0] ? undef : 'x'); die if grep(!defined($_), @xs); return @xs }
sub zero { my @xs = (P->new, $_[0] ? undef : 'x'); die unless 0 == grep { !defined $_ } @xs; return @xs }
sub all { my @xs = (P->new, $_[0] ? undef : 'x'); die unless @xs == grep { defined $_ } @xs; return @xs }
sub both { my @xs = (P->new, $_[0] ? undef : 'x'); if ($_[1] and !grep { !defined $_ } @xs) { return @xs } die }
sub by_ref { my $r = [P->new, $_[0] ? undef : 'x']; die if grep { !defined $_ } @$r; return $r }
sub untyped { my ($r) = @_; die if grep { !$_->isa('Q') } @$r; return $r }
sub none_left { my @xs = grep { length $_ } ('x', 'y'); die if grep { !ref $_ } @xs; my @ys = (1, @xs); return @ys }";
    assert_eq!(returns(src, "isa"), "ArrayRef[Q]");
    assert_eq!(returns(src, "refs"), "Sequence<P, Q>");
    assert_eq!(returns(src, "plain"), "Maybe<Sequence<'y', 'x'>>");
    for name in ["set", "expr", "zero", "all", "both", "by_ref"] {
        assert_eq!(returns(src, name), "Sequence<P, 'x'>", "{name}");
    }
    assert_eq!(returns(src, "untyped"), "ArrayRef[Q]");
    assert_eq!(returns(src, "none_left"), "Sequence<Numeric>");
}

#[test]
fn a_count_proves_nothing_of_a_value_it_did_not_see() {
    let src = "\
sub some { my @xs = (P->new, $_[0] ? undef : 'x'); die unless grep { defined $_ } @xs; return @xs }
sub pushed { my @xs = ('x'); die if grep { ref $_ } @xs; push @xs, P->new; return @xs }
sub written { my @xs = ('x'); die if grep { !defined $_ } @xs; @xs = (undef); return @xs }
sub looped { my @xs = ('x'); die if grep { ref $_ } @xs; $_ = P->new for @xs; return @xs }
sub block { my @xs = (undef); die if grep { my $was = defined $_; $_ = undef; !$was } @xs; return @xs }
sub other { my @xs = (undef, 'x'); my $y = $_[0]; die if grep { !defined $y } @xs; return @xs }
sub renamed { my $r = [$_[0] ? 'x' : 'y']; my $s = $r; die if grep { ref $_ } @$r; push @$s, P->new; return $r }";
    assert_eq!(returns(src, "some"), "Sequence<P, Maybe<'x'>>");
    assert_eq!(returns(src, "pushed"), "Sequence<'x', P>");
    assert_eq!(returns(src, "written"), "Sequence<Undef>");
    assert_eq!(returns(src, "looped"), "Sequence<P|'x', P…>");
    assert_eq!(returns(src, "block"), "Sequence<Undef, Undef…>");
    assert_eq!(returns(src, "other"), "Sequence<Undef, 'x'>");
    assert_eq!(returns(src, "renamed"), "Sequence<'x'|'y'>|Sequence<'x'|'y', P>");
}

/// A test kept in a variable proves the same where the variable is read.
#[test]
fn a_kept_test_proves_where_it_is_read() {
    let src = "\
sub list { my @xs = (P->new, $_[0] ? undef : 'x'); my @bad = grep { !defined $_ } @xs; die if @bad; return @xs }
sub size { my @xs = (P->new, $_[0] ? undef : 'x'); my $n = grep { !defined $_ } @xs; if ($n == 0) { return @xs } die }
sub counted { my @xs = (P->new, $_[0] ? undef : 'x'); my @bad = grep { !defined $_ } @xs; die unless scalar(@bad) == 0; return @xs }
sub all { my @xs = (P->new, $_[0] ? undef : 'x'); my @good = grep { defined $_ } @xs; die unless @good == @xs; return @xs }
sub truth { my $x = $_[0] ? P->new : undef; my $ok = defined $x; log_it(); die unless $ok; return $x }
sub both { my $x = $_[0] ? P->new : undef; my $ok = defined $x && $_[1]; if ($ok) { return $x } die }
sub inverted { my $x = $_[0] ? P->new : undef; my $bad = !defined $x; return $x unless $bad; die }
sub learnt { my $x = $_[0] ? P->new : $_[1] ? 'x' : undef; my $ok = defined $x; die unless ref $x; die unless $ok; return $x }
sub filled { my $h = $_[0] ? { a => 1 } : undef; my $ok = defined $h; $h->{b} = 'x'; die unless $ok; return $h->{b} }
sub modified { my $x = $_[0] ? P->new : undef; my $ok = defined $x; return $x if $ok; die }
sub in_loop { my $x = $_[0] ? P->new : undef; my $ok = defined $x; for (1 .. 3) { return $x if $ok } die }";
    for name in ["list", "size", "counted", "all"] {
        assert_eq!(returns(src, name), "Sequence<P, 'x'>", "{name}");
    }
    for name in ["truth", "both", "inverted", "learnt", "modified", "in_loop"] {
        assert_eq!(returns(src, name), "P", "{name}");
    }
    assert_eq!(returns(src, "filled"), "'x'|\u{2026}");
}

/// The variable no longer has the test's outcome, or the value is no longer
/// the one tested.
#[test]
fn a_kept_test_proves_nothing_once_either_side_is_written() {
    let src = "\
sub shifted { my @xs = (undef); my @bad = grep { !defined $_ } @xs; shift @bad; die if @bad; return @xs }
sub pushed { my @xs = ('x'); my @bad = grep { !defined $_ } @xs; push @xs, undef; die if @bad; return @xs }
sub by_alias { my $r = ['x']; my $s = $r; my @bad = grep { !defined $_ } @$r; push @$s, undef; die if @bad; return $r }
sub first { my @xs = (undef, 'x'); my ($bad) = grep { !defined $_ } @xs; die if $bad; return @xs }
sub rebound { my $x = P->new; my $ok = defined $x; $x = undef; die unless $ok; return $x }
sub branch { my $x = $_[0] ? P->new : undef; my $ok = 1; if ($_[1]) { $ok = defined $x } die unless $ok; return $x }
sub overwritten { my $x = $_[0] ? P->new : undef; my $ok = defined $x; $ok = 1 if $_[1]; die unless $ok; return $x }
sub flipped { my $x = $_[0] ? P->new : undef; my $ok = defined $x; $ok++; die unless $ok; return $x }
sub loop { my $x = $_[0] ? P->new : undef; my $ok = defined $x; for (1 .. 3) { return $x if $ok; $ok = 1 } die }
sub next_pass { my $x = $_[0] ? P->new : undef; my $ok = defined $x; for (1 .. 3) { return $x if $ok && $_ == 2; $x = undef } die }
sub maybe_ran { my $x = $_[0] ? P->new : undef; our $ok; $ok = defined $x if $_[1]; die unless $ok; return $x }";
    assert_eq!(returns(src, "shifted"), "Sequence<Undef>");
    assert_eq!(returns(src, "pushed"), "Sequence<'x', Undef>");
    assert_eq!(returns(src, "by_alias"), "Sequence<'x'>|Sequence<'x', Undef>");
    assert_eq!(returns(src, "first"), "Sequence<Undef, 'x'>");
    assert_eq!(returns(src, "rebound"), "Undef");
    for name in ["branch", "overwritten", "flipped", "loop", "next_pass", "maybe_ran"] {
        assert_eq!(returns(src, name), "Maybe<P>", "{name}");
    }
}

/// A by-reference prototype slot is handed the reference `\` before the
/// argument would make, and the sub reads through it what the argument
/// holds, open as any element is once a reference to its container is handed
/// out. The slots are the ones perl 5.38 takes each argument in.
#[test]
fn a_reference_prototype_hands_on_what_its_argument_holds() {
    for (prototype, body, call, answer) in [
        ("\\@", "$_[0][0]", "f(@l)", "Q|\u{2026}"),
        ("\\@", "$_[0][0]", "f @l", "Q|\u{2026}"),
        ("\\@", "$_[0][0]", "f(@$r)", "Q|\u{2026}"),
        ("\\@", "$_[0][0]", "f($r->@*)", "Q|\u{2026}"),
        ("\\@$", "$_[0][0]", "f(@l, 1)", "Q|\u{2026}"),
        ("\\@\\@", "$_[1][0]", "f(@m, @l)", "Q|\u{2026}"),
        ("\\%", "$_[0]{k}", "f(%h)", "Q|\u{2026}"),
        ("+", "$_[0][0]", "f(@l)", "Q|\u{2026}"),
        ("+", "$_[0]{k}", "f(%h)", "Q|\u{2026}"),
        ("+", "$_[0]", "f($q)", "Q"),
        ("\\[$@%]", "$_[0][0]", "f(@l)", "Q|\u{2026}"),
        ("\\[$@%]", "$_[0]{k}", "f(%h)", "Q|\u{2026}"),
        ("\\&", "$_[0]->()", "f(&make)", "Q"),
    ] {
        let src = format!(
            "sub f({prototype}) {{ return {body} }}\nsub make {{ return Q->new }}\n\
             sub t {{ my $q = Q->new; my @l = ($q); my @m = (1); my %h = (k => $q); my $r = [$q]; return {call} }}"
        );
        assert_eq!(returns(&src, "t"), answer, "sub f({prototype}) called {call}");
    }
}

/// A scalar handed to a `\$` slot arrives as a reference to it, never as its
/// own value: `$_[0]` is no `Q`.
#[test]
fn a_scalar_taken_by_reference_is_not_its_value() {
    for call in ["f($q)", "f($h{k})", "f($l[0])"] {
        let src = format!("sub f(\\$) {{ return $_[0] }}\nsub t {{ my $q = Q->new; my @l = ($q); my %h = (k => $q); return {call} }}");
        assert_eq!(returns(&src, "t"), "unknown", "{call}");
    }
}
