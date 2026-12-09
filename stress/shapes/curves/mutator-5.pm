# mutator: a self-recursive method that reassigns $x from method calls in loops.
# Grows with the number of loops: 5 here.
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
    $x = $x->bmul($y);
  }
  while ($y->is_pos()) {
    $x = $x->bdiv($y);
  }
  while ($y->is_pos()) {
    $x = $x->bsub($y);
  }
  while ($y->is_pos()) {
    $x = $x->bpow($y);
  }
  while ($y->is_pos()) {
    $x = $x->bmod($y);
  }
  return bless { sign => $x->{_es}, _m => $x->{_e} }, $class;
}
sub bdstr {
  my ($class, $x) = ref($_[0]) ? (ref($_[0]), @_) : objectify(1, @_);
  return $x->{_m};
}
1;
