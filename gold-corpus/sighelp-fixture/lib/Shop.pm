package Shop;
use strict;
use warnings;
use Exporter 'import';
use Cart;
our @EXPORT_OK = ('shop_total');

sub shop_total { my ($price, $count) = @_; return $price * $count }

sub fill {
    my ($cart) = @_;
    Cart::add $cart, 'tea', 2;
    return shop_total 3, 4;
}

1;
