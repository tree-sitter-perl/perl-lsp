package Shop::Web::Controller::Cart;
use Mojo::Base 'Mojolicious::Controller', -signatures;

use Mojo::Util qw(trim);
use Shop::Money qw(format_price);

sub show ($self) {
    my $cart = $self->current_cart;
    my $totals = $cart->totals;
    my $label  = format_price( $totals->{total}, 'EUR' );
    $self->render( json => { %$totals, label => $label } );
}

sub add ($self) {
    my $name = trim( $self->param('name') // '' );
    return $self->render( text => 'name is required', status => 400 ) unless length $name;
    $self->redirect_to('/cart');
}

sub quote ($self) {
    my $cart = $self->current_cart;
    $self->render( text => $self->price_in( $cart->totals->{total}, currency => 'GBP' ) );
}

1;
