# handed-circle: 4 methods that each hand the object they were handed on to two
# others in a loop, and what those answer to a third. Each method is asked once
# for each type it is handed, however many ways lead to it.
use strict;
use warnings;
package T;
sub new { my $class = shift; return bless { sign => '+' }, $class }
sub m0 {
    my ($x, $y) = @_;
    ($x, $y) = (T->new, $x) unless ref $x;
    while ($y->{sign}) {
        $x = $x->m1($y);
        $y = $y->m2($x);
    }
    return wantarray ? ($x, $y) : $x->m3($y);
}
sub m1 {
    my ($x, $y) = @_;
    ($x, $y) = (T->new, $x) unless ref $x;
    while ($y->{sign}) {
        $x = $x->m2($y);
        $y = $y->m3($x);
    }
    return wantarray ? ($x, $y) : $x->m0($y);
}
sub m2 {
    my ($x, $y) = @_;
    ($x, $y) = (T->new, $x) unless ref $x;
    while ($y->{sign}) {
        $x = $x->m3($y);
        $y = $y->m0($x);
    }
    return wantarray ? ($x, $y) : $x->m1($y);
}
sub m3 {
    my ($x, $y) = @_;
    ($x, $y) = (T->new, $x) unless ref $x;
    while ($y->{sign}) {
        $x = $x->m0($y);
        $y = $y->m1($x);
    }
    return wantarray ? ($x, $y) : $x->m2($y);
}
1;
