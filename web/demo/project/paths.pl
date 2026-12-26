#!/usr/bin/env perl
use v5.36;
use lib 'lib';

use Shop::Cart;
use Shop::Item;
use Shop::Discount::Fixed;
use Shop::Discount::Percent;
use Shop::Voucher;

# Perl has many ways to leave a block early or to skip half a line. A
# variable's type is everything it may hold on the paths that get here.

sub fail { die "checkout stopped: @_\n" }

# A default is what the parameter holds when the call leaves it out.
sub shipping_deal ( $weight, $deal = Shop::Discount::Fixed->new( amount => 2 ) ) {
    return $deal;
}
my $standard = shipping_deal(3);

# A return inside eval ends the eval, not the sub.
sub deal_from_code ($code) {
    my $deal = eval {
        return Shop::Discount::Percent->new( rate => 10 ) if $code =~ /%$/;
        Shop::Discount::Fixed->new( amount => 5 );
    };
    return $deal;
}

# So what was assigned before that return is still there after the eval.
sub item_or_nothing ($line) {
    my $item;
    eval { $item = Shop::Item->parse($line); return 1 } or return;
    return $item;
}

# The block after `or` runs for members only, so there are two deals to return.
sub deal_for ($guest) {
    my $deal = Shop::Discount::Fixed->new( amount => 5 );
    $guest or do { $deal = Shop::Discount::Percent->new( rate => 20 ) };
    return $deal;
}

# `||=` runs its right side only when the left is false, so this goes on.
sub cart_in ( $currency, $wanted ) {
    my $cart;
    if ($wanted) {
        $currency ||= fail('no currency');
        $cart = Shop::Cart->new( currency => $currency );
    }
    return $cart;
}

# `&&=` runs its right side only when the left is true.
sub name_of ($line) {
    my $label = Shop::Item->parse($line);
    $label &&= $label->name;
    return $label;
}

# `last` leaves a bare block too.
sub print_item ($line) {
    my $found = Shop::Item->parse($line);
    {
        last unless $found;
        print $found->label, "\n";
    }
    return;
}

# A check that neither class can pass.
my $either =
  @ARGV
  ? Shop::Discount::Percent->new( rate => 5 )
  : Shop::Discount::Fixed->new( amount => 1 );
if ( $either->isa('Shop::Cart') ) {
    print "a cart\n";
}

# The constructor every old CPAN class has, handed up to the parent.
my $gift = Shop::Voucher::Gift->new( worth => 25 );
print $gift->wrap, "\n";
for my $copy ( $gift->copies(2) ) {
    print $copy->wrap, "\n";
}

# Two parents have a describe(). Perl calls the first one's.
my $about = Shop::Voucher::Combo->new( worth => 5 )->describe;
