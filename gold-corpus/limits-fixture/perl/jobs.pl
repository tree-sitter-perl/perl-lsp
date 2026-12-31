use strict;
use warnings;

do './nojobs.pl' if -e './nojobs.pl';
foreach my $j (jobs()) { print $j->{name} }
