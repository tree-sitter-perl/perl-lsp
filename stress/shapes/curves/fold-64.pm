# fold: a loop's list is fed by an inner loop that was seeded from it.
# Grows with the number of arms that wrap @left around a recursive call: 64 here.
package Tree;
use strict;
use warnings;
sub parse {
  my ($self, $tokens) = @_;
  my @left;
  while (@$tokens) {
    my $token = shift @$tokens;
    if ($token eq 'AND') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'OR') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'ON') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'IN') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'AND1') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'OR1') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'ON1') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'IN1') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'AND2') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'OR2') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'ON2') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'IN2') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'AND3') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'OR3') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'ON3') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'IN3') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'AND4') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'OR4') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'ON4') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'IN4') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'AND5') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'OR5') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'ON5') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'IN5') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'AND6') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'OR6') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'ON6') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'IN6') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'AND7') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'OR7') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'ON7') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'IN7') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'AND8') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'OR8') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'ON8') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'IN8') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'AND9') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'OR9') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'ON9') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'IN9') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'AND10') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'OR10') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'ON10') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'IN10') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'AND11') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'OR11') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'ON11') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'IN11') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'AND12') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'OR12') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'ON12') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'IN12') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'AND13') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'OR13') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'ON13') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'IN13') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'AND14') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'OR14') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'ON14') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'IN14') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'AND15') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'OR15') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'ON15') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    elsif ($token eq 'IN15') {
      my @right = $self->parse($tokens);
      @left = [ $token => [ @left, @right ] ];
    }
    else {
      my @lits = [ -LITERAL => [$token] ];
      unshift @lits, pop @left if @left == 1;
      while (@$tokens) {
        push @lits, [ -LITERAL => [ shift @$tokens ] ];
      }
      @lits = [ -MISC => [ @lits ] ] if @lits > 1;
      push @left, @lits;
    }
  }
  return @left;
}
1;
