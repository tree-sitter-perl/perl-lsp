# Methods that call each other in a ring, each writing one key of the class
# from the next: the member a key is, asked from every method.
package Ring;
use strict; use warnings;
sub new { my $class = shift; my $self = bless {}, $class; return $self }
sub m0 { my $self = shift; my $n = @_ ? $self->m1 : Ring->new; $n->{s0} = $self->{s1}; return $n }
sub m1 { my $self = shift; my $n = @_ ? $self->m2 : Ring->new; $n->{s1} = $self->{s2}; return $n }
sub m2 { my $self = shift; my $n = @_ ? $self->m3 : Ring->new; $n->{s2} = $self->{s3}; return $n }
sub m3 { my $self = shift; my $n = @_ ? $self->m4 : Ring->new; $n->{s3} = $self->{s4}; return $n }
sub m4 { my $self = shift; my $n = @_ ? $self->m5 : Ring->new; $n->{s4} = $self->{s5}; return $n }
sub m5 { my $self = shift; my $n = @_ ? $self->m6 : Ring->new; $n->{s5} = $self->{s6}; return $n }
sub m6 { my $self = shift; my $n = @_ ? $self->m7 : Ring->new; $n->{s6} = $self->{s7}; return $n }
sub m7 { my $self = shift; my $n = @_ ? $self->m8 : Ring->new; $n->{s7} = $self->{s8}; return $n }
sub m8 { my $self = shift; my $n = @_ ? $self->m9 : Ring->new; $n->{s8} = $self->{s9}; return $n }
sub m9 { my $self = shift; my $n = @_ ? $self->m10 : Ring->new; $n->{s9} = $self->{s10}; return $n }
sub m10 { my $self = shift; my $n = @_ ? $self->m11 : Ring->new; $n->{s10} = $self->{s11}; return $n }
sub m11 { my $self = shift; my $n = @_ ? $self->m12 : Ring->new; $n->{s11} = $self->{s12}; return $n }
sub m12 { my $self = shift; my $n = @_ ? $self->m13 : Ring->new; $n->{s12} = $self->{s13}; return $n }
sub m13 { my $self = shift; my $n = @_ ? $self->m14 : Ring->new; $n->{s13} = $self->{s14}; return $n }
sub m14 { my $self = shift; my $n = @_ ? $self->m15 : Ring->new; $n->{s14} = $self->{s15}; return $n }
sub m15 { my $self = shift; my $n = @_ ? $self->m0 : Ring->new; $n->{s15} = $self->{s0}; return $n }
1;
