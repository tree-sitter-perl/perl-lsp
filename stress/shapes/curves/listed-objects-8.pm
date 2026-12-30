# A list whose every value is an object of its own class, each called for
# itself while the list is still being solved. A call asked of the class in
# every place, not its own, asks N methods N times.
package Tool1; sub new { bless {}, shift } sub run { my ($self, $of) = @_; return $of->step($self) }
package Tool2; sub new { bless {}, shift } sub run { my ($self, $of) = @_; return $of->step($self) }
package Tool3; sub new { bless {}, shift } sub run { my ($self, $of) = @_; return $of->step($self) }
package Tool4; sub new { bless {}, shift } sub run { my ($self, $of) = @_; return $of->step($self) }
package Tool5; sub new { bless {}, shift } sub run { my ($self, $of) = @_; return $of->step($self) }
package Tool6; sub new { bless {}, shift } sub run { my ($self, $of) = @_; return $of->step($self) }
package Tool7; sub new { bless {}, shift } sub run { my ($self, $of) = @_; return $of->step($self) }
package Tool8; sub new { bless {}, shift } sub run { my ($self, $of) = @_; return $of->step($self) }
package Shop;
sub new { bless {}, shift }
sub step { my ($self, $tool) = @_; return $tool ? $self->all($tool) : $self }
sub tools {
    my ($self, $first) = @_;
    my $u1 = $first || Tool1->new;
    my $u2 = Tool2->new;
    my $u3 = Tool3->new;
    my $u4 = Tool4->new;
    my $u5 = Tool5->new;
    my $u6 = Tool6->new;
    my $u7 = Tool7->new;
    my $u8 = Tool8->new;
    return ($u1, $u2, $u3, $u4, $u5, $u6, $u7, $u8);
}
sub all {
    my ($self, $first) = @_;
    my ($t1, $t2, $t3, $t4, $t5, $t6, $t7, $t8) = $self->step($first)->tools($first);
    $t1->run($self);
    $t2->run($self);
    $t3->run($self);
    $t4->run($self);
    $t5->run($self);
    $t6->run($self);
    $t7->run($self);
    $t8->run($self);
    return $t1->run($self) || $t2->run($self) || $t3->run($self) || $t4->run($self) || $t5->run($self) || $t6->run($self) || $t7->run($self) || $t8->run($self);
}
1;
