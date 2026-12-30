package CallWeb;
use strict;
use warnings;
sub f1 { my $x = shift; return { k1 => f9($x) } if $x == 1; return { k2 => f12($x) } if $x == 2; return { k3 => f5($x) } if $x == 3; return { k4 => f12($x) } if $x == 4; return $x }
sub f2 { my $x = shift; return { k1 => f4($x) } if $x == 1; return { k2 => f7($x) } if $x == 2; return { k3 => f12($x) } if $x == 3; return { k4 => f7($x) } if $x == 4; return $x }
sub f3 { my $x = shift; return { k1 => f11($x) } if $x == 1; return { k2 => f2($x) } if $x == 2; return { k3 => f7($x) } if $x == 3; return { k4 => f2($x) } if $x == 4; return $x }
sub f4 { my $x = shift; return { k1 => f6($x) } if $x == 1; return { k2 => f9($x) } if $x == 2; return { k3 => f2($x) } if $x == 3; return { k4 => f9($x) } if $x == 4; return $x }
sub f5 { my $x = shift; return { k1 => f1($x) } if $x == 1; return { k2 => f4($x) } if $x == 2; return { k3 => f9($x) } if $x == 3; return { k4 => f4($x) } if $x == 4; return $x }
sub f6 { my $x = shift; return { k1 => f8($x) } if $x == 1; return { k2 => f11($x) } if $x == 2; return { k3 => f4($x) } if $x == 3; return { k4 => f11($x) } if $x == 4; return $x }
sub f7 { my $x = shift; return { k1 => f3($x) } if $x == 1; return { k2 => f6($x) } if $x == 2; return { k3 => f11($x) } if $x == 3; return { k4 => f6($x) } if $x == 4; return $x }
sub f8 { my $x = shift; return { k1 => f10($x) } if $x == 1; return { k2 => f1($x) } if $x == 2; return { k3 => f6($x) } if $x == 3; return { k4 => f1($x) } if $x == 4; return $x }
sub f9 { my $x = shift; return { k1 => f5($x) } if $x == 1; return { k2 => f8($x) } if $x == 2; return { k3 => f1($x) } if $x == 3; return { k4 => f8($x) } if $x == 4; return $x }
sub f10 { my $x = shift; return { k1 => f12($x) } if $x == 1; return { k2 => f3($x) } if $x == 2; return { k3 => f8($x) } if $x == 3; return { k4 => f3($x) } if $x == 4; return $x }
sub f11 { my $x = shift; return { k1 => f7($x) } if $x == 1; return { k2 => f10($x) } if $x == 2; return { k3 => f3($x) } if $x == 3; return { k4 => f10($x) } if $x == 4; return $x }
sub f12 { my $x = shift; return { k1 => f2($x) } if $x == 1; return { k2 => f5($x) } if $x == 2; return { k3 => f10($x) } if $x == 3; return { k4 => f5($x) } if $x == 4; return $x }
1;
