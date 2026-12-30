package Defaults2;
# A method that sets defaults and calls itself with what they came to: what is
# passed on is a list of the hash, laid in the hash again (RT's Crypt.pm).
use strict;
use warnings;

sub find {
    my $self = shift;
    my %args = (
        key1 => undef,
        key2 => undef,
        @_
    );
    my @found;
    push @found, $self->find(%args, key1 => $_) foreach @{ $args{key1} };
    push @found, $self->find(%args, key2 => $_) foreach @{ $args{key2} };
    return @found;
}

sub all {
    my $self = shift;
    foreach my $one ($self->find(key1 => [1])) {
        print $one->{name};
    }
}

1;
