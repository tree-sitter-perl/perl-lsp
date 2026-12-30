use strict;
use warnings;
use lib 'lib';
use Maker;
use GrownMaker;

my $plain   = Maker->new->make;
my $wrapped = GrownMaker->new->make;
my $reached = GrownMaker->new->through_self;

print join(' ', ref $plain, ref $wrapped, ref $reached), "\n";
