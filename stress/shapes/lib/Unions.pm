package Unions;
# Many unlike recursions met in one value.
sub new { bless {}, shift }
sub la { my $s = shift; return { a => 1, next => $s->la } if $s->{m}; return { a => 0 } }
sub lb { my $s = shift; return { b => 1, next => $s->lb } if $s->{m}; return { b => 0 } }
sub lc { my $s = shift; return { c => 1, next => $s->lc } if $s->{m}; return { c => 0 } }
sub ld { my $s = shift; return [ 'd', $s->ld ] if $s->{m}; return [ 'd' ] }
sub le { my $s = shift; return [ 'e', $s->le, $s->le ] if $s->{m}; return [ 'e' ] }
sub lf { my $s = shift; return { f => [ $s->lf ] } }
sub any {
    my $s = shift;
    return $s->la if $s->{1};
    return $s->lb if $s->{2};
    return $s->lc if $s->{3};
    return $s->ld if $s->{4};
    return $s->le if $s->{5};
    return $s->lf if $s->{6};
    return 'none';
}
sub ternaries {
    my $s = shift;
    my $v = $s->{1} ? $s->la : $s->{2} ? $s->lb : $s->{3} ? $s->ld : $s->le;
    return { v => $v, again => $s->{9} ? $s->ternaries : undef };
}
1;
