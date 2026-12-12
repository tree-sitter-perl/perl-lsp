# attrs: loops writing one hash that cycles through an object slot.
# Grows with the number of loops writing $new->{$_}: 3 here.
package ResultSet;
use strict;
use warnings;
sub search {
  my ($self, $call) = @_;
  my $old = { %{ $self->{attrs} } };
  my $new = { %$old };
  for (qw/select as columns/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/join prefetch/) {
    $new->{$_} = $self->_merge($old->{$_}, $call->{$_});
  }
  for (qw/where having/) {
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
