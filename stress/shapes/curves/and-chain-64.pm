use strict;
use warnings;
package AndChain64;
# and-chain: one test of 64 keys, each place proved by its own term: the ways the test can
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
        && $h->{k16}
        && $h->{k17}
        && $h->{k18}
        && $h->{k19}
        && $h->{k20}
        && $h->{k21}
        && $h->{k22}
        && $h->{k23}
        && $h->{k24}
        && $h->{k25}
        && $h->{k26}
        && $h->{k27}
        && $h->{k28}
        && $h->{k29}
        && $h->{k30}
        && $h->{k31}
        && $h->{k32}
        && $h->{k33}
        && $h->{k34}
        && $h->{k35}
        && $h->{k36}
        && $h->{k37}
        && $h->{k38}
        && $h->{k39}
        && $h->{k40}
        && $h->{k41}
        && $h->{k42}
        && $h->{k43}
        && $h->{k44}
        && $h->{k45}
        && $h->{k46}
        && $h->{k47}
        && $h->{k48}
        && $h->{k49}
        && $h->{k50}
        && $h->{k51}
        && $h->{k52}
        && $h->{k53}
        && $h->{k54}
        && $h->{k55}
        && $h->{k56}
        && $h->{k57}
        && $h->{k58}
        && $h->{k59}
        && $h->{k60}
        && $h->{k61}
        && $h->{k62}
        && $h->{k63}
    ) {
        return $h->{k0};
    }
    return;
}
1;
