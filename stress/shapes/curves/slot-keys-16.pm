# slot-keys: N subs (here 16) each write a key of one hash the object holds, and
# another reads one: the hash is one unknown that lays each write once.
package SlotKeys;
use strict;
use warnings;
sub new { my $c = shift; return bless { ctx => {} }, $c }
sub ctx { my $s = shift; return $s->{ctx} }
sub w1 { my $s = shift; $s->ctx->{k1} = 1; return $s->ctx->{k1} }
sub w2 { my $s = shift; $s->ctx->{k2} = 2; return $s->ctx->{k2} }
sub w3 { my $s = shift; $s->ctx->{k3} = 3; return $s->ctx->{k3} }
sub w4 { my $s = shift; $s->ctx->{k4} = 4; return $s->ctx->{k4} }
sub w5 { my $s = shift; $s->ctx->{k5} = 5; return $s->ctx->{k5} }
sub w6 { my $s = shift; $s->ctx->{k6} = 6; return $s->ctx->{k6} }
sub w7 { my $s = shift; $s->ctx->{k7} = 7; return $s->ctx->{k7} }
sub w8 { my $s = shift; $s->ctx->{k8} = 8; return $s->ctx->{k8} }
sub w9 { my $s = shift; $s->ctx->{k9} = 9; return $s->ctx->{k9} }
sub w10 { my $s = shift; $s->ctx->{k10} = 10; return $s->ctx->{k10} }
sub w11 { my $s = shift; $s->ctx->{k11} = 11; return $s->ctx->{k11} }
sub w12 { my $s = shift; $s->ctx->{k12} = 12; return $s->ctx->{k12} }
sub w13 { my $s = shift; $s->ctx->{k13} = 13; return $s->ctx->{k13} }
sub w14 { my $s = shift; $s->ctx->{k14} = 14; return $s->ctx->{k14} }
sub w15 { my $s = shift; $s->ctx->{k15} = 15; return $s->ctx->{k15} }
sub w16 { my $s = shift; $s->ctx->{k16} = 16; return $s->ctx->{k16} }
sub r { my $s = shift; my $x = $s->ctx; return $x->{k1} }
1;
