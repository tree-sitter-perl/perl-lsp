package Grow;
# A sub that calls itself on one argument more each time, asked from its own
# file and from another: no two of its calls are the same question.
use GrowUser;
sub grow { my @a = @_; return \@a if @a > 3; return grow(@a, 'z') }
sub start { my $all = grow({ k => 1 }); return $all->[0]{k} }
1;
