# A loop that writes many keys of the object it asks for its next line.
package Loop;
use strict; use warnings;
our $Only = __PACKAGE__->new;
sub new { return bless {}, shift }
sub next_line { my $self = shift; return shift @{ $self->{lines} } }
sub keep { my ($self, $x) = @_; $self->{last} = $x; return $self }
sub run {
    my $self;
    if (@_ % 2) { my $given = shift; $self = ref($given) ? $given : $given->new } else { $self = $Only }
    while (my $line = $self->next_line) {
        ($self, $line) = ($self->keep($line), $line);
        $self->{k0} = $line if $self->{k1};
        push @{ $self->{l0} }, $self->{k0};
        $self->{k1} = $line if $self->{k2};
        push @{ $self->{l1} }, $self->{k1};
        $self->{k2} = $line if $self->{k3};
        push @{ $self->{l2} }, $self->{k2};
        $self->{k3} = $line if $self->{k4};
        push @{ $self->{l3} }, $self->{k3};
        $self->{k4} = $line if $self->{k5};
        push @{ $self->{l4} }, $self->{k4};
        $self->{k5} = $line if $self->{k6};
        push @{ $self->{l5} }, $self->{k5};
        $self->{k6} = $line if $self->{k7};
        push @{ $self->{l6} }, $self->{k6};
        $self->{k7} = $line if $self->{k0};
        push @{ $self->{l7} }, $self->{k7};
    }
    return $self;
}
1;
