package GrowUser;
use Grow;
sub start { my $all = Grow::grow({ k => 1 }); return $all->[0]{k} }
1;
