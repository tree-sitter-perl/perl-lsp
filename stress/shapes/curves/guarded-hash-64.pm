# guarded-hash: a hash written under N guards, one key per `if`, read whole
# (`\%data`) and by one key. Grows with the guards: 64 here.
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
  if ($file) { $data{k16} = 'N' }
  if ($file) { $data{k17} = 'N' }
  if ($file) { $data{k18} = 'N' }
  if ($file) { $data{k19} = 'N' }
  if ($file) { $data{k20} = 'N' }
  if ($file) { $data{k21} = 'N' }
  if ($file) { $data{k22} = 'N' }
  if ($file) { $data{k23} = 'N' }
  if ($file) { $data{k24} = 'N' }
  if ($file) { $data{k25} = 'N' }
  if ($file) { $data{k26} = 'N' }
  if ($file) { $data{k27} = 'N' }
  if ($file) { $data{k28} = 'N' }
  if ($file) { $data{k29} = 'N' }
  if ($file) { $data{k30} = 'N' }
  if ($file) { $data{k31} = 'N' }
  if ($file) { $data{k32} = 'N' }
  if ($file) { $data{k33} = 'N' }
  if ($file) { $data{k34} = 'N' }
  if ($file) { $data{k35} = 'N' }
  if ($file) { $data{k36} = 'N' }
  if ($file) { $data{k37} = 'N' }
  if ($file) { $data{k38} = 'N' }
  if ($file) { $data{k39} = 'N' }
  if ($file) { $data{k40} = 'N' }
  if ($file) { $data{k41} = 'N' }
  if ($file) { $data{k42} = 'N' }
  if ($file) { $data{k43} = 'N' }
  if ($file) { $data{k44} = 'N' }
  if ($file) { $data{k45} = 'N' }
  if ($file) { $data{k46} = 'N' }
  if ($file) { $data{k47} = 'N' }
  if ($file) { $data{k48} = 'N' }
  if ($file) { $data{k49} = 'N' }
  if ($file) { $data{k50} = 'N' }
  if ($file) { $data{k51} = 'N' }
  if ($file) { $data{k52} = 'N' }
  if ($file) { $data{k53} = 'N' }
  if ($file) { $data{k54} = 'N' }
  if ($file) { $data{k55} = 'N' }
  if ($file) { $data{k56} = 'N' }
  if ($file) { $data{k57} = 'N' }
  if ($file) { $data{k58} = 'N' }
  if ($file) { $data{k59} = 'N' }
  if ($file) { $data{k60} = 'N' }
  if ($file) { $data{k61} = 'N' }
  if ($file) { $data{k62} = 'N' }
  if ($file) { $data{k63} = 'N' }
  return ($data{k0}, \%data);
}
sub use_it { my ($k, $d) = read_def('x'); return $d->{k1} }
1;
