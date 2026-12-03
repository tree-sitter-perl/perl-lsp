package Shop::Money;
use strict;
use warnings;
use Exporter 'import';

our @EXPORT_OK = qw(format_price);

my %SYMBOL = ( EUR => '€', GBP => '£', USD => '$' );

# Same name as Shop::Util's, but with the currency's symbol: "€12.50".
sub format_price {
    my ( $amount, $currency ) = @_;
    $currency //= 'USD';
    return sprintf '%s%.2f', $SYMBOL{$currency} // "$currency ", $amount;
}

1;
