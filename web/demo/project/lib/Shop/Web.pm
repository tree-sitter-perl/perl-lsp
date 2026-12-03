package Shop::Web;
use Mojo::Base 'Mojolicious', -signatures;

use Shop::Cart;
use Shop::Schema;
use Shop::Util qw(format_price);

# The catalog database, connected the first time it is asked for.
has schema => sub { Shop::Schema->connect('dbi:SQLite:shop.db') };

# A Mojolicious application. The framework sources ship with this page, so
# everything here resolves into real Mojolicious code.
sub startup ($self) {

    # A helper is callable on every controller; its return type follows it.
    $self->helper( current_cart => sub ($c) { Shop::Cart->new( currency => 'EUR' ) } );

    # The catalog, through the schema attribute above.
    $self->helper( products => sub ($c) { $self->schema->resultset('Product') } );

    # A helper can be a sub kept in a variable.
    my $price_in = sub ( $c, $amount, %opt ) { format_price( $amount, $opt{currency} // 'EUR' ) };
    $self->helper( price_in => $price_in );

    my $r = $self->routes;
    $r->get('/cart')->to('cart#show');
    $r->post('/cart/add')->to('cart#add');

    # Checkout routes share their controller: '#quote' is Cart's quote().
    my $checkout = $r->any('/checkout')->to('cart#');
    $checkout->get('/quote')->to('#quote');
}

1;
