package Things;
use strict;
use warnings;

package Folk;
sub new { return bless {}, shift }

package Kid;
sub new    { return bless {}, shift }
sub parent { return Folk->new }

1;
