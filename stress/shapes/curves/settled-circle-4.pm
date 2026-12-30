# A plan that asks the plans under it, each of which may be of any of 4
# subclasses, and joins what they answer to its own answer.
package Plan;
sub merged {
    my ($left, $right) = @_;
    return $right unless $left;
    push @$args, @{ $right->{args} };
    $left->{args} = $args;
    return $left;
}
sub collapse {
    my ($self, $name) = @_;
    for my $part (@{ $self->{parts} }) {
        next unless $part->isa('Plan');
        my $under = $part->collapse($name);
        $filter = merged($filter, $under, $self->joiner);
    }
    my @args = $filter->{args} ? @{ $filter->{args} } : ();
    $filter->{by} = $self;
    return $filter;
}

package Plan0;
use base 'Plan';
sub name0 {
    my ($self, $name) = @_;
    my %seen = map { $_ => 1 } split /,/, $name;
    delete $seen{''};
    return join ' ', sort keys %seen;
}
sub label0 {
    my ($self, $name) = @_;
    my $filter = $self->collapse($name);
    return join ', ', $name, @{ $filter->{args} };
}

package Plan1;
use base 'Plan';
sub name1 {
    my ($self, $name) = @_;
    my %seen = map { $_ => 1 } split /,/, $name;
    delete $seen{''};
    return join ' ', sort keys %seen;
}
sub label1 {
    my ($self, $name) = @_;
    my $filter = $self->collapse($name);
    return join ', ', $name, @{ $filter->{args} };
}

package Plan2;
use base 'Plan';
sub name2 {
    my ($self, $name) = @_;
    my %seen = map { $_ => 1 } split /,/, $name;
    delete $seen{''};
    return join ' ', sort keys %seen;
}
sub label2 {
    my ($self, $name) = @_;
    my $filter = $self->collapse($name);
    return join ', ', $name, @{ $filter->{args} };
}

package Plan3;
use base 'Plan';
sub name3 {
    my ($self, $name) = @_;
    my %seen = map { $_ => 1 } split /,/, $name;
    delete $seen{''};
    return join ' ', sort keys %seen;
}
sub label3 {
    my ($self, $name) = @_;
    my $filter = $self->collapse($name);
    return join ', ', $name, @{ $filter->{args} };
}
1;
