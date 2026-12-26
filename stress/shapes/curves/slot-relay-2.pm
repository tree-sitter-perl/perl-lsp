# slot-relay: a slot written N times (here 2) where the slot's base is a held value (a
# sub's answer still being solved): the slot's writes are one solver unknown.
package Relay;
use strict;
use warnings;
sub new { my ($c, @k) = @_; my $s = bless {}, $c; $s->{d} = $s->mk;
  $s->{d}{k1} = $k[1];
  $s->{d}{k2} = $k[2];
  return $s }
sub mk { my $s = shift; return $s->{d} || {} }
sub d { my $s = shift; return $s->{d} }
sub use_it { my $o = Relay->new(1); return $o->d->{k1}->foo }
1;
