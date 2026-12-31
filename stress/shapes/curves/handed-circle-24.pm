# handed-circle: 24 methods that each hand the object they were handed on to two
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
    return wantarray ? ($x, $y) : $x->m4($y);
}
sub m2 {
    my ($x, $y) = @_;
    ($x, $y) = (T->new, $x) unless ref $x;
    while ($y->{sign}) {
        $x = $x->m3($y);
        $y = $y->m4($x);
    }
    return wantarray ? ($x, $y) : $x->m5($y);
}
sub m3 {
    my ($x, $y) = @_;
    ($x, $y) = (T->new, $x) unless ref $x;
    while ($y->{sign}) {
        $x = $x->m4($y);
        $y = $y->m5($x);
    }
    return wantarray ? ($x, $y) : $x->m6($y);
}
sub m4 {
    my ($x, $y) = @_;
    ($x, $y) = (T->new, $x) unless ref $x;
    while ($y->{sign}) {
        $x = $x->m5($y);
        $y = $y->m6($x);
    }
    return wantarray ? ($x, $y) : $x->m7($y);
}
sub m5 {
    my ($x, $y) = @_;
    ($x, $y) = (T->new, $x) unless ref $x;
    while ($y->{sign}) {
        $x = $x->m6($y);
        $y = $y->m7($x);
    }
    return wantarray ? ($x, $y) : $x->m8($y);
}
sub m6 {
    my ($x, $y) = @_;
    ($x, $y) = (T->new, $x) unless ref $x;
    while ($y->{sign}) {
        $x = $x->m7($y);
        $y = $y->m8($x);
    }
    return wantarray ? ($x, $y) : $x->m9($y);
}
sub m7 {
    my ($x, $y) = @_;
    ($x, $y) = (T->new, $x) unless ref $x;
    while ($y->{sign}) {
        $x = $x->m8($y);
        $y = $y->m9($x);
    }
    return wantarray ? ($x, $y) : $x->m10($y);
}
sub m8 {
    my ($x, $y) = @_;
    ($x, $y) = (T->new, $x) unless ref $x;
    while ($y->{sign}) {
        $x = $x->m9($y);
        $y = $y->m10($x);
    }
    return wantarray ? ($x, $y) : $x->m11($y);
}
sub m9 {
    my ($x, $y) = @_;
    ($x, $y) = (T->new, $x) unless ref $x;
    while ($y->{sign}) {
        $x = $x->m10($y);
        $y = $y->m11($x);
    }
    return wantarray ? ($x, $y) : $x->m12($y);
}
sub m10 {
    my ($x, $y) = @_;
    ($x, $y) = (T->new, $x) unless ref $x;
    while ($y->{sign}) {
        $x = $x->m11($y);
        $y = $y->m12($x);
    }
    return wantarray ? ($x, $y) : $x->m13($y);
}
sub m11 {
    my ($x, $y) = @_;
    ($x, $y) = (T->new, $x) unless ref $x;
    while ($y->{sign}) {
        $x = $x->m12($y);
        $y = $y->m13($x);
    }
    return wantarray ? ($x, $y) : $x->m14($y);
}
sub m12 {
    my ($x, $y) = @_;
    ($x, $y) = (T->new, $x) unless ref $x;
    while ($y->{sign}) {
        $x = $x->m13($y);
        $y = $y->m14($x);
    }
    return wantarray ? ($x, $y) : $x->m15($y);
}
sub m13 {
    my ($x, $y) = @_;
    ($x, $y) = (T->new, $x) unless ref $x;
    while ($y->{sign}) {
        $x = $x->m14($y);
        $y = $y->m15($x);
    }
    return wantarray ? ($x, $y) : $x->m16($y);
}
sub m14 {
    my ($x, $y) = @_;
    ($x, $y) = (T->new, $x) unless ref $x;
    while ($y->{sign}) {
        $x = $x->m15($y);
        $y = $y->m16($x);
    }
    return wantarray ? ($x, $y) : $x->m17($y);
}
sub m15 {
    my ($x, $y) = @_;
    ($x, $y) = (T->new, $x) unless ref $x;
    while ($y->{sign}) {
        $x = $x->m16($y);
        $y = $y->m17($x);
    }
    return wantarray ? ($x, $y) : $x->m18($y);
}
sub m16 {
    my ($x, $y) = @_;
    ($x, $y) = (T->new, $x) unless ref $x;
    while ($y->{sign}) {
        $x = $x->m17($y);
        $y = $y->m18($x);
    }
    return wantarray ? ($x, $y) : $x->m19($y);
}
sub m17 {
    my ($x, $y) = @_;
    ($x, $y) = (T->new, $x) unless ref $x;
    while ($y->{sign}) {
        $x = $x->m18($y);
        $y = $y->m19($x);
    }
    return wantarray ? ($x, $y) : $x->m20($y);
}
sub m18 {
    my ($x, $y) = @_;
    ($x, $y) = (T->new, $x) unless ref $x;
    while ($y->{sign}) {
        $x = $x->m19($y);
        $y = $y->m20($x);
    }
    return wantarray ? ($x, $y) : $x->m21($y);
}
sub m19 {
    my ($x, $y) = @_;
    ($x, $y) = (T->new, $x) unless ref $x;
    while ($y->{sign}) {
        $x = $x->m20($y);
        $y = $y->m21($x);
    }
    return wantarray ? ($x, $y) : $x->m22($y);
}
sub m20 {
    my ($x, $y) = @_;
    ($x, $y) = (T->new, $x) unless ref $x;
    while ($y->{sign}) {
        $x = $x->m21($y);
        $y = $y->m22($x);
    }
    return wantarray ? ($x, $y) : $x->m23($y);
}
sub m21 {
    my ($x, $y) = @_;
    ($x, $y) = (T->new, $x) unless ref $x;
    while ($y->{sign}) {
        $x = $x->m22($y);
        $y = $y->m23($x);
    }
    return wantarray ? ($x, $y) : $x->m0($y);
}
sub m22 {
    my ($x, $y) = @_;
    ($x, $y) = (T->new, $x) unless ref $x;
    while ($y->{sign}) {
        $x = $x->m23($y);
        $y = $y->m0($x);
    }
    return wantarray ? ($x, $y) : $x->m1($y);
}
sub m23 {
    my ($x, $y) = @_;
    ($x, $y) = (T->new, $x) unless ref $x;
    while ($y->{sign}) {
        $x = $x->m0($y);
        $y = $y->m1($x);
    }
    return wantarray ? ($x, $y) : $x->m2($y);
}
1;
