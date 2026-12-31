# A loop that goes into one of N keys of what it holds each time round, and a
# call on what it ends on. The solver asks which classes the call may be made
# on, off the places the value was read from: N keys, three deep, are N^3.
package Tree;
sub new { my ($class) = @_; return bless { size => 1 }, $class }
sub down {
    my ($self, $at, @way) = @_;
    my $t = $at ? $self->down($at->{k1}, @way) : { k1 => $self };
    while (my $s = shift @way) {
        $t = $t->{k1} if $s eq 'k1';
        $t = $t->{k2} if $s eq 'k2';
        $t = $t->{k3} if $s eq 'k3';
        $t = $t->{k4} if $s eq 'k4';
        $t = $t->{k5} if $s eq 'k5';
        $t = $t->{k6} if $s eq 'k6';
        $t = $t->{k7} if $s eq 'k7';
        $t = $t->{k8} if $s eq 'k8';
        $t = $t->{k9} if $s eq 'k9';
        $t = $t->{k10} if $s eq 'k10';
        $t = $t->{k11} if $s eq 'k11';
        $t = $t->{k12} if $s eq 'k12';
        $t = $t->{k13} if $s eq 'k13';
        $t = $t->{k14} if $s eq 'k14';
        $t = $t->{k15} if $s eq 'k15';
        $t = $t->{k16} if $s eq 'k16';
    }
    $t->grow;
    return $t;
}
sub grow { my ($self) = @_; $self->{size}++; return $self }
1;
