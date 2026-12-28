# clique-makes: methods in a circle, each making objects in a loop and handing
# them on, none reading what it is handed. Grows with the number of methods:
# 8 here.
package Ring;
use strict;
use warnings;
sub new { my $class = shift; return bless {}, $class }
sub mul { my ($x,$y)=@_; $x = $x->m0($y) if ref $y; return $x }
sub m0 {
  my ($x, @r) = @_;
  my $class = ref $x;
  my $y = $class->new;
  while ($r[0]) {
    $x = $x->mul($y)->m1($r[1]);
    $y = $y->mul($x)->m2($x);
  }
  return $x;
}
sub m1 {
  my ($x, @r) = @_;
  my $class = ref $x;
  my $y = $class->new;
  while ($r[0]) {
    $x = $x->mul($y)->m2($r[1]);
    $y = $y->mul($x)->m3($x);
  }
  return $x;
}
sub m2 {
  my ($x, @r) = @_;
  my $class = ref $x;
  my $y = $class->new;
  while ($r[0]) {
    $x = $x->mul($y)->m3($r[1]);
    $y = $y->mul($x)->m4($x);
  }
  return $x;
}
sub m3 {
  my ($x, @r) = @_;
  my $class = ref $x;
  my $y = $class->new;
  while ($r[0]) {
    $x = $x->mul($y)->m4($r[1]);
    $y = $y->mul($x)->m5($x);
  }
  return $x;
}
sub m4 {
  my ($x, @r) = @_;
  my $class = ref $x;
  my $y = $class->new;
  while ($r[0]) {
    $x = $x->mul($y)->m5($r[1]);
    $y = $y->mul($x)->m6($x);
  }
  return $x;
}
sub m5 {
  my ($x, @r) = @_;
  my $class = ref $x;
  my $y = $class->new;
  while ($r[0]) {
    $x = $x->mul($y)->m6($r[1]);
    $y = $y->mul($x)->m7($x);
  }
  return $x;
}
sub m6 {
  my ($x, @r) = @_;
  my $class = ref $x;
  my $y = $class->new;
  while ($r[0]) {
    $x = $x->mul($y)->m7($r[1]);
    $y = $y->mul($x)->m0($x);
  }
  return $x;
}
sub m7 {
  my ($x, @r) = @_;
  my $class = ref $x;
  my $y = $class->new;
  while ($r[0]) {
    $x = $x->mul($y)->m0($r[1]);
    $y = $y->mul($x)->m1($x);
  }
  return $x;
}
sub start { return Ring->new->m0(1) }
my $z = start();
$z->m1;
1;
