package WriteChain16;
use strict;
use warnings;
# write-chain: one test of 16 terms, each writing a variable of its own: every term is a
# branch of the test, and each variable joins once where the test ends, not in each of them.

package Made {
    sub new { return bless {}, shift }
    sub go { return 1 }
}

sub run {
    my ($x0, $x1, $x2, $x3, $x4, $x5, $x6, $x7, $x8, $x9, $x10, $x11, $x12, $x13, $x14, $x15);
    if (($x0 = Made->new)
        && ($x1 = Made->new)
        && ($x2 = Made->new)
        && ($x3 = Made->new)
        && ($x4 = Made->new)
        && ($x5 = Made->new)
        && ($x6 = Made->new)
        && ($x7 = Made->new)
        && ($x8 = Made->new)
        && ($x9 = Made->new)
        && ($x10 = Made->new)
        && ($x11 = Made->new)
        && ($x12 = Made->new)
        && ($x13 = Made->new)
        && ($x14 = Made->new)
        && ($x15 = Made->new)) {
        return $x0->go + $x15->go;
    }
    return $x1;
}

1;
