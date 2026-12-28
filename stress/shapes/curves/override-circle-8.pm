# 8 classes in a chain, each with the same four methods, every one of which
# calls two others on an object that may be of any of the classes.
package C0;
sub new { my ($class, $v) = @_; my $self = bless { v => $v }, ref($class) || $class; return $self->m0($v) if $v; return $self }
sub m0 {
    my ($self, $x) = @_;
    my $y = $self->new($x);
    $x = ref($self)->new($x) unless ref $x;
    return $x->m1($y) if $x->{v};
    return $y->m3($x);
}
sub m1 {
    my ($self, $x) = @_;
    my $y = $self->new($x);
    $x = ref($self)->new($x) unless ref $x;
    return $x->m2($y) if $x->{v};
    return $y->m0($x);
}
sub m2 {
    my ($self, $x) = @_;
    my $y = $self->new($x);
    $x = ref($self)->new($x) unless ref $x;
    return $x->m3($y) if $x->{v};
    return $y->m1($x);
}
sub m3 {
    my ($self, $x) = @_;
    my $y = $self->new($x);
    $x = ref($self)->new($x) unless ref $x;
    return $x->m0($y) if $x->{v};
    return $y->m2($x);
}
package C1;
our @ISA = ('C0');
sub m0 {
    my ($self, $x) = @_;
    my $y = $self->new($x);
    $x = ref($self)->new($x) unless ref $x;
    return $x->m1($y) if $x->{v};
    return $y->m3($x);
}
sub m1 {
    my ($self, $x) = @_;
    my $y = $self->new($x);
    $x = ref($self)->new($x) unless ref $x;
    return $x->m2($y) if $x->{v};
    return $y->m0($x);
}
sub m2 {
    my ($self, $x) = @_;
    my $y = $self->new($x);
    $x = ref($self)->new($x) unless ref $x;
    return $x->m3($y) if $x->{v};
    return $y->m1($x);
}
sub m3 {
    my ($self, $x) = @_;
    my $y = $self->new($x);
    $x = ref($self)->new($x) unless ref $x;
    return $x->m0($y) if $x->{v};
    return $y->m2($x);
}
package C2;
our @ISA = ('C1');
sub m0 {
    my ($self, $x) = @_;
    my $y = $self->new($x);
    $x = ref($self)->new($x) unless ref $x;
    return $x->m1($y) if $x->{v};
    return $y->m3($x);
}
sub m1 {
    my ($self, $x) = @_;
    my $y = $self->new($x);
    $x = ref($self)->new($x) unless ref $x;
    return $x->m2($y) if $x->{v};
    return $y->m0($x);
}
sub m2 {
    my ($self, $x) = @_;
    my $y = $self->new($x);
    $x = ref($self)->new($x) unless ref $x;
    return $x->m3($y) if $x->{v};
    return $y->m1($x);
}
sub m3 {
    my ($self, $x) = @_;
    my $y = $self->new($x);
    $x = ref($self)->new($x) unless ref $x;
    return $x->m0($y) if $x->{v};
    return $y->m2($x);
}
package C3;
our @ISA = ('C2');
sub m0 {
    my ($self, $x) = @_;
    my $y = $self->new($x);
    $x = ref($self)->new($x) unless ref $x;
    return $x->m1($y) if $x->{v};
    return $y->m3($x);
}
sub m1 {
    my ($self, $x) = @_;
    my $y = $self->new($x);
    $x = ref($self)->new($x) unless ref $x;
    return $x->m2($y) if $x->{v};
    return $y->m0($x);
}
sub m2 {
    my ($self, $x) = @_;
    my $y = $self->new($x);
    $x = ref($self)->new($x) unless ref $x;
    return $x->m3($y) if $x->{v};
    return $y->m1($x);
}
sub m3 {
    my ($self, $x) = @_;
    my $y = $self->new($x);
    $x = ref($self)->new($x) unless ref $x;
    return $x->m0($y) if $x->{v};
    return $y->m2($x);
}
package C4;
our @ISA = ('C3');
sub m0 {
    my ($self, $x) = @_;
    my $y = $self->new($x);
    $x = ref($self)->new($x) unless ref $x;
    return $x->m1($y) if $x->{v};
    return $y->m3($x);
}
sub m1 {
    my ($self, $x) = @_;
    my $y = $self->new($x);
    $x = ref($self)->new($x) unless ref $x;
    return $x->m2($y) if $x->{v};
    return $y->m0($x);
}
sub m2 {
    my ($self, $x) = @_;
    my $y = $self->new($x);
    $x = ref($self)->new($x) unless ref $x;
    return $x->m3($y) if $x->{v};
    return $y->m1($x);
}
sub m3 {
    my ($self, $x) = @_;
    my $y = $self->new($x);
    $x = ref($self)->new($x) unless ref $x;
    return $x->m0($y) if $x->{v};
    return $y->m2($x);
}
package C5;
our @ISA = ('C4');
sub m0 {
    my ($self, $x) = @_;
    my $y = $self->new($x);
    $x = ref($self)->new($x) unless ref $x;
    return $x->m1($y) if $x->{v};
    return $y->m3($x);
}
sub m1 {
    my ($self, $x) = @_;
    my $y = $self->new($x);
    $x = ref($self)->new($x) unless ref $x;
    return $x->m2($y) if $x->{v};
    return $y->m0($x);
}
sub m2 {
    my ($self, $x) = @_;
    my $y = $self->new($x);
    $x = ref($self)->new($x) unless ref $x;
    return $x->m3($y) if $x->{v};
    return $y->m1($x);
}
sub m3 {
    my ($self, $x) = @_;
    my $y = $self->new($x);
    $x = ref($self)->new($x) unless ref $x;
    return $x->m0($y) if $x->{v};
    return $y->m2($x);
}
package C6;
our @ISA = ('C5');
sub m0 {
    my ($self, $x) = @_;
    my $y = $self->new($x);
    $x = ref($self)->new($x) unless ref $x;
    return $x->m1($y) if $x->{v};
    return $y->m3($x);
}
sub m1 {
    my ($self, $x) = @_;
    my $y = $self->new($x);
    $x = ref($self)->new($x) unless ref $x;
    return $x->m2($y) if $x->{v};
    return $y->m0($x);
}
sub m2 {
    my ($self, $x) = @_;
    my $y = $self->new($x);
    $x = ref($self)->new($x) unless ref $x;
    return $x->m3($y) if $x->{v};
    return $y->m1($x);
}
sub m3 {
    my ($self, $x) = @_;
    my $y = $self->new($x);
    $x = ref($self)->new($x) unless ref $x;
    return $x->m0($y) if $x->{v};
    return $y->m2($x);
}
package C7;
our @ISA = ('C6');
sub m0 {
    my ($self, $x) = @_;
    my $y = $self->new($x);
    $x = ref($self)->new($x) unless ref $x;
    return $x->m1($y) if $x->{v};
    return $y->m3($x);
}
sub m1 {
    my ($self, $x) = @_;
    my $y = $self->new($x);
    $x = ref($self)->new($x) unless ref $x;
    return $x->m2($y) if $x->{v};
    return $y->m0($x);
}
sub m2 {
    my ($self, $x) = @_;
    my $y = $self->new($x);
    $x = ref($self)->new($x) unless ref $x;
    return $x->m3($y) if $x->{v};
    return $y->m1($x);
}
sub m3 {
    my ($self, $x) = @_;
    my $y = $self->new($x);
    $x = ref($self)->new($x) unless ref $x;
    return $x->m0($y) if $x->{v};
    return $y->m2($x);
}

package main;
sub f { my ($o) = @_; if ($o->isa("C0")) { $o->m0(C1->new(1))->foo; } }
1;
