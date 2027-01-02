use strict;
use warnings;
require Minion;
require './callers.pl';

my $minion = Minion->new;
$minion->enqueue(mail => [Bug->new]);
