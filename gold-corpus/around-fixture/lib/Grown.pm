package Grown;
use Moo::Role;
use Things;

requires 'make';

around make => sub {
    my ($orig, $self, @rest) = @_;
    my $kid = $self->$orig(@rest);
    return $kid->parent;
};

1;
