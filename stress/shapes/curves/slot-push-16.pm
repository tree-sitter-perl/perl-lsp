# slot-push: a push under each of N keys of one slot (here 16) where the slot's base is a held value (a
# sub's answer still being solved): the slot's writes are one solver unknown.
package Push;
use strict;
use warnings;
sub new { my ($c, @k) = @_; my $s = bless {}, $c; $s->{d} = $s->mk;
  push @{ $s->{d}{k1} }, $k[1];
  push @{ $s->{d}{k2} }, $k[2];
  push @{ $s->{d}{k3} }, $k[3];
  push @{ $s->{d}{k4} }, $k[4];
  push @{ $s->{d}{k5} }, $k[5];
  push @{ $s->{d}{k6} }, $k[6];
  push @{ $s->{d}{k7} }, $k[7];
  push @{ $s->{d}{k8} }, $k[8];
  push @{ $s->{d}{k9} }, $k[9];
  push @{ $s->{d}{k10} }, $k[10];
  push @{ $s->{d}{k11} }, $k[11];
  push @{ $s->{d}{k12} }, $k[12];
  push @{ $s->{d}{k13} }, $k[13];
  push @{ $s->{d}{k14} }, $k[14];
  push @{ $s->{d}{k15} }, $k[15];
  push @{ $s->{d}{k16} }, $k[16];
  return $s }
sub mk { my $s = shift; return $s->{d} || {} }
sub d { my $s = shift; return $s->{d} }
sub use_it { my $o = Push->new(1); return $o->d->{k1}->foo }
1;
