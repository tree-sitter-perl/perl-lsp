# attrs: loops writing one hash that cycles through an object slot.
# Grows with the number of loops writing $new->{$_}: 40 here.
package ResultSet;
use strict;
use warnings;
sub search {
  my ($self, $call) = @_;
  my $old = { %{ $self->{attrs} } };
  my $new = { %$old };
  for (qw/a0 b0/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/a1 b1/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/a2 b2/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/a3 b3/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/a4 b4/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/a5 b5/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/a6 b6/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/a7 b7/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/a8 b8/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/a9 b9/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/a10 b10/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/a11 b11/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/a12 b12/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/a13 b13/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/a14 b14/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/a15 b15/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/a16 b16/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/a17 b17/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/a18 b18/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/a19 b19/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/a20 b20/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/a21 b21/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/a22 b22/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/a23 b23/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/a24 b24/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/a25 b25/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/a26 b26/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/a27 b27/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/a28 b28/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/a29 b29/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/a30 b30/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/a31 b31/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/a32 b32/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/a33 b33/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/a34 b34/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/a35 b35/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/a36 b36/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/a37 b37/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/a38 b38/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/a39 b39/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  return (ref $self)->new($new);
}
sub related {
  my ($self) = @_;
  my $copy = $self->search;
  $copy->{attrs}{join} = $self->_merge($copy->{attrs}{join});
  return $copy;
}
1;
