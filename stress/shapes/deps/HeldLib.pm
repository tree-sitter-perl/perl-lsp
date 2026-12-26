package HeldLib;
# Methods that write the list they are handed and call methods on their
# own receiver (Math::BigInt::Calc's `_lsft`, `_add`).
sub _new { my ($c, $n) = @_; return [$n] }
sub _norm { my ($c, $x) = @_; pop @$x while @$x > 1 && !$x->[-1]; return $x }
sub _add { my ($c, $x, $y) = @_; $x->[0] += $y->[0]; return $c->_norm($x) }
sub _sub { my ($c, $x, $y) = @_; $x->[0] -= $y->[0]; return $c->_norm($x) }
sub _lsft { my ($c, $x, $n) = @_; $n = $c->_new($n) unless ref $n; unshift @$x, (0) x $n->[0]; return $c->_norm($x) }
sub _mul { my ($c, $x, $y) = @_; my $z = $c->_new(0); $c->_add($z, $x) for 1 .. $y->[0]; @$x = @$z; return $x }
1;
