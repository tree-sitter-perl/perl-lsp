package Two;
sub make { my ($class, $first_arg) = @_; return 1 }

package Two::Inner;
sub make { my ($class, $inner_a, $inner_b) = @_; return { inner => 1 } }
1;
