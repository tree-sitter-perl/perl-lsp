#!/usr/bin/env perl
# Run it with `perl -Ilib checks.pl`.
use v5.36;

use Shop::Cart;
use Shop::Item;
use Shop::Discount::Fixed;
use Shop::Discount::Percent;
use Shop::Status;

# A check does not have to be an `if` on the variable itself.

# None of them failed the test, so every one is an item.
sub print_labels (@things) {
    die "items only\n" if grep { !$_->isa('Shop::Item') } @things;
    for my $thing (@things) {
        print $thing->label, "\n";
    }
    return;
}

# grep keeps what passes its test.
my @deals = (
    Shop::Discount::Percent->new( rate => 10 ),
    Shop::Discount::Fixed->new( amount => 5 ),
    'none',
);
my @percents = grep { ref $_ && $_->isa('Shop::Discount::Percent') } @deals;
print $percents[0]->rate, "\n";
for my $percent (@percents) {
    print $percent->rate, "\n";
}

# The answer to a test can wait in a variable.
sub label_or_blank ($line) {
    my $parsed = Shop::Item->parse($line);
    my $ok     = defined $parsed;
    return $ok ? $parsed->label : '';
}

# Two subs of one name: Perl keeps the last.
sub tax_rate { return 0 }
sub tax_rate { return { standard => 0.21, reduced => 0.09 } }
my $tax = tax_rate();

# The loop in Shop::Status installed is_paid.
my $status = Shop::Status->load('paid');
print "paid\n" if $status->is_paid;

# Neither sub is in Shop::Cart. One warning is ignored by name, one is not.
sub old_report {
    my $cart = Shop::Cart->new( currency => 'EUR' );
    $cart->print_all;    # perl-lsp: ignore(unresolved-method) a plugin adds it
    $cart->subtotl;
    return;
}

# An ignore with nothing left to hide, and one that names no check.
my $cart = Shop::Cart->new( currency => 'EUR' );
print $cart->subtotal, "\n";    # perl-lsp: ignore(unresolved-method)
print $cart->currency, "\n";    # perl-lsp: ignore(unresolved-metod)
