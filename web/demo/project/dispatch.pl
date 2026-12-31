#!/usr/bin/env perl
use v5.36;
use lib 'lib';

use Shop::Cart;
use Shop::Discount::Fixed;
use Shop::Discount::Percent;
use Shop::Shelf;
use Shop::Util qw(format_price);

use constant WELCOME => 'Shop::Discount::Percent';

# Perl code often keeps classes and subs in a hash and picks one by a string.

# Two classes by name.
my %class_for = (
    percent => 'Shop::Discount::Percent',
    fixed   => 'Shop::Discount::Fixed',
);

sub rate_for ($kind) {
    if ( $kind eq 'percent' ) {
        my $percent = $class_for{$kind}->new( rate => 10 );
        return $percent->rate;
    }
    return 0;
}

# Two subs by name.
my %make = (
    percent => sub { Shop::Discount::Percent->new( rate => 10 ) },
    fixed   => sub { Shop::Discount::Fixed->new( amount => 5 ) },
);

sub make_deal ($kind) {
    my $made = $make{$kind}->();
    return $made->describe;
}

# WELCOME holds a class name.
my $welcome = WELCOME->new( rate => 5 );
print $welcome->describe, "\n";

# What new() was given is still in the object.
my $shelf = Shop::Shelf->new( cart => Shop::Cart->new( currency => 'EUR' ) );
my $kept  = $shelf->{cart};

# This sub reads a key from its argument, so a plain string kills it.
sub greeting { my ($customer) = @_; return "Hello, $customer->{name}" }
print greeting( { name => 'Ada' } ), "\n";
print greeting('Ada'), "\n";

# No parentheses, and a built-in: both have signature help.
my $label = format_price 12.5, 'EUR';
my @codes = map lc, qw(EUR USD);

# Shop::Backlog has no `use` line above. Completing its name adds one.
my $backlog = Shop::Backlog->new;
