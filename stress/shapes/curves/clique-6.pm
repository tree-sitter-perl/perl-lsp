# clique: methods that reassign $x from each other, every one calling all the rest.
# Grows with the number of methods: 6 here.
package Ring;
use strict;
use warnings;
sub new { my $class = shift; return bless {}, $class }
sub bnan {
  my ($x, @r) = @_;
  $x = $x->bzero(@r) if $r[1];
  $x = $x->round(@r) if $r[2];
  $x = $x->badd(@r) if $r[3];
  $x = $x->bmul(@r) if $r[4];
  $x = $x->bdiv(@r) if $r[5];
  return $x;
}
sub bzero {
  my ($x, @r) = @_;
  $x = $x->bnan(@r) if $r[0];
  $x = $x->round(@r) if $r[2];
  $x = $x->badd(@r) if $r[3];
  $x = $x->bmul(@r) if $r[4];
  $x = $x->bdiv(@r) if $r[5];
  return $x;
}
sub round {
  my ($x, @r) = @_;
  $x = $x->bnan(@r) if $r[0];
  $x = $x->bzero(@r) if $r[1];
  $x = $x->badd(@r) if $r[3];
  $x = $x->bmul(@r) if $r[4];
  $x = $x->bdiv(@r) if $r[5];
  return $x;
}
sub badd {
  my ($x, @r) = @_;
  $x = $x->bnan(@r) if $r[0];
  $x = $x->bzero(@r) if $r[1];
  $x = $x->round(@r) if $r[2];
  $x = $x->bmul(@r) if $r[4];
  $x = $x->bdiv(@r) if $r[5];
  return $x;
}
sub bmul {
  my ($x, @r) = @_;
  $x = $x->bnan(@r) if $r[0];
  $x = $x->bzero(@r) if $r[1];
  $x = $x->round(@r) if $r[2];
  $x = $x->badd(@r) if $r[3];
  $x = $x->bdiv(@r) if $r[5];
  return $x;
}
sub bdiv {
  my ($x, @r) = @_;
  $x = $x->bnan(@r) if $r[0];
  $x = $x->bzero(@r) if $r[1];
  $x = $x->round(@r) if $r[2];
  $x = $x->badd(@r) if $r[3];
  $x = $x->bmul(@r) if $r[4];
  return $x;
}
1;
