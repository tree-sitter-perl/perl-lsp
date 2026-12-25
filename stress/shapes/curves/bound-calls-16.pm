# One sub's call bound to many variables: its type is one answer.
package Bound;
use strict; use warnings;
use List::Util qw(first);
sub made {
    my ($c) = @_;
    my $x = {};
    if ($c->[0]) { $x = { k0 => $x }; }
    if ($c->[1]) { $x = { k1 => $x }; }
    if ($c->[2]) { $x = { k2 => $x }; }
    if ($c->[3]) { $x = { k3 => $x }; }
    if ($c->[4]) { $x = { k4 => $x }; }
    if ($c->[5]) { $x = { k5 => $x }; }
    if ($c->[6]) { $x = { k6 => $x }; }
    if ($c->[7]) { $x = { k7 => $x }; }
    if ($c->[8]) { $x = { k8 => $x }; }
    if ($c->[9]) { $x = { k9 => $x }; }
    if ($c->[10]) { $x = { k10 => $x }; }
    if ($c->[11]) { $x = { k11 => $x }; }
    if ($c->[12]) { $x = { k12 => $x }; }
    if ($c->[13]) { $x = { k13 => $x }; }
    if ($c->[14]) { $x = { k14 => $x }; }
    if ($c->[15]) { $x = { k15 => $x }; }
    return $x;
}
sub use_it {
    my ($c) = @_;
    my $v0 = made($c);
    my $v1 = made($c);
    my $v2 = made($c);
    my $v3 = made($c);
    my $v4 = made($c);
    my $v5 = made($c);
    my $v6 = made($c);
    my $v7 = made($c);
    my $v8 = made($c);
    my $v9 = made($c);
    my $v10 = made($c);
    my $v11 = made($c);
    my $v12 = made($c);
    my $v13 = made($c);
    my $v14 = made($c);
    my $v15 = made($c);
    return $c;
}
1;
