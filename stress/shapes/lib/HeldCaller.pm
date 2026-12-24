package HeldCaller;
# Loops that hand another file's methods a value they are still writing
# (Math::BigFloat's `$LIB->_add($x, ...)` with `$x` written in the loop).
use HeldLib;
my $LIB = 'HeldLib';
sub new { bless {}, shift }
sub sum { my ($self, @n) = @_; my $x = $LIB->_new(0); $x = $LIB->_add($x, $LIB->_new($_)) for @n; return $x }
sub diff { my ($self, @n) = @_; my $x = $LIB->_new(0); $x = $LIB->_sub($x, $LIB->_new($_)) for @n; return $x }
sub shift_up { my ($self, $k) = @_; my $x = $LIB->_new(1); $x = $LIB->_lsft($x, $_) for 1 .. $k; return $x }
sub prod { my ($self, @n) = @_; my $x = $LIB->_new(1); $x = $LIB->_mul($x, $LIB->_new($_)) for @n; return $x }
sub mixed {
    my ($self, @n) = @_;
    my ($x, $y) = ($LIB->_new(0), $LIB->_new(1));
    for my $i (@n) {
        $x = $LIB->_add($x, $y);
        $y = $LIB->_mul($y, $x);
        $x = $LIB->_lsft($x, 1) if $i;
    }
    return [$x, $y];
}
# Diagnostics ask each answer's type: a method call on a list it returns.
sub probe {
    my $self = shift;
    $self->sum(1, 2)->size;
    $self->diff(1, 2)->size;
    $self->shift_up(3)->size;
    $self->prod(2, 3)->size;
    $self->mixed(1, 2)->[0]->size;
    $self->mixed(1, 2)->[1]->size;
}
1;
