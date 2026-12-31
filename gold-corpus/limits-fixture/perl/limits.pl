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

sub titled { my ($bug) = @_; return $bug->title }
sub found { my @found = glob('*.bug'); return \@found }
titled(found());
sub authored { my ($bug) = @_; return $bug->author }
authored(\1);

package Clock { use overload '+' => sub { Clock->new }; sub new { bless {}, shift } sub hour { 1 } }
my $later = Clock->new + 1;
sub told { my ($clock) = @_; return $clock->hour }
told(Clock->new + 1);

package Rope { use overload '.' => sub { Rope->new }; sub new { bless {}, shift } }
my $rope = Rope->new;
my $path = "$rope/x";

package Stop { use overload '+' => sub { die 'no' }; sub new { bless {}, shift } }
my $stop = Stop->new;
my $done;
if (rand > 0.5) { $done = 1; my $sum = $stop + 1 }
print $done;

my $name = 'aa';
my $was = $name++;
