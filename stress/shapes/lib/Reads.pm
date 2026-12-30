package Reads;
# Loops that hold a read of what they have built so far, twice a time round.
sub new { bless {}, shift }

sub spread_twice {
    my $self = shift;
    my @a;
    while ($self->{more}) {
        @a = [ @a, 1 ] if $self->{a};
        @a = [ @a, 1 ] if $self->{a};
    }
    return \@a;
}

sub deref_twice {
    my $self = shift;
    my $a = [];
    while ($self->{more}) {
        $a = [ [ @$a, 1 ] ] if $self->{a};
        $a = [ [ @$a, 1 ] ] if $self->{a};
    }
    return $a;
}

sub key_twice {
    my $self = shift;
    my $h = { k => {} };
    while ($self->{more}) {
        $h = { k => { x => $h->{k} } } if $self->{a};
        $h = { k => { y => $h->{k} } } if $self->{b};
    }
    return $h;
}

sub element_twice {
    my $self = shift;
    my $h = [ [] ];
    while ($self->{more}) {
        $h = [ [ $h->[0] ] ] if $self->{a};
        $h = [ [ $h->[0], 1 ] ] if $self->{b};
    }
    return $h;
}

sub spread_in_recursion {
    my ($self, $t) = @_;
    my @left;
    while (1) {
        return @left unless @$t;
        my @right = $self->spread_in_recursion($t);
        if ($t) { @left = [ @left, @right ] }
        if ($t) { @left = [ @left, @right ] }
    }
}

sub parse {
    my ($self, $t) = @_;
    my @left;
    while (1) {
        return @left unless @$t;
        my @right = $self->parse($t);
        if ($t) { push @{$left[0][1]}, @right } else { @left = [ L => [ @left, @right ] ] }
        if ($t) { push @{$left[0][1]}, @right } else { @left = [ M => [ @left, @right ] ] }
    }
}

1;
