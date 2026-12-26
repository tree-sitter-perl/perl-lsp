use strict;
use warnings;
package AndChain16;
# and-chain: one test of 16 keys, each place proved by its own term: the ways the test can
# fail are as many, and each longer prefix of it is a branch with all of them.
sub ready {
    my ($h) = @_;
    if (
        $h->{k0}
        && $h->{k1}
        && $h->{k2}
        && $h->{k3}
        && $h->{k4}
        && $h->{k5}
        && $h->{k6}
        && $h->{k7}
        && $h->{k8}
        && $h->{k9}
        && $h->{k10}
        && $h->{k11}
        && $h->{k12}
        && $h->{k13}
        && $h->{k14}
        && $h->{k15}
    ) {
        return $h->{k0};
    }
    return;
}
1;
