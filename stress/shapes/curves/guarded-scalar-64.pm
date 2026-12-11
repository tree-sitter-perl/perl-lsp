# guarded-scalar: a scalar written under N guards, one write per `if`. Grows
# with the guards: 64 here.
package Guarded;
use strict;
use warnings;
sub read_def {
  my ($file) = @_;
  my $s;
  if ($file) { $s = 0 }
  if ($file) { $s = 1 }
  if ($file) { $s = 2 }
  if ($file) { $s = 3 }
  if ($file) { $s = 4 }
  if ($file) { $s = 5 }
  if ($file) { $s = 6 }
  if ($file) { $s = 7 }
  if ($file) { $s = 8 }
  if ($file) { $s = 9 }
  if ($file) { $s = 10 }
  if ($file) { $s = 11 }
  if ($file) { $s = 12 }
  if ($file) { $s = 13 }
  if ($file) { $s = 14 }
  if ($file) { $s = 15 }
  if ($file) { $s = 16 }
  if ($file) { $s = 17 }
  if ($file) { $s = 18 }
  if ($file) { $s = 19 }
  if ($file) { $s = 20 }
  if ($file) { $s = 21 }
  if ($file) { $s = 22 }
  if ($file) { $s = 23 }
  if ($file) { $s = 24 }
  if ($file) { $s = 25 }
  if ($file) { $s = 26 }
  if ($file) { $s = 27 }
  if ($file) { $s = 28 }
  if ($file) { $s = 29 }
  if ($file) { $s = 30 }
  if ($file) { $s = 31 }
  if ($file) { $s = 32 }
  if ($file) { $s = 33 }
  if ($file) { $s = 34 }
  if ($file) { $s = 35 }
  if ($file) { $s = 36 }
  if ($file) { $s = 37 }
  if ($file) { $s = 38 }
  if ($file) { $s = 39 }
  if ($file) { $s = 40 }
  if ($file) { $s = 41 }
  if ($file) { $s = 42 }
  if ($file) { $s = 43 }
  if ($file) { $s = 44 }
  if ($file) { $s = 45 }
  if ($file) { $s = 46 }
  if ($file) { $s = 47 }
  if ($file) { $s = 48 }
  if ($file) { $s = 49 }
  if ($file) { $s = 50 }
  if ($file) { $s = 51 }
  if ($file) { $s = 52 }
  if ($file) { $s = 53 }
  if ($file) { $s = 54 }
  if ($file) { $s = 55 }
  if ($file) { $s = 56 }
  if ($file) { $s = 57 }
  if ($file) { $s = 58 }
  if ($file) { $s = 59 }
  if ($file) { $s = 60 }
  if ($file) { $s = 61 }
  if ($file) { $s = 62 }
  if ($file) { $s = 63 }
  return $s;
}
sub use_it { my $s = read_def('x'); return $s }
1;
