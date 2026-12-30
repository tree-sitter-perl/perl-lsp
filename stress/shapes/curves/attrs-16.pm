# attrs: loops writing one hash that cycles through an object slot.
# Grows with the number of loops writing $new->{$_}: 16 here.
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
  return (ref $self)->new($new);
}
sub related {
  my ($self) = @_;
  my $copy = $self->search;
  $copy->{attrs}{join} = $self->_merge($copy->{attrs}{join});
  return $copy;
}
1;
