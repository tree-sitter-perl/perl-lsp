package Shop::Voucher;
use strict;
use warnings;
use Shop::Discount;

# Works on a class name and on an object.
sub new {
    my $proto = shift;
    my $class = ref($proto) || $proto;
    return bless {@_}, $class;
}

sub copies {
    my ( $self, $count ) = @_;
    return map { $self->new(%$self) } 1 .. $count;
}

sub describe {
    my ($self) = @_;
    return { worth => $self->{worth} };
}

package Shop::Voucher::Gift;
our @ISA = ('Shop::Voucher');

sub new {
    my $proto = shift;
    my $class = ref($proto) || $proto;
    return $class->SUPER::new(@_);
}

sub wrap { return 'ribbon' }

# A discount first, a voucher second.
package Shop::Voucher::Combo;
our @ISA = ( 'Shop::Discount', 'Shop::Voucher' );

1;
