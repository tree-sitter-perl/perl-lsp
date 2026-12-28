# handed-round: methods that hand their argument on to the next, each making its own object in a loop.
# Grows with the number of methods: 16 here.
package Ring;
use strict;
use warnings;
sub new { my $class = shift; return bless {}, $class }
sub mul { my ($x,$y)=@_; $x = $x->m0($y) if ref $y; return $x }
sub m0 {
  my ($x, $r) = @_;
  my $class = ref $x;
  my $y = $class->new;
  while ($r) {
    $x = $x->mul($y)->m1($r);
    $y = $y->mul($x)->m2($x);
  }
  return $x;
}
sub m1 {
  my ($x, $r) = @_;
  my $class = ref $x;
  my $y = $class->new;
  while ($r) {
    $x = $x->mul($y)->m2($r);
    $y = $y->mul($x)->m3($x);
  }
  return $x;
}
sub m2 {
  my ($x, $r) = @_;
  my $class = ref $x;
  my $y = $class->new;
  while ($r) {
    $x = $x->mul($y)->m3($r);
    $y = $y->mul($x)->m4($x);
  }
  return $x;
}
sub m3 {
  my ($x, $r) = @_;
  my $class = ref $x;
  my $y = $class->new;
  while ($r) {
    $x = $x->mul($y)->m4($r);
    $y = $y->mul($x)->m5($x);
  }
  return $x;
}
sub m4 {
  my ($x, $r) = @_;
  my $class = ref $x;
  my $y = $class->new;
  while ($r) {
    $x = $x->mul($y)->m5($r);
    $y = $y->mul($x)->m6($x);
  }
  return $x;
}
sub m5 {
  my ($x, $r) = @_;
  my $class = ref $x;
  my $y = $class->new;
  while ($r) {
    $x = $x->mul($y)->m6($r);
    $y = $y->mul($x)->m7($x);
  }
  return $x;
}
sub m6 {
  my ($x, $r) = @_;
  my $class = ref $x;
  my $y = $class->new;
  while ($r) {
    $x = $x->mul($y)->m7($r);
    $y = $y->mul($x)->m8($x);
  }
  return $x;
}
sub m7 {
  my ($x, $r) = @_;
  my $class = ref $x;
  my $y = $class->new;
  while ($r) {
    $x = $x->mul($y)->m8($r);
    $y = $y->mul($x)->m9($x);
  }
  return $x;
}
sub m8 {
  my ($x, $r) = @_;
  my $class = ref $x;
  my $y = $class->new;
  while ($r) {
    $x = $x->mul($y)->m9($r);
    $y = $y->mul($x)->m10($x);
  }
  return $x;
}
sub m9 {
  my ($x, $r) = @_;
  my $class = ref $x;
  my $y = $class->new;
  while ($r) {
    $x = $x->mul($y)->m10($r);
    $y = $y->mul($x)->m11($x);
  }
  return $x;
}
sub m10 {
  my ($x, $r) = @_;
  my $class = ref $x;
  my $y = $class->new;
  while ($r) {
    $x = $x->mul($y)->m11($r);
    $y = $y->mul($x)->m12($x);
  }
  return $x;
}
sub m11 {
  my ($x, $r) = @_;
  my $class = ref $x;
  my $y = $class->new;
  while ($r) {
    $x = $x->mul($y)->m12($r);
    $y = $y->mul($x)->m13($x);
  }
  return $x;
}
sub m12 {
  my ($x, $r) = @_;
  my $class = ref $x;
  my $y = $class->new;
  while ($r) {
    $x = $x->mul($y)->m13($r);
    $y = $y->mul($x)->m14($x);
  }
  return $x;
}
sub m13 {
  my ($x, $r) = @_;
  my $class = ref $x;
  my $y = $class->new;
  while ($r) {
    $x = $x->mul($y)->m14($r);
    $y = $y->mul($x)->m15($x);
  }
  return $x;
}
sub m14 {
  my ($x, $r) = @_;
  my $class = ref $x;
  my $y = $class->new;
  while ($r) {
    $x = $x->mul($y)->m15($r);
    $y = $y->mul($x)->m0($x);
  }
  return $x;
}
sub m15 {
  my ($x, $r) = @_;
  my $class = ref $x;
  my $y = $class->new;
  while ($r) {
    $x = $x->mul($y)->m0($r);
    $y = $y->mul($x)->m1($x);
  }
  return $x;
}
1;
