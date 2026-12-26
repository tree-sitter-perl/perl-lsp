# shared-writes: a file lexical K named subs (here 10) each write and read. Each
# read sees every sub's write, so the subs are one system: solved once, every
# member's answer is the next read's, not a fresh solve.
package Shared;
use strict;
use warnings;
my %own;
sub h1 { $own{k1} = 1; my $v = $own{x}; return $v }
sub h2 { $own{k2} = 1; my $v = $own{x}; return $v }
sub h3 { $own{k3} = 1; my $v = $own{x}; return $v }
sub h4 { $own{k4} = 1; my $v = $own{x}; return $v }
sub h5 { $own{k5} = 1; my $v = $own{x}; return $v }
sub h6 { $own{k6} = 1; my $v = $own{x}; return $v }
sub h7 { $own{k7} = 1; my $v = $own{x}; return $v }
sub h8 { $own{k8} = 1; my $v = $own{x}; return $v }
sub h9 { $own{k9} = 1; my $v = $own{x}; return $v }
sub h10 { $own{k10} = 1; my $v = $own{x}; return $v }
1;
