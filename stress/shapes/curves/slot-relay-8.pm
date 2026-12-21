# slot-relay: a slot written N times (here 8) where the slot's base is a held value (a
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
  return $s }
sub mk { my $s = shift; return $s->{d} || {} }
sub d { my $s = shift; return $s->{d} }
sub use_it { my $o = Relay->new(1); return $o->d }
1;
