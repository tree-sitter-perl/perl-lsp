# own-key: a sub that calls itself and writes one key from what it answers, on N
# lines (here 16): each write is one more right side the key may hold.
package OwnKey;
use strict;
use warnings;
sub f { my ($n)=@_; my $h={};
  $h->{k} = f($n-0)->{k} if $n == 0;
  $h->{k} = f($n-1)->{k} if $n == 1;
  $h->{k} = f($n-2)->{k} if $n == 2;
  $h->{k} = f($n-3)->{k} if $n == 3;
  $h->{k} = f($n-4)->{k} if $n == 4;
  $h->{k} = f($n-5)->{k} if $n == 5;
  $h->{k} = f($n-6)->{k} if $n == 6;
  $h->{k} = f($n-7)->{k} if $n == 7;
  $h->{k} = f($n-8)->{k} if $n == 8;
  $h->{k} = f($n-9)->{k} if $n == 9;
  $h->{k} = f($n-10)->{k} if $n == 10;
  $h->{k} = f($n-11)->{k} if $n == 11;
  $h->{k} = f($n-12)->{k} if $n == 12;
  $h->{k} = f($n-13)->{k} if $n == 13;
  $h->{k} = f($n-14)->{k} if $n == 14;
  $h->{k} = f($n-15)->{k} if $n == 15;
  return $h }
my $z = f(3)->{k};
1;

