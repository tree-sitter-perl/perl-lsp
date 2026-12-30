package Cart;
use strict;
use warnings;

sub new { my ($class, %args) = @_; return bless {%args}, $class }

sub add { my ($self, $item, $count) = @_; return $self }

1;
