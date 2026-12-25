# mutator: a self-recursive method that reassigns $x from method calls in loops.
# Grows with the number of loops: 10 here.
package Num;
use strict;
use warnings;
our $downgrade;
sub badd {
  my ($class, $x, $y, @r) = ref($_[0]) ? (ref($_[0]), @_) : objectify(2, @_);
  return $downgrade->new($x->bdstr(), @r) if defined $downgrade;
  $x = $x->badd($y, @r) if $y->is_zero();
  $x->{_m} = $y->{_m};
  while ($y->is_pos()) {
    $x = $x->bm0($y);
  }
  while ($y->is_pos()) {
    $x = $x->bm1($y);
  }
  while ($y->is_pos()) {
    $x = $x->bm2($y);
  }
  while ($y->is_pos()) {
    $x = $x->bm3($y);
  }
  while ($y->is_pos()) {
    $x = $x->bm4($y);
  }
  while ($y->is_pos()) {
    $x = $x->bm5($y);
  }
  while ($y->is_pos()) {
    $x = $x->bm6($y);
  }
  while ($y->is_pos()) {
    $x = $x->bm7($y);
  }
  while ($y->is_pos()) {
    $x = $x->bm8($y);
  }
  while ($y->is_pos()) {
    $x = $x->bm9($y);
  }
  return bless { sign => $x->{_es}, _m => $x->{_e} }, $class;
}
sub bdstr {
  my ($class, $x) = ref($_[0]) ? (ref($_[0]), @_) : objectify(1, @_);
  return $x->{_m};
}
1;
