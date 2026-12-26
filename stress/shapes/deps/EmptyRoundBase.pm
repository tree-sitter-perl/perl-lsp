# The class EmptyRound asks of: `new` ends in `nan`, a child's `nan` ends in
# `rounded`, and `rounded` calls `nan` on nothing.
package EmptyRoundBase;
use EmptyRoundChild;

sub new {
    my $class = shift;
    return $class->nan(@r);
}

sub rounded {
    my $self = shift;
    return ($self->nan()) if defined $a;
}
1;
