# tokenizer: nested loops shifting one shared arrayref and pushing onto another.
# Grows with the nesting depth: 4 here.
package Lexer;
use strict;
use warnings;
sub tokenize {
  my ($tokens) = @_;
  my $out = [];
  while (@$tokens) {
    my $c1 = shift @$tokens;
    next unless $c1 eq '<';
    while (@$tokens) {
      my $c2 = shift @$tokens;
      next unless $c2 eq '<';
      while (@$tokens) {
        my $c3 = shift @$tokens;
        next unless $c3 eq '<';
        while (@$tokens) {
          my $c4 = shift @$tokens;
          push @$tokens, '<' if $c4 eq '%';
          push @$out, $c4;
        }
        push @$out, $c3;
      }
      push @$out, $c2;
    }
    push @$out, $c1;
  }
  return $out;
}
1;
