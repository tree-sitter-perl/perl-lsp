# fold: a loop's list is fed by an inner loop that was seeded from it.
# Grows with the number of arms that wrap @left around a recursive call: 0 here.
package Tree;
use strict;
use warnings;
sub parse {
  my ($self, $tokens) = @_;
  my @left;
  while (@$tokens) {
    my $token = shift @$tokens;
    my @lits = [ -LITERAL => [$token] ];
    unshift @lits, pop @left if @left == 1;
    while (@$tokens) {
      push @lits, [ -LITERAL => [ shift @$tokens ] ];
    }
    @lits = [ -MISC => [ @lits ] ] if @lits > 1;
    push @left, @lits;
  }
  return @left;
}
1;
