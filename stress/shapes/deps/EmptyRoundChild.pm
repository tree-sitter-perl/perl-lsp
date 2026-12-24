package EmptyRoundChild;
our @ISA = qw(EmptyRoundBase);

sub nan {
    my $self = shift;
    ($self, $self->{accuracy}, $self->{precision}) = $self->rounded(@_);
    return $self;
}
1;
