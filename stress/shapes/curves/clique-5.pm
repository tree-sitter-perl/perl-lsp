# clique: methods that reassign $x from each other, every one calling all the rest.
# Grows with the number of methods: 5 here.
package Ring;
use strict;
use warnings;
sub new { my $class = shift; return bless {}, $class }
sub bnan {
  my ($x, @r) = @_;
  $x = $x->bzero(@r) if $r[1];
  $x = $x->round(@r) if $r[2];
  $x = $x->bnorm(@r) if $r[3];
  $x = $x->bone(@r) if $r[4];
  return $x;
}
sub bzero {
  my ($x, @r) = @_;
  $x = $x->bnan(@r) if $r[0];
  $x = $x->round(@r) if $r[2];
  $x = $x->bnorm(@r) if $r[3];
  $x = $x->bone(@r) if $r[4];
  return $x;
}
sub round {
  my ($x, @r) = @_;
  $x = $x->bnan(@r) if $r[0];
  $x = $x->bzero(@r) if $r[1];
  $x = $x->bnorm(@r) if $r[3];
  $x = $x->bone(@r) if $r[4];
  return $x;
}
sub bnorm {
  my ($x, @r) = @_;
  $x = $x->bnan(@r) if $r[0];
  $x = $x->bzero(@r) if $r[1];
  $x = $x->round(@r) if $r[2];
  $x = $x->bone(@r) if $r[4];
  return $x;
}
sub bone {
  my ($x, @r) = @_;
  $x = $x->bnan(@r) if $r[0];
  $x = $x->bzero(@r) if $r[1];
  $x = $x->round(@r) if $r[2];
  $x = $x->bnorm(@r) if $r[3];
  return $x;
}
1;
