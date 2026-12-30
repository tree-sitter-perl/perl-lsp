# unguarded-writes: a hash written one key at a time, each key read back right
# after its write, N times (here 16). Every read lays the writes before it.
package Unguarded;
use strict;
use warnings;
sub fill {
  my %h;
  $h{k1} = 1;
  my $r1 = $h{k1};
  $h{k2} = 2;
  my $r2 = $h{k2};
  $h{k3} = 3;
  my $r3 = $h{k3};
  $h{k4} = 4;
  my $r4 = $h{k4};
  $h{k5} = 5;
  my $r5 = $h{k5};
  $h{k6} = 6;
  my $r6 = $h{k6};
  $h{k7} = 7;
  my $r7 = $h{k7};
  $h{k8} = 8;
  my $r8 = $h{k8};
  $h{k9} = 9;
  my $r9 = $h{k9};
  $h{k10} = 10;
  my $r10 = $h{k10};
  $h{k11} = 11;
  my $r11 = $h{k11};
  $h{k12} = 12;
  my $r12 = $h{k12};
  $h{k13} = 13;
  my $r13 = $h{k13};
  $h{k14} = 14;
  my $r14 = $h{k14};
  $h{k15} = 15;
  my $r15 = $h{k15};
  $h{k16} = 16;
  my $r16 = $h{k16};
  return \%h;
}
1;
