package Mutual;
# Subs that call each other round a loop that grows what they return: a
# precedence-climbing parser's shape (Type::Parser).
sub new { bless {}, shift }

# `prim` holds `expr`, which holds `prim` again each time round its loop.
sub prim {
    my $self = shift;
    my $p = $self->expr;
    return { params => $p };
}

sub expr {
    my $self = shift;
    my $lhs = $self->prim;
    while ($self) {
        my $rhs = $self->prim;
        $lhs = { lhs => $lhs, rhs => $rhs };
    }
    return $lhs;
}

# The same ring through a callee that takes what it grows as an argument,
# a loop in a loop, and a list literal holding the value it replaces.
sub item {
    my $self = shift;
    my $params = $self->tree;
    $params = { type => "list", list => [$params] } unless $params->{type} eq "list";
    return { params => $params };
}

sub climb {
    my $self = shift;
    my ($lhs, $min) = @_;
    while ($min) {
        my $rhs = $self->item;
        while ($min) { $rhs = $self->climb($rhs, 1); }
        $lhs = { lhs => $lhs, rhs => $rhs };
    }
    return $lhs;
}

sub tree {
    my $self = shift;
    return $self->climb($self->item, 0);
}

1;
