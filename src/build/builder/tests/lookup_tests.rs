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
        ("use constant { MAP => { r => 'R', w => 'W' }, ONE => 'W' }; return MAP->{r}->new", "R"),
        ("use constant { MAP2 => { r => 'R', w => 'W' }, ONE2 => 'W' }; return ONE2->new", "W"),
        ("use constant KINDS => 'R', 'W'; my @k = KINDS; return $k[1]->new", "W"),
        ("use constant KINDS2 => 'R', 'W'; my $n = KINDS2; return $n", "Numeric"),
    ]);
}
