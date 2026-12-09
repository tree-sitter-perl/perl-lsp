use v5.42;
use experimental 'class';

class Shop::Order;

use Shop::Util qw(format_price);

field $cart     :param :reader;
field $customer :param :reader;
field $placed   :reader = time;

method summary {
    my $totals = $cart->totals;
    return sprintf '%s owes %s', $customer, format_price( $totals->{total}, $cart->currency );
}

# A lexical method: private to this class, called as $self->&name.
my method total {
    return $cart->totals->{total};
}

method is_free {
    return $self->&total == 0;
}

1;
