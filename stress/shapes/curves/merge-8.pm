# merge: a constructor flattening its list arguments into its own list slot, and
# merge methods in a ring that splice and push the entries of one list into another.
# Grows with the number of merge methods: 8 here.
package Merge8;
sub pair { my ($lo, $hi, $kind) = @_; $lo = $kind->new($lo) if $kind && ref($lo) ne $kind; $hi = $kind->new($hi) if $kind && ref($hi) ne $kind; return { lo => $lo, hi => $hi, shut => 0 } }
sub new {
    my $class = shift;
    my $self = ref $class ? bless({ items => [], kind => $class->{kind} }, ref $class) : bless({ items => [], kind => undef }, $class);
    while (@_) {
        my $x = shift;
        if (ref $x eq 'ARRAY') { my $inner = $class->new(@$x); push @{ $self->{items} }, @{ $inner->{items} }; next }
        if (ref $x eq 'HASH') { push @{ $self->{items} }, $x; next }
        if (ref $x) { push @{ $self->{items} }, @{ $x->{items} }; next }
        my $y = @_ ? shift : $x;
        push @{ $self->{items} }, pair($x, $y, $self->{kind});
    }
    return $self;
}
sub first { my $self = $_[0]; return @{ $self->{first} } if exists $self->{first}; return @{ $self->{first} } = (undef, 0) unless @{ $self->{items} }; return @{ $self->{first} } = ($self->{items}[0]{lo}, $self->{items}[0]{shut} || 0) }
sub last { my $self = $_[0]; return @{ $self->{last} } if exists $self->{last}; return @{ $self->{last} } = (undef, 0) unless @{ $self->{items} }; return @{ $self->{last} } = ($self->{items}[-1]{hi}, $self->{items}[-1]{shut} || 0) }
sub hull { my $self = $_[0]; my @f = $self->first; my @l = $self->last; return undef unless defined $f[0]; my $h = $self->new($f[0], $l[0]); $h->{items}[0]{shut} = $l[1]; return $h }
sub merge1 {
    my $x = shift;
    my $y = ref($_[0]) eq ref($x) ? shift : $x->new(@_);
    return $y if $#{ $x->{items} } < 0;
    my @f = $y->first; my @l = $x->last;
    return $x unless defined $f[0];
    $x = $x->new($x);
    my $ys = $y->{items};
    if ($f[0] > $l[0]) { push @{ $x->{items} }, @$ys; return $x }
    my ($ix, $iy, @t) = (0, 0);
    Y: foreach $iy ($iy .. $#{$ys}) {
        foreach $ix ($ix .. $#{ $x->{items} }) {
            @t = ($x->{items}[$ix], $ys->[$iy]);
            if ($#t == 0) { $x->{items}[$ix] = $t[0]; splice(@{ $x->{items} }, $ix + 1, 1); next Y }
            if ($x->{items}[$ix]{lo} >= $ys->[$iy]{lo}) { splice(@{ $x->{items} }, $ix, 0, $ys->[$iy]); next Y }
        }
        push @{ $x->{items} }, $ys->[$iy];
    }
    return $x->merge2($x->hull);
}
sub merge2 {
    my $x = shift;
    my $y = ref($_[0]) eq ref($x) ? shift : $x->new(@_);
    return $y if $#{ $x->{items} } < 0;
    my @f = $y->first; my @l = $x->last;
    return $x unless defined $f[0];
    $x = $x->new($x);
    my $ys = $y->{items};
    if ($f[0] > $l[0]) { push @{ $x->{items} }, @$ys; return $x }
    my ($ix, $iy, @t) = (0, 0);
    Y: foreach $iy ($iy .. $#{$ys}) {
        foreach $ix ($ix .. $#{ $x->{items} }) {
            @t = ($x->{items}[$ix], $ys->[$iy]);
            if ($#t == 0) { $x->{items}[$ix] = $t[0]; splice(@{ $x->{items} }, $ix + 1, 1); next Y }
            if ($x->{items}[$ix]{lo} >= $ys->[$iy]{lo}) { splice(@{ $x->{items} }, $ix, 0, $ys->[$iy]); next Y }
        }
        push @{ $x->{items} }, $ys->[$iy];
    }
    return $x->merge3($x->hull);
}
sub merge3 {
    my $x = shift;
    my $y = ref($_[0]) eq ref($x) ? shift : $x->new(@_);
    return $y if $#{ $x->{items} } < 0;
    my @f = $y->first; my @l = $x->last;
    return $x unless defined $f[0];
    $x = $x->new($x);
    my $ys = $y->{items};
    if ($f[0] > $l[0]) { push @{ $x->{items} }, @$ys; return $x }
    my ($ix, $iy, @t) = (0, 0);
    Y: foreach $iy ($iy .. $#{$ys}) {
        foreach $ix ($ix .. $#{ $x->{items} }) {
            @t = ($x->{items}[$ix], $ys->[$iy]);
            if ($#t == 0) { $x->{items}[$ix] = $t[0]; splice(@{ $x->{items} }, $ix + 1, 1); next Y }
            if ($x->{items}[$ix]{lo} >= $ys->[$iy]{lo}) { splice(@{ $x->{items} }, $ix, 0, $ys->[$iy]); next Y }
        }
        push @{ $x->{items} }, $ys->[$iy];
    }
    return $x->merge4($x->hull);
}
sub merge4 {
    my $x = shift;
    my $y = ref($_[0]) eq ref($x) ? shift : $x->new(@_);
    return $y if $#{ $x->{items} } < 0;
    my @f = $y->first; my @l = $x->last;
    return $x unless defined $f[0];
    $x = $x->new($x);
    my $ys = $y->{items};
    if ($f[0] > $l[0]) { push @{ $x->{items} }, @$ys; return $x }
    my ($ix, $iy, @t) = (0, 0);
    Y: foreach $iy ($iy .. $#{$ys}) {
        foreach $ix ($ix .. $#{ $x->{items} }) {
            @t = ($x->{items}[$ix], $ys->[$iy]);
            if ($#t == 0) { $x->{items}[$ix] = $t[0]; splice(@{ $x->{items} }, $ix + 1, 1); next Y }
            if ($x->{items}[$ix]{lo} >= $ys->[$iy]{lo}) { splice(@{ $x->{items} }, $ix, 0, $ys->[$iy]); next Y }
        }
        push @{ $x->{items} }, $ys->[$iy];
    }
    return $x->merge5($x->hull);
}
sub merge5 {
    my $x = shift;
    my $y = ref($_[0]) eq ref($x) ? shift : $x->new(@_);
    return $y if $#{ $x->{items} } < 0;
    my @f = $y->first; my @l = $x->last;
    return $x unless defined $f[0];
    $x = $x->new($x);
    my $ys = $y->{items};
    if ($f[0] > $l[0]) { push @{ $x->{items} }, @$ys; return $x }
    my ($ix, $iy, @t) = (0, 0);
    Y: foreach $iy ($iy .. $#{$ys}) {
        foreach $ix ($ix .. $#{ $x->{items} }) {
            @t = ($x->{items}[$ix], $ys->[$iy]);
            if ($#t == 0) { $x->{items}[$ix] = $t[0]; splice(@{ $x->{items} }, $ix + 1, 1); next Y }
            if ($x->{items}[$ix]{lo} >= $ys->[$iy]{lo}) { splice(@{ $x->{items} }, $ix, 0, $ys->[$iy]); next Y }
        }
        push @{ $x->{items} }, $ys->[$iy];
    }
    return $x->merge6($x->hull);
}
sub merge6 {
    my $x = shift;
    my $y = ref($_[0]) eq ref($x) ? shift : $x->new(@_);
    return $y if $#{ $x->{items} } < 0;
    my @f = $y->first; my @l = $x->last;
    return $x unless defined $f[0];
    $x = $x->new($x);
    my $ys = $y->{items};
    if ($f[0] > $l[0]) { push @{ $x->{items} }, @$ys; return $x }
    my ($ix, $iy, @t) = (0, 0);
    Y: foreach $iy ($iy .. $#{$ys}) {
        foreach $ix ($ix .. $#{ $x->{items} }) {
            @t = ($x->{items}[$ix], $ys->[$iy]);
            if ($#t == 0) { $x->{items}[$ix] = $t[0]; splice(@{ $x->{items} }, $ix + 1, 1); next Y }
            if ($x->{items}[$ix]{lo} >= $ys->[$iy]{lo}) { splice(@{ $x->{items} }, $ix, 0, $ys->[$iy]); next Y }
        }
        push @{ $x->{items} }, $ys->[$iy];
    }
    return $x->merge7($x->hull);
}
sub merge7 {
    my $x = shift;
    my $y = ref($_[0]) eq ref($x) ? shift : $x->new(@_);
    return $y if $#{ $x->{items} } < 0;
    my @f = $y->first; my @l = $x->last;
    return $x unless defined $f[0];
    $x = $x->new($x);
    my $ys = $y->{items};
    if ($f[0] > $l[0]) { push @{ $x->{items} }, @$ys; return $x }
    my ($ix, $iy, @t) = (0, 0);
    Y: foreach $iy ($iy .. $#{$ys}) {
        foreach $ix ($ix .. $#{ $x->{items} }) {
            @t = ($x->{items}[$ix], $ys->[$iy]);
            if ($#t == 0) { $x->{items}[$ix] = $t[0]; splice(@{ $x->{items} }, $ix + 1, 1); next Y }
            if ($x->{items}[$ix]{lo} >= $ys->[$iy]{lo}) { splice(@{ $x->{items} }, $ix, 0, $ys->[$iy]); next Y }
        }
        push @{ $x->{items} }, $ys->[$iy];
    }
    return $x->merge8($x->hull);
}
sub merge8 {
    my $x = shift;
    my $y = ref($_[0]) eq ref($x) ? shift : $x->new(@_);
    return $y if $#{ $x->{items} } < 0;
    my @f = $y->first; my @l = $x->last;
    return $x unless defined $f[0];
    $x = $x->new($x);
    my $ys = $y->{items};
    if ($f[0] > $l[0]) { push @{ $x->{items} }, @$ys; return $x }
    my ($ix, $iy, @t) = (0, 0);
    Y: foreach $iy ($iy .. $#{$ys}) {
        foreach $ix ($ix .. $#{ $x->{items} }) {
            @t = ($x->{items}[$ix], $ys->[$iy]);
            if ($#t == 0) { $x->{items}[$ix] = $t[0]; splice(@{ $x->{items} }, $ix + 1, 1); next Y }
            if ($x->{items}[$ix]{lo} >= $ys->[$iy]{lo}) { splice(@{ $x->{items} }, $ix, 0, $ys->[$iy]); next Y }
        }
        push @{ $x->{items} }, $ys->[$iy];
    }
    return $x->merge1($x->hull);
}
1;
