use strict;
use warnings;

sub first_of { my ($list) = @_; return $list->[0] }

my $f = \&first_of;
$f->({});
