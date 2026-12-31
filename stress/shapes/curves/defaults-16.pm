package Defaults16;
# A method that sets defaults and calls itself with what they came to: what is
# passed on is a list of the hash, laid in the hash again (RT's Crypt.pm).
use strict;
use warnings;

sub find {
    my $self = shift;
    my %args = (
        key1 => undef,
        key2 => undef,
        key3 => undef,
        key4 => undef,
        key5 => undef,
        key6 => undef,
        key7 => undef,
        key8 => undef,
        key9 => undef,
        key10 => undef,
        key11 => undef,
        key12 => undef,
        key13 => undef,
        key14 => undef,
        key15 => undef,
        key16 => undef,
        @_
    );
    my @found;
    push @found, $self->find(%args, key1 => $_) foreach @{ $args{key1} };
    push @found, $self->find(%args, key2 => $_) foreach @{ $args{key2} };
    push @found, $self->find(%args, key3 => $_) foreach @{ $args{key3} };
    push @found, $self->find(%args, key4 => $_) foreach @{ $args{key4} };
    push @found, $self->find(%args, key5 => $_) foreach @{ $args{key5} };
    push @found, $self->find(%args, key6 => $_) foreach @{ $args{key6} };
    push @found, $self->find(%args, key7 => $_) foreach @{ $args{key7} };
    push @found, $self->find(%args, key8 => $_) foreach @{ $args{key8} };
    push @found, $self->find(%args, key9 => $_) foreach @{ $args{key9} };
    push @found, $self->find(%args, key10 => $_) foreach @{ $args{key10} };
    push @found, $self->find(%args, key11 => $_) foreach @{ $args{key11} };
    push @found, $self->find(%args, key12 => $_) foreach @{ $args{key12} };
    push @found, $self->find(%args, key13 => $_) foreach @{ $args{key13} };
    push @found, $self->find(%args, key14 => $_) foreach @{ $args{key14} };
    push @found, $self->find(%args, key15 => $_) foreach @{ $args{key15} };
    push @found, $self->find(%args, key16 => $_) foreach @{ $args{key16} };
    return @found;
}

sub all {
    my $self = shift;
    foreach my $one ($self->find(key1 => [1])) {
        print $one->{name};
    }
}

1;
