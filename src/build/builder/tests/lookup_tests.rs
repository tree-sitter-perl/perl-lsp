//! What an element read by a key in a variable gives
//! (`docs/adr/structural-shapes.md` §Reads by a key's value).

use super::text_tests::each_gives;

#[test]
fn a_hash_read_by_a_variable_gives_what_its_keys_hold() {
    each_gives(&[
        ("my ($k) = @_; my %c = (r => 'R', w => 'W'); return $c{$k}->new", "R|W"),
        ("my ($k) = @_; my $c = { r => 'R', w => 'W' }; return $c->{$k}->new", "R|W"),
        ("my ($k) = @_; my %c = (a => 'A', b => 'B', c => 'C', r => 'R', w => 'W'); return $c{$k}->new", "A|B|C|R|W"),
        ("my ($k) = @_; my %c = (io => { r => 'R', w => 'W' }); return $c{io}{$k}->new", "R|W"),
    ]);
}

#[test]
fn a_key_known_by_its_text_reads_that_part_alone() {
    each_gives(&[
        ("my %c = (r => 'R', w => 'W'); my $k = 'r'; return $c{$k}->new", "R"),
        ("my %c = (r => 'R', w => 'W', x => 7); my $k = $_[0] ? 'r' : 'w'; return $c{$k}->new", "R|W"),
        ("my $by = sub { my ($k) = @_; my %c = (r => 'R', w => 'W'); return $c{$k}->new }; return $by->('w')", "W"),
    ]);
}

#[test]
fn a_constant_gives_the_value_it_was_declared_with() {
    each_gives(&[
        ("use constant RD => 'R'; return RD->new", "R"),
        ("use constant { MAP => { r => 'R', w => 'W' }, ONE => 'W' }; return MAP->{r}->new", "R|…"),
        ("use constant { MAP2 => { r => 'R', w => 'W' }, ONE2 => 'W' }; return ONE2->new", "W"),
        ("use constant KINDS => 'R', 'W'; my @k = KINDS; return $k[1]->new", "W"),
        ("use constant KINDS2 => 'R', 'W'; my $n = KINDS2; return $n", "Numeric"),
        ("use constant NONE => (); my @k = (NONE, 'W'); return $k[0]->new", "W"),
        ("use constant FLAG; my @k = (FLAG, 'W'); return $k[0]->new", "W"),
    ]);
}

/// Every caller of a constant is handed the one hash it holds, and any of
/// them may write to it: it reads as `my $held = {}` does in a sub below it.
#[test]
fn a_constants_hash_may_hold_what_a_caller_wrote() {
    each_gives(&[
        ("use constant CACHE => {}; return CACHE->{x}", "unknown"),
        ("use constant { SEEN => { r => 'R' } }; return SEEN->{r}", "'R'|…"),
        ("use constant PAIR => ({}, 'W'); return (PAIR)[0]{x}", "unknown"),
        ("use constant PAIR2 => ({}, 'W'); return (PAIR2)[1]->new", "W"),
        ("use constant OBJ => R->new; return OBJ", "R"),
    ]);
}

/// A constant takes as many places in an argument list as it holds values.
#[test]
fn a_constant_among_arguments_takes_the_places_of_its_values() {
    each_gives(&[
        ("use constant A1 => 6; my $f = sub { my ($x, $y) = @_; $y->new }; return $f->(A1, 'W')", "W"),
        ("use constant A2 => (1, 'R'); my $f = sub { my ($x, $y, $z) = @_; $z->new }; return $f->(A2, 'W')", "W"),
        ("use constant A3 => (1, 'R'); my $f = sub { my ($x, $y, $z) = @_; $y->new }; return $f->(A3, 'W')", "R"),
        ("use constant A0 => (); my $f = sub { my ($x, $y) = @_; $x->new }; return $f->(A0, 'W')", "W"),
        ("use constant A9 => (); sub first_of { my ($x) = @_; return $x } my $f = \\&first_of; return $f->(A9, W->new)", "W"),
    ]);
}

/// A read by an unknown key takes nothing for anything before its hash is
/// solved: `||= 1` leaves only a true number in each slot.
#[test]
fn a_slot_filled_by_its_own_read_in_a_loop_holds_what_was_written() {
    each_gives(&[
        ("my %o; for my $k (@_) { $o{$k} ||= 1 } return $o{$_[0]} || 2", "Numeric"),
        ("my %o; for my $k (@_) { $o{$k} ||= R->new } my ($k) = @_; return $o{$k} || W->new", "R|W"),
    ]);
}

/// A called value may be one of several subs: the call gives what each gives.
#[test]
fn calling_one_of_several_subs_gives_what_each_returns() {
    each_gives(&[
        ("my ($k) = @_; my %c = (r => sub { R->new }, w => sub { W->new }); return $c{$k}->()", "R|W"),
        ("my ($k) = @_; my $c = $k ? sub { R->new } : sub { W->new }; return $c->()", "R|W"),
        ("my ($k) = @_; my $c = $k ? sub { R->new } : nowhere(); return $c->()", "R|…"),
        ("my ($k) = @_; my %c = (r => sub { $_[0] }, w => sub { $_[1] }); return $c{$k}->(R->new, W->new)", "R|W"),
        ("my ($k) = @_; my %c = (r => sub { R->new }, w => sub { die }); return $c{$k}->()", "R"),
        ("my ($l) = @_; my $c = sub { R->new }; $l->later($c); return $c->()", "R|…"),
    ]);
}

/// An index in a variable reads any entry, or a missing one: a number is not
/// known by its value.
#[test]
fn an_element_by_a_variable_index_gives_what_the_list_holds() {
    each_gives(&[
        ("my ($i) = @_; my @l = (R->new, W->new); return $l[$i]->new", "R|W"),
        ("my ($i) = @_; my $l = [R->new, W->new]; return $l->[$i]->new", "R|W"),
        ("my $i = 1; my @l = (R->new, W->new); return $l[$i]", "Hopefully<R|W>"),
        ("my @l = (R->new, W->new); for my $i (0 .. $#l) { return $l[$i]->new }", "Maybe<R|W>"),
        ("my @l = (R->new); my ($i) = @_; $l[$i] = W->new; return $l[$i]->new", "R|W"),
    ]);
}
