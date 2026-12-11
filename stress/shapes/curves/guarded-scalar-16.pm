# guarded-scalar: a scalar written under N guards, one write per `if`. Grows
# with the guards: 16 here.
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
  return $s;
}
sub use_it { my $s = read_def('x'); return $s }
1;
