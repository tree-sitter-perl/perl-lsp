# same-name-circle: 8 methods of a child class, each calling the method of its
# own name on an object of the parent and two or three others on what it was
# handed. Whether such a call returns is asked while its object is still open.
use strict;
use warnings;
package Lib;
sub new { my ($c, $v) = @_; return bless { v => $v }, ref($c) || $c }
sub copy { my $x = shift; return $x->new($x->{v}) }
sub neg { my $x = shift; $x->{v} = -$x->{v}; return $x }
package Kid;
our @ISA = ('Lib');
sub m0 {
    my ($class, $x, $y, @r) = ref($_[0]) && ref($_[0]) eq ref($_[1]) ? (ref($_[0]), @_) : objectify(2, @_);
    my $z = Lib->new->copy->m0;
    $x->{v} = $z->{v} if $z->ok;
    return $x->m1($y->copy->neg, @r)->neg if $x->is_neg;
    $x = $x->m2($y);
    $x = $x->m3($y->copy);
    $x;
}
sub m1 {
    my ($class, $x, $y, @r) = ref($_[0]) && ref($_[0]) eq ref($_[1]) ? (ref($_[0]), @_) : objectify(2, @_);
    my $z = Lib->new->copy->m1;
    $x->{v} = $z->{v} if $z->ok;
    return $x->m2($y->copy->neg, @r)->neg if $x->is_neg;
    $x = $x->m3($y);
    $x = $x->m4($y->copy);
    $x;
}
sub m2 {
    my ($class, $x, $y, @r) = ref($_[0]) && ref($_[0]) eq ref($_[1]) ? (ref($_[0]), @_) : objectify(2, @_);
    my $z = Lib->new->copy->m2;
    $x->{v} = $z->{v} if $z->ok;
    return $x->m3($y->copy->neg, @r)->neg if $x->is_neg;
    $x = $x->m4($y);
    $x = $x->m5($y->copy);
    $x;
}
sub m3 {
    my ($class, $x, $y, @r) = ref($_[0]) && ref($_[0]) eq ref($_[1]) ? (ref($_[0]), @_) : objectify(2, @_);
    my $z = Lib->new->copy->m3;
    $x->{v} = $z->{v} if $z->ok;
    return $x->m4($y->copy->neg, @r)->neg if $x->is_neg;
    $x = $x->m5($y);
    $x = $x->m6($y->copy);
    $x;
}
sub m4 {
    my ($class, $x, $y, @r) = ref($_[0]) && ref($_[0]) eq ref($_[1]) ? (ref($_[0]), @_) : objectify(2, @_);
    my $z = Lib->new->copy->m4;
    $x->{v} = $z->{v} if $z->ok;
    return $x->m5($y->copy->neg, @r)->neg if $x->is_neg;
    $x = $x->m6($y);
    $x = $x->m7($y->copy);
    $x;
}
sub m5 {
    my ($class, $x, $y, @r) = ref($_[0]) && ref($_[0]) eq ref($_[1]) ? (ref($_[0]), @_) : objectify(2, @_);
    my $z = Lib->new->copy->m5;
    $x->{v} = $z->{v} if $z->ok;
    return $x->m6($y->copy->neg, @r)->neg if $x->is_neg;
    $x = $x->m7($y);
    $x = $x->m0($y->copy);
    $x;
}
sub m6 {
    my ($class, $x, $y, @r) = ref($_[0]) && ref($_[0]) eq ref($_[1]) ? (ref($_[0]), @_) : objectify(2, @_);
    my $z = Lib->new->copy->m6;
    $x->{v} = $z->{v} if $z->ok;
    return $x->m7($y->copy->neg, @r)->neg if $x->is_neg;
    $x = $x->m0($y);
    $x = $x->m1($y->copy);
    $x;
}
sub m7 {
    my ($class, $x, $y, @r) = ref($_[0]) && ref($_[0]) eq ref($_[1]) ? (ref($_[0]), @_) : objectify(2, @_);
    my $z = Lib->new->copy->m7;
    $x->{v} = $z->{v} if $z->ok;
    return $x->m0($y->copy->neg, @r)->neg if $x->is_neg;
    $x = $x->m1($y);
    $x = $x->m2($y->copy);
    $x;
}
1;
