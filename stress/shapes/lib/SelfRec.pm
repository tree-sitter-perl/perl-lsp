package SelfRec;
# Recursion through returns, key writes and literals, alone and in rings.
sub new { bless {}, shift }

sub list {
    my $self = shift;
    return { head => 1, tail => $self->list } if $self->{more};
    return { head => 0 };
}

sub maybe_list {
    my $self = shift;
    return undef unless $self->{more};
    return { head => 1, tail => $self->maybe_list };
}

sub tree {
    my $self = shift;
    return { left => $self->tree, right => $self->tree, kids => [ $self->tree, $self->tree ], val => 1 }
        if $self->{more};
    return { val => 0 };
}

sub by_write {
    my $self = shift;
    my $node = { val => 1 };
    $node->{next} = $self->by_write if $self->{more};
    $node->{down}{deeper} = $self->by_write;
    return $node;
}

sub tuple {
    my $self = shift;
    return [ 1, $self->tuple ] if $self->{more};
    return [ 0 ];
}

# Two subs in a ring.
sub ping { my $self = shift; return { pong => $self->pong, n => 1 } }
sub pong { my $self = shift; return { ping => $self->ping, s => 'x' } if $self->{more}; return { s => 'y' } }

# Three in a ring, each through a different holder.
sub ra { my $self = shift; return { b => $self->rb } }
sub rb { my $self = shift; my $h = { tag => 'b' }; $h->{c} = $self->rc; return $h }
sub rc { my $self = shift; return [ $self->ra, 'c' ] if $self->{more}; return [ undef, 'c' ] }

# A sub that returns itself and nothing else.
sub only_itself { my $self = shift; return $self->only_itself }
sub only_each_other_a { my $self = shift; return $self->only_each_other_b }
sub only_each_other_b { my $self = shift; return $self->only_each_other_a }

# Reads into its own value while it is being solved.
sub reads_itself {
    my $self = shift;
    my $inner = $self->reads_itself;
    return { depth => 1, below => $inner, copy => $inner->{below}, n => $inner->{depth} };
}

# Reads through a recursion, deeper than it is written.
sub read_list { my $self = shift; return $self->list->{tail}{tail}{tail}{head} }
sub read_tree { my $self = shift; return $self->tree->{left}{right}{kids}[1]{val} }
sub read_ring { my $self = shift; return $self->ping->{pong}{ping}{pong}{s} }
sub read_tuple { my $self = shift; return $self->tuple->[1][1][1][0] }
1;
