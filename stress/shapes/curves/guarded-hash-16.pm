# guarded-hash: a hash written under N guards, one key per `if`, read whole
# (`\%data`) and by one key. Grows with the guards: 16 here.
package Guarded;
use strict;
use warnings;
sub read_def {
  my ($file) = @_;
  my %data;
  if ($file) { $data{k0} = 'N' }
  if ($file) { $data{k1} = 'N' }
  if ($file) { $data{k2} = 'N' }
  if ($file) { $data{k3} = 'N' }
  if ($file) { $data{k4} = 'N' }
  if ($file) { $data{k5} = 'N' }
  if ($file) { $data{k6} = 'N' }
  if ($file) { $data{k7} = 'N' }
  if ($file) { $data{k8} = 'N' }
  if ($file) { $data{k9} = 'N' }
  if ($file) { $data{k10} = 'N' }
  if ($file) { $data{k11} = 'N' }
  if ($file) { $data{k12} = 'N' }
  if ($file) { $data{k13} = 'N' }
  if ($file) { $data{k14} = 'N' }
  if ($file) { $data{k15} = 'N' }
  return ($data{k0}, \%data);
}
sub use_it { my ($k, $d) = read_def('x'); return $d->{k1} }
1;
