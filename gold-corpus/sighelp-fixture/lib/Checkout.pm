package Checkout;
use strict;
use warnings;
use Shop 'shop_total';

sub pay {
    my ($text) = @_;
    my $all  = shop_total 5, 6;
    my $many = shop_total(1, 2, 3);
    print STDERR "paid $all\n";
    my $short = substr $text, 0, 3;
    return shop_total 7, 
}

1;
