# mutator: a self-recursive method that reassigns $x from method calls in loops.
# Grows with the number of loops: 40 here.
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
  while ($y->is_pos()) {
    $x = $x->bm10($y);
  }
  while ($y->is_pos()) {
    $x = $x->bm11($y);
  }
  while ($y->is_pos()) {
    $x = $x->bm12($y);
  }
  while ($y->is_pos()) {
    $x = $x->bm13($y);
  }
  while ($y->is_pos()) {
    $x = $x->bm14($y);
  }
  while ($y->is_pos()) {
    $x = $x->bm15($y);
  }
  while ($y->is_pos()) {
    $x = $x->bm16($y);
  }
  while ($y->is_pos()) {
    $x = $x->bm17($y);
  }
  while ($y->is_pos()) {
    $x = $x->bm18($y);
  }
  while ($y->is_pos()) {
    $x = $x->bm19($y);
  }
  while ($y->is_pos()) {
    $x = $x->bm20($y);
  }
  while ($y->is_pos()) {
    $x = $x->bm21($y);
  }
  while ($y->is_pos()) {
    $x = $x->bm22($y);
  }
  while ($y->is_pos()) {
    $x = $x->bm23($y);
  }
  while ($y->is_pos()) {
    $x = $x->bm24($y);
  }
  while ($y->is_pos()) {
    $x = $x->bm25($y);
  }
  while ($y->is_pos()) {
    $x = $x->bm26($y);
  }
  while ($y->is_pos()) {
    $x = $x->bm27($y);
  }
  while ($y->is_pos()) {
    $x = $x->bm28($y);
  }
  while ($y->is_pos()) {
    $x = $x->bm29($y);
  }
  while ($y->is_pos()) {
    $x = $x->bm30($y);
  }
  while ($y->is_pos()) {
    $x = $x->bm31($y);
  }
  while ($y->is_pos()) {
    $x = $x->bm32($y);
  }
  while ($y->is_pos()) {
    $x = $x->bm33($y);
  }
  while ($y->is_pos()) {
    $x = $x->bm34($y);
  }
  while ($y->is_pos()) {
    $x = $x->bm35($y);
  }
  while ($y->is_pos()) {
    $x = $x->bm36($y);
  }
  while ($y->is_pos()) {
    $x = $x->bm37($y);
  }
  while ($y->is_pos()) {
    $x = $x->bm38($y);
  }
  while ($y->is_pos()) {
    $x = $x->bm39($y);
  }
  return bless { sign => $x->{_es}, _m => $x->{_e} }, $class;
}
sub bdstr {
  my ($class, $x) = ref($_[0]) ? (ref($_[0]), @_) : objectify(1, @_);
  return $x->{_m};
}
1;
