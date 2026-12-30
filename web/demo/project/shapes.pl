#!/usr/bin/env perl
use strict;
use warnings;
use lib 'lib';

use Shop::Discount::Fixed;
use Shop::Discount::Percent;
use Shop::Shipping;

# One of two classes, depending on the code.
sub pick_discount {
    my ($code) = @_;
    return Shop::Discount::Percent->new( rate => 10 ) if $code =~ /%$/;
    return Shop::Discount::Fixed->new( amount => 5 );
}

my $discount = pick_discount('10%');
print $discount->describe, "\n";
print $discount->rate, "\n";

# A hash that is built up over several statements.
my $settings = { port => 8080 };
$settings->{host} = 'localhost';
push @{ $settings->{paths} }, '/static';
my $port = $settings->{port};

# Named arguments: the keys a sub reads are the keys a call may pass.
my $shipping = Shop::Shipping->new( carrier => 'dhl', );

# A list return types each variable it is unpacked into.
my ( $price, $route ) = $shipping->quote( weight => 2, zone => 'US' );

# A literal can hold a call to a sub declared further down.
my $page = { title => 'Checkout', discount => welcome_discount() };
print $page->{discount}->describe, "\n";

sub welcome_discount { Shop::Discount::Percent->new( rate => 5 ) }

# Two names for one hash: a key written through $gift is in %order too.
my %order = ( options => { wrap => 1 } );
my $gift  = $order{options};
$gift->{note} = 'Happy birthday';
print $order{options}{wrap}, "\n";

# A reference handed to a callback nobody can see: its keys may change.
my %hooks;
my %seen = ( tea => 1 );
$hooks{audit}->( \%seen );
print $seen{tea}, "\n";

# Two subs that call each other are solved together.
sub ping { my ($n) = @_; return $n ? pong( $n - 1 ) : Shop::Discount::Fixed->new( amount => 1 ) }
sub pong { my ($n) = @_; return ping($n) }
my $bounced = ping(3);

# clone() builds a new object of whatever class it is called on.
my $twin = Shop::Discount::Percent->new( rate => 10 )->clone;
