# shared-writes: a file lexical K named subs (here 40) each write and read. Each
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
sub h11 { $own{k11} = 1; my $v = $own{x}; return $v }
sub h12 { $own{k12} = 1; my $v = $own{x}; return $v }
sub h13 { $own{k13} = 1; my $v = $own{x}; return $v }
sub h14 { $own{k14} = 1; my $v = $own{x}; return $v }
sub h15 { $own{k15} = 1; my $v = $own{x}; return $v }
sub h16 { $own{k16} = 1; my $v = $own{x}; return $v }
sub h17 { $own{k17} = 1; my $v = $own{x}; return $v }
sub h18 { $own{k18} = 1; my $v = $own{x}; return $v }
sub h19 { $own{k19} = 1; my $v = $own{x}; return $v }
sub h20 { $own{k20} = 1; my $v = $own{x}; return $v }
sub h21 { $own{k21} = 1; my $v = $own{x}; return $v }
sub h22 { $own{k22} = 1; my $v = $own{x}; return $v }
sub h23 { $own{k23} = 1; my $v = $own{x}; return $v }
sub h24 { $own{k24} = 1; my $v = $own{x}; return $v }
sub h25 { $own{k25} = 1; my $v = $own{x}; return $v }
sub h26 { $own{k26} = 1; my $v = $own{x}; return $v }
sub h27 { $own{k27} = 1; my $v = $own{x}; return $v }
sub h28 { $own{k28} = 1; my $v = $own{x}; return $v }
sub h29 { $own{k29} = 1; my $v = $own{x}; return $v }
sub h30 { $own{k30} = 1; my $v = $own{x}; return $v }
sub h31 { $own{k31} = 1; my $v = $own{x}; return $v }
sub h32 { $own{k32} = 1; my $v = $own{x}; return $v }
sub h33 { $own{k33} = 1; my $v = $own{x}; return $v }
sub h34 { $own{k34} = 1; my $v = $own{x}; return $v }
sub h35 { $own{k35} = 1; my $v = $own{x}; return $v }
sub h36 { $own{k36} = 1; my $v = $own{x}; return $v }
sub h37 { $own{k37} = 1; my $v = $own{x}; return $v }
sub h38 { $own{k38} = 1; my $v = $own{x}; return $v }
sub h39 { $own{k39} = 1; my $v = $own{x}; return $v }
sub h40 { $own{k40} = 1; my $v = $own{x}; return $v }
1;
