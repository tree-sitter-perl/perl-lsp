package Loops;
# Loops that grow structure each time round.
sub new { bless {}, shift }

sub wrap_in_loop {
    my $self = shift;
    my $n = { leaf => 1 };
    for my $i (1 .. 10) { $n = { prev => $n, i => $i } }
    return $n;
}

sub push_copy {
    my $self = shift;
    my @a = (1);
    while ($self->{more}) { push @a, [@a] }
    return \@a;
}

sub push_self {
    my $self = shift;
    my @a;
    push @a, \@a;
    push @a, \@a while $self->{more};
    return \@a;
}

sub spread_self {
    my $self = shift;
    my $h = { seed => 1 };
    while ($self->{more}) { $h = { %$h, k => $h } }
    return $h;
}

sub double {
    my $self = shift;
    my $x = [];
    for (1 .. 40) { $x = [ $x, $x ] }
    return $x;
}

sub double_hash {
    my $self = shift;
    my $x = { leaf => 1 };
    for (1 .. 40) { $x = { l => $x, r => $x } }
    return $x;
}

sub nested_three {
    my $self = shift;
    my $n = { depth => 0 };
    for my $i (1 .. 3) {
        for my $j (1 .. 3) {
            for my $k (1 .. 3) {
                $n = { i => $i, j => $j, k => $k, under => $n };
            }
            $n = { row => $n };
        }
        $n = { plane => $n };
    }
    return $n;
}

sub loop_in_recursion {
    my $self = shift;
    my $acc = { base => 1 };
    while ($self->{more}) {
        $acc = { step => $acc, sub => $self->loop_in_recursion };
    }
    return $acc;
}

sub self_ref_write {
    my $self = shift;
    my $s = { name => 'x' };
    $s->{r} = $s;
    $s->{r}{r} = $s;
    return $s;
}

sub self_ref_array {
    my $self = shift;
    my @a = (1, 2);
    $a[0] = \@a;
    return \@a;
}

sub walk_down {
    my $self = shift;
    my $n = $self->wrap_in_loop;
    while ($n->{prev}) { $n = $n->{prev} }
    return $n;
}

sub combos {
    my $self = shift;
    my @stack;
    my $flags = 0;
    my $top = { v => 0 };
    while (my $item = shift @_) {
        $flags |= 4;
        $flags = $flags ^ 1;
        my ($a, $b) = ($top, $flags);
        push @stack, [ $a, $b, scalar @stack ];
        $top = { v => $flags, under => $top, pair => [ $a, $b ] };
    }
    return { stack => \@stack, top => $top, flags => $flags };
}
sub tree { return { children => {}, handler => undef } }

sub grow_down {
    my ($self, $path, $handler) = @_;
    my $node = $self->tree;
    for my $part (split m{/}, $path) {
        $node = $node->{children}{$part} //= { children => {}, handler => undef, parent => $node };
    }
    $node->{handler} = $handler;
    return $node;
}

sub find_down {
    my ($self, $path) = @_;
    my $node = $self->tree;
    for my $part (split m{/}, $path) {
        $node = $node->{children}{$part} || $node->{children}{'*'} || return;
    }
    return $node;
}
1;
