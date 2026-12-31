package Shop::Shelf;
use strict;
use warnings;

# Keeps whatever it is given.
sub new {
    my $class = shift;
    return bless {@_}, $class;
}

1;
