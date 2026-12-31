use strict;
use warnings;
use feature 'signatures';

package Tied { sub TIESCALAR { bless [], shift } sub FETCH { Num->new } sub STORE { } }
package Num { sub new { bless {}, shift } sub hi { 1 } }
package Bare { sub hi { 1 } }

package main;

sub pick { my ($x) = @_; return 1 if !defined $x; return 'a' }
my $picked = pick(undef);

sub second ($first, @rest) { return $rest[0] }
my $second = second(1, Num->new);

my $id = 'aa';
$id++;
my $next = $id;

Bare->new;

my $r = { name => 'x' };
if (defined $r) { print $r->{nmae} }

tie my $v, 'Tied';
$v = undef;
$v->hi;
