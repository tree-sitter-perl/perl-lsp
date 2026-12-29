//! What an element read by a key in a variable gives
//! (`docs/adr/structural-shapes.md` §Reads by a key's value).

use super::text_tests::each_gives;

#[test]
fn a_hash_read_by_a_variable_gives_what_its_keys_hold() {
    each_gives(&[
        ("my ($k) = @_; my %c = (r => 'R', w => 'W'); return $c{$k}->new", "R|W"),
        ("my ($k) = @_; my $c = { r => 'R', w => 'W' }; return $c->{$k}->new", "R|W"),
        ("my ($k) = @_; my %c = (io => { r => 'R', w => 'W' }); return $c{io}{$k}->new", "R|W"),
        ("my ($i) = @_; my @c = ('R', 'W'); return $c[$i]->new", "R|W"),
        ("my ($i) = @_; my $c = ['R', 'W']; return $c->[$i]->new", "R|W"),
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
