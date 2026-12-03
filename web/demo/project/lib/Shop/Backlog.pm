package Shop::Backlog;
use strict;
use warnings;

# Orders waiting to ship, handed out as a linked list.
sub new {
    my ( $class, @orders ) = @_;
    return bless { orders => \@orders }, $class;
}

# Each entry holds the entry after it, so the list's type refers to itself.
sub entry {
    my ( $self, $at ) = @_;
    return undef if $at > $#{ $self->{orders} };
    return {
        order    => $self->{orders}[$at],
        attempts => 0,
        next     => $self->entry( $at + 1 ),
    };
}

sub third_in_line {
    my ($self) = @_;
    my $head = $self->entry(0);
    return $head->{next}{next}{order};
}

sub retry_second {
    my ($self) = @_;
    my $head = $self->entry(0);
    $head->{next}{attempts}++;
    return $head->{next}{order};
}

1;
