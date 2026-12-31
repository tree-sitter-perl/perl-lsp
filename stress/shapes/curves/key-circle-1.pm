# key-circle: an object whose methods hand each other a hash made with the hash
# before it among its keys, so what is passed nests in keys and not in values.
my ($val,$attr,$key,$hashref);
sub collapse {
  my $self = shift;
  if (ref($val)) { $val = $self->collapse(@$val); }
  $attr->{$key} = [ $val ];
  while (($key, $val) = each %$attr) {
    $attr->{$key} = $self->to_hash($val);
  }
  return $attr;
}
sub to_hash {
  my ($self, $list) = @_;
  for my $e (@$list) {
    $hashref->{$val} = $self->copy(%$e);
  }
  return $hashref;
}
sub copy { return { @_ }; }
1;
