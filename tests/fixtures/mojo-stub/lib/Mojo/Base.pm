package Mojo::Base;
sub import {}
sub new { my $class = shift; return bless {}, ref $class || $class }
sub attr {}
sub tap {}
1;
