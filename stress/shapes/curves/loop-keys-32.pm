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
        $self->{k7} = $line if $self->{k8};
        push @{ $self->{l7} }, $self->{k7};
        $self->{k8} = $line if $self->{k9};
        push @{ $self->{l8} }, $self->{k8};
        $self->{k9} = $line if $self->{k10};
        push @{ $self->{l9} }, $self->{k9};
        $self->{k10} = $line if $self->{k11};
        push @{ $self->{l10} }, $self->{k10};
        $self->{k11} = $line if $self->{k12};
        push @{ $self->{l11} }, $self->{k11};
        $self->{k12} = $line if $self->{k13};
        push @{ $self->{l12} }, $self->{k12};
        $self->{k13} = $line if $self->{k14};
        push @{ $self->{l13} }, $self->{k13};
        $self->{k14} = $line if $self->{k15};
        push @{ $self->{l14} }, $self->{k14};
        $self->{k15} = $line if $self->{k16};
        push @{ $self->{l15} }, $self->{k15};
        $self->{k16} = $line if $self->{k17};
        push @{ $self->{l16} }, $self->{k16};
        $self->{k17} = $line if $self->{k18};
        push @{ $self->{l17} }, $self->{k17};
        $self->{k18} = $line if $self->{k19};
        push @{ $self->{l18} }, $self->{k18};
        $self->{k19} = $line if $self->{k20};
        push @{ $self->{l19} }, $self->{k19};
        $self->{k20} = $line if $self->{k21};
        push @{ $self->{l20} }, $self->{k20};
        $self->{k21} = $line if $self->{k22};
        push @{ $self->{l21} }, $self->{k21};
        $self->{k22} = $line if $self->{k23};
        push @{ $self->{l22} }, $self->{k22};
        $self->{k23} = $line if $self->{k24};
        push @{ $self->{l23} }, $self->{k23};
        $self->{k24} = $line if $self->{k25};
        push @{ $self->{l24} }, $self->{k24};
        $self->{k25} = $line if $self->{k26};
        push @{ $self->{l25} }, $self->{k25};
        $self->{k26} = $line if $self->{k27};
        push @{ $self->{l26} }, $self->{k26};
        $self->{k27} = $line if $self->{k28};
        push @{ $self->{l27} }, $self->{k27};
        $self->{k28} = $line if $self->{k29};
        push @{ $self->{l28} }, $self->{k28};
        $self->{k29} = $line if $self->{k30};
        push @{ $self->{l29} }, $self->{k29};
        $self->{k30} = $line if $self->{k31};
        push @{ $self->{l30} }, $self->{k30};
        $self->{k31} = $line if $self->{k0};
        push @{ $self->{l31} }, $self->{k31};
    }
    return $self;
}
1;
