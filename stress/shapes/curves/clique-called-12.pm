# clique-called: the methods of clique, and one call into them from outside.
# Grows with the number of methods: 12 here.
package Ring;
use strict;
use warnings;
sub new { my $class = shift; return bless {}, $class }
sub m0 {
  my ($x, @r) = @_;
  $x = $x->m1(@r) if $r[1];
  $x = $x->m2(@r) if $r[2];
  $x = $x->m3(@r) if $r[3];
  $x = $x->m4(@r) if $r[4];
  $x = $x->m5(@r) if $r[5];
  $x = $x->m6(@r) if $r[6];
  $x = $x->m7(@r) if $r[7];
  $x = $x->m8(@r) if $r[8];
  $x = $x->m9(@r) if $r[9];
  $x = $x->m10(@r) if $r[10];
  $x = $x->m11(@r) if $r[11];
  return $x;
}
sub m1 {
  my ($x, @r) = @_;
  $x = $x->m0(@r) if $r[0];
  $x = $x->m2(@r) if $r[2];
  $x = $x->m3(@r) if $r[3];
  $x = $x->m4(@r) if $r[4];
  $x = $x->m5(@r) if $r[5];
  $x = $x->m6(@r) if $r[6];
  $x = $x->m7(@r) if $r[7];
  $x = $x->m8(@r) if $r[8];
  $x = $x->m9(@r) if $r[9];
  $x = $x->m10(@r) if $r[10];
  $x = $x->m11(@r) if $r[11];
  return $x;
}
sub m2 {
  my ($x, @r) = @_;
  $x = $x->m0(@r) if $r[0];
  $x = $x->m1(@r) if $r[1];
  $x = $x->m3(@r) if $r[3];
  $x = $x->m4(@r) if $r[4];
  $x = $x->m5(@r) if $r[5];
  $x = $x->m6(@r) if $r[6];
  $x = $x->m7(@r) if $r[7];
  $x = $x->m8(@r) if $r[8];
  $x = $x->m9(@r) if $r[9];
  $x = $x->m10(@r) if $r[10];
  $x = $x->m11(@r) if $r[11];
  return $x;
}
sub m3 {
  my ($x, @r) = @_;
  $x = $x->m0(@r) if $r[0];
  $x = $x->m1(@r) if $r[1];
  $x = $x->m2(@r) if $r[2];
  $x = $x->m4(@r) if $r[4];
  $x = $x->m5(@r) if $r[5];
  $x = $x->m6(@r) if $r[6];
  $x = $x->m7(@r) if $r[7];
  $x = $x->m8(@r) if $r[8];
  $x = $x->m9(@r) if $r[9];
  $x = $x->m10(@r) if $r[10];
  $x = $x->m11(@r) if $r[11];
  return $x;
}
sub m4 {
  my ($x, @r) = @_;
  $x = $x->m0(@r) if $r[0];
  $x = $x->m1(@r) if $r[1];
  $x = $x->m2(@r) if $r[2];
  $x = $x->m3(@r) if $r[3];
  $x = $x->m5(@r) if $r[5];
  $x = $x->m6(@r) if $r[6];
  $x = $x->m7(@r) if $r[7];
  $x = $x->m8(@r) if $r[8];
  $x = $x->m9(@r) if $r[9];
  $x = $x->m10(@r) if $r[10];
  $x = $x->m11(@r) if $r[11];
  return $x;
}
sub m5 {
  my ($x, @r) = @_;
  $x = $x->m0(@r) if $r[0];
  $x = $x->m1(@r) if $r[1];
  $x = $x->m2(@r) if $r[2];
  $x = $x->m3(@r) if $r[3];
  $x = $x->m4(@r) if $r[4];
  $x = $x->m6(@r) if $r[6];
  $x = $x->m7(@r) if $r[7];
  $x = $x->m8(@r) if $r[8];
  $x = $x->m9(@r) if $r[9];
  $x = $x->m10(@r) if $r[10];
  $x = $x->m11(@r) if $r[11];
  return $x;
}
sub m6 {
  my ($x, @r) = @_;
  $x = $x->m0(@r) if $r[0];
  $x = $x->m1(@r) if $r[1];
  $x = $x->m2(@r) if $r[2];
  $x = $x->m3(@r) if $r[3];
  $x = $x->m4(@r) if $r[4];
  $x = $x->m5(@r) if $r[5];
  $x = $x->m7(@r) if $r[7];
  $x = $x->m8(@r) if $r[8];
  $x = $x->m9(@r) if $r[9];
  $x = $x->m10(@r) if $r[10];
  $x = $x->m11(@r) if $r[11];
  return $x;
}
sub m7 {
  my ($x, @r) = @_;
  $x = $x->m0(@r) if $r[0];
  $x = $x->m1(@r) if $r[1];
  $x = $x->m2(@r) if $r[2];
  $x = $x->m3(@r) if $r[3];
  $x = $x->m4(@r) if $r[4];
  $x = $x->m5(@r) if $r[5];
  $x = $x->m6(@r) if $r[6];
  $x = $x->m8(@r) if $r[8];
  $x = $x->m9(@r) if $r[9];
  $x = $x->m10(@r) if $r[10];
  $x = $x->m11(@r) if $r[11];
  return $x;
}
sub m8 {
  my ($x, @r) = @_;
  $x = $x->m0(@r) if $r[0];
  $x = $x->m1(@r) if $r[1];
  $x = $x->m2(@r) if $r[2];
  $x = $x->m3(@r) if $r[3];
  $x = $x->m4(@r) if $r[4];
  $x = $x->m5(@r) if $r[5];
  $x = $x->m6(@r) if $r[6];
  $x = $x->m7(@r) if $r[7];
  $x = $x->m9(@r) if $r[9];
  $x = $x->m10(@r) if $r[10];
  $x = $x->m11(@r) if $r[11];
  return $x;
}
sub m9 {
  my ($x, @r) = @_;
  $x = $x->m0(@r) if $r[0];
  $x = $x->m1(@r) if $r[1];
  $x = $x->m2(@r) if $r[2];
  $x = $x->m3(@r) if $r[3];
  $x = $x->m4(@r) if $r[4];
  $x = $x->m5(@r) if $r[5];
  $x = $x->m6(@r) if $r[6];
  $x = $x->m7(@r) if $r[7];
  $x = $x->m8(@r) if $r[8];
  $x = $x->m10(@r) if $r[10];
  $x = $x->m11(@r) if $r[11];
  return $x;
}
sub m10 {
  my ($x, @r) = @_;
  $x = $x->m0(@r) if $r[0];
  $x = $x->m1(@r) if $r[1];
  $x = $x->m2(@r) if $r[2];
  $x = $x->m3(@r) if $r[3];
  $x = $x->m4(@r) if $r[4];
  $x = $x->m5(@r) if $r[5];
  $x = $x->m6(@r) if $r[6];
  $x = $x->m7(@r) if $r[7];
  $x = $x->m8(@r) if $r[8];
  $x = $x->m9(@r) if $r[9];
  $x = $x->m11(@r) if $r[11];
  return $x;
}
sub m11 {
  my ($x, @r) = @_;
  $x = $x->m0(@r) if $r[0];
  $x = $x->m1(@r) if $r[1];
  $x = $x->m2(@r) if $r[2];
  $x = $x->m3(@r) if $r[3];
  $x = $x->m4(@r) if $r[4];
  $x = $x->m5(@r) if $r[5];
  $x = $x->m6(@r) if $r[6];
  $x = $x->m7(@r) if $r[7];
  $x = $x->m8(@r) if $r[8];
  $x = $x->m9(@r) if $r[9];
  $x = $x->m10(@r) if $r[10];
  return $x;
}
sub start { return Ring->new->m0(1) }
my $z = start();
$z->m1;
1;
