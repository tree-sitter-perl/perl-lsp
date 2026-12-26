# slot-relay: a slot written N times (here 32) where the slot's base is a held value (a
# sub's answer still being solved): the slot's writes are one solver unknown.
package Relay;
use strict;
use warnings;
sub new { my ($c, @k) = @_; my $s = bless {}, $c; $s->{d} = $s->mk;
  $s->{d}{k1} = $k[1];
  $s->{d}{k2} = $k[2];
  $s->{d}{k3} = $k[3];
  $s->{d}{k4} = $k[4];
  $s->{d}{k5} = $k[5];
  $s->{d}{k6} = $k[6];
  $s->{d}{k7} = $k[7];
  $s->{d}{k8} = $k[8];
  $s->{d}{k9} = $k[9];
  $s->{d}{k10} = $k[10];
  $s->{d}{k11} = $k[11];
  $s->{d}{k12} = $k[12];
  $s->{d}{k13} = $k[13];
  $s->{d}{k14} = $k[14];
  $s->{d}{k15} = $k[15];
  $s->{d}{k16} = $k[16];
  $s->{d}{k17} = $k[17];
  $s->{d}{k18} = $k[18];
  $s->{d}{k19} = $k[19];
  $s->{d}{k20} = $k[20];
  $s->{d}{k21} = $k[21];
  $s->{d}{k22} = $k[22];
  $s->{d}{k23} = $k[23];
  $s->{d}{k24} = $k[24];
  $s->{d}{k25} = $k[25];
  $s->{d}{k26} = $k[26];
  $s->{d}{k27} = $k[27];
  $s->{d}{k28} = $k[28];
  $s->{d}{k29} = $k[29];
  $s->{d}{k30} = $k[30];
  $s->{d}{k31} = $k[31];
  $s->{d}{k32} = $k[32];
  return $s }
sub mk { my $s = shift; return $s->{d} || {} }
sub d { my $s = shift; return $s->{d} }
sub use_it { my $o = Relay->new(1); return $o->d->{k1}->foo }
1;
