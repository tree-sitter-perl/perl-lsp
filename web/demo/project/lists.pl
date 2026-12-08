#!/usr/bin/env perl
use strict;
use warnings;
use lib 'lib';

use Shop::Item;

# push fills a list: every element is an item.
my @basket;
push @basket, Shop::Item->new( name => 'Tea', price => 4.5 );
push @basket, Shop::Item->new( name => 'Mug', price => 9 );

# One element, read by its index.
my $first = $basket[0];
print $first->label, "\n";

# The loop variable is an element.
for my $item (@basket) {
    print $item->name, "\n";
}

# map builds a list of shapes, one per item.
my @lines = map { { sku => $_->sku, quantity => 1 } } @basket;
my $line = $lines[0];
print $line->{quantity}, "\n";

# shift takes the first element off the front.
my $next = shift @basket;
print $next->name, "\n";

# A list read as one value is how many it holds.
my $left = @basket;
print "$left left\n";

# A list of different things keeps each one in its place.
my @receipt = ( 'Order 42', Shop::Item->new( name => 'Pot', price => 20 ) );
my $heading = shift @receipt;
my $pot     = pop @receipt;
print $heading, ': ', $pot->name, "\n";
