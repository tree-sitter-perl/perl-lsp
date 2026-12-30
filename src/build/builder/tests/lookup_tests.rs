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

/// A read by an unknown key takes nothing for anything before its hash is
/// solved: `||= 1` leaves only a true number in each slot.
#[test]
fn a_slot_filled_by_its_own_read_in_a_loop_holds_what_was_written() {
    each_gives(&[
        ("my %o; for my $k (@_) { $o{$k} ||= 1 } return $o{$_[0]} || 2", "Numeric"),
        ("my %o; for my $k (@_) { $o{$k} ||= R->new } my ($k) = @_; return $o{$k} || W->new", "R|W"),
    ]);
}
