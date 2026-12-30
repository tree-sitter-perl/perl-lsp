# modifiers: a statement behind an `if` or an `unless`, whose test runs before
# it and is spelled past it. Each test reads `$o` as the line before left it.
# Grows with the lines: 16 of each here.
package Modifiers;
use strict;
use warnings;
sub fill {
  my ($o) = @_;
  my @l;
  push @l, { k0 => 1 }, [0] if $o->{a0};
  $o->{b0} = 0 unless $o->{c0};
  push @l, { k1 => 1 }, [1] if $o->{a1};
  $o->{b1} = 1 unless $o->{c1};
  push @l, { k2 => 1 }, [2] if $o->{a2};
  $o->{b2} = 2 unless $o->{c2};
  push @l, { k3 => 1 }, [3] if $o->{a3};
  $o->{b3} = 3 unless $o->{c3};
  push @l, { k4 => 1 }, [4] if $o->{a4};
  $o->{b4} = 4 unless $o->{c4};
  push @l, { k5 => 1 }, [5] if $o->{a5};
  $o->{b5} = 5 unless $o->{c5};
  push @l, { k6 => 1 }, [6] if $o->{a6};
  $o->{b6} = 6 unless $o->{c6};
  push @l, { k7 => 1 }, [7] if $o->{a7};
  $o->{b7} = 7 unless $o->{c7};
  push @l, { k8 => 1 }, [8] if $o->{a8};
  $o->{b8} = 8 unless $o->{c8};
  push @l, { k9 => 1 }, [9] if $o->{a9};
  $o->{b9} = 9 unless $o->{c9};
  push @l, { k10 => 1 }, [10] if $o->{a10};
  $o->{b10} = 10 unless $o->{c10};
  push @l, { k11 => 1 }, [11] if $o->{a11};
  $o->{b11} = 11 unless $o->{c11};
  push @l, { k12 => 1 }, [12] if $o->{a12};
  $o->{b12} = 12 unless $o->{c12};
  push @l, { k13 => 1 }, [13] if $o->{a13};
  $o->{b13} = 13 unless $o->{c13};
  push @l, { k14 => 1 }, [14] if $o->{a14};
  $o->{b14} = 14 unless $o->{c14};
  push @l, { k15 => 1 }, [15] if $o->{a15};
  $o->{b15} = 15 unless $o->{c15};
  return $l[-1];
}
1;
