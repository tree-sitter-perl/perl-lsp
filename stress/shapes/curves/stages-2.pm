# stages: the fold loop with its list rewrapped in sequence after the arms. Asked
# expression by expression (--equiv-dump), each one solves the loop heads again.
# Grows with the number of rewraps: 2 here.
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
    else {
      my @lits = [ -LITERAL => [$token] ];
      unshift @lits, pop @left if @left == 1;
      while (@$tokens) {
        push @lits, [ -LITERAL => [ shift @$tokens ] ];
      }
      @lits = [ -MISC => [ @lits ] ] if @lits > 1;
      push @left, @lits;
    }
    @left = [ $token => [ @left ] ] if $token eq 'ASC';
    @left = [ $token => [ @left ] ] if $token eq 'DESC';
  }
  return @left;
}
1;
