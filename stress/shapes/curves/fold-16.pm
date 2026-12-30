# fold: a loop's list is fed by an inner loop that was seeded from it.
# Grows with the number of arms that wrap @left around a recursive call: 16 here.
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
