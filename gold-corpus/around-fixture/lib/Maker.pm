package Maker;
use Moo;
use Things;

sub make { return Kid->new }

sub through_self { my $self = shift; return $self->make }

1;
