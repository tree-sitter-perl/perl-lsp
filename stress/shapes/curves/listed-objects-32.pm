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
package Tool9; sub new { bless {}, shift } sub run { my ($self, $of) = @_; return $of->step($self) }
package Tool10; sub new { bless {}, shift } sub run { my ($self, $of) = @_; return $of->step($self) }
package Tool11; sub new { bless {}, shift } sub run { my ($self, $of) = @_; return $of->step($self) }
package Tool12; sub new { bless {}, shift } sub run { my ($self, $of) = @_; return $of->step($self) }
package Tool13; sub new { bless {}, shift } sub run { my ($self, $of) = @_; return $of->step($self) }
package Tool14; sub new { bless {}, shift } sub run { my ($self, $of) = @_; return $of->step($self) }
package Tool15; sub new { bless {}, shift } sub run { my ($self, $of) = @_; return $of->step($self) }
package Tool16; sub new { bless {}, shift } sub run { my ($self, $of) = @_; return $of->step($self) }
package Tool17; sub new { bless {}, shift } sub run { my ($self, $of) = @_; return $of->step($self) }
package Tool18; sub new { bless {}, shift } sub run { my ($self, $of) = @_; return $of->step($self) }
package Tool19; sub new { bless {}, shift } sub run { my ($self, $of) = @_; return $of->step($self) }
package Tool20; sub new { bless {}, shift } sub run { my ($self, $of) = @_; return $of->step($self) }
package Tool21; sub new { bless {}, shift } sub run { my ($self, $of) = @_; return $of->step($self) }
package Tool22; sub new { bless {}, shift } sub run { my ($self, $of) = @_; return $of->step($self) }
package Tool23; sub new { bless {}, shift } sub run { my ($self, $of) = @_; return $of->step($self) }
package Tool24; sub new { bless {}, shift } sub run { my ($self, $of) = @_; return $of->step($self) }
package Tool25; sub new { bless {}, shift } sub run { my ($self, $of) = @_; return $of->step($self) }
package Tool26; sub new { bless {}, shift } sub run { my ($self, $of) = @_; return $of->step($self) }
package Tool27; sub new { bless {}, shift } sub run { my ($self, $of) = @_; return $of->step($self) }
package Tool28; sub new { bless {}, shift } sub run { my ($self, $of) = @_; return $of->step($self) }
package Tool29; sub new { bless {}, shift } sub run { my ($self, $of) = @_; return $of->step($self) }
package Tool30; sub new { bless {}, shift } sub run { my ($self, $of) = @_; return $of->step($self) }
package Tool31; sub new { bless {}, shift } sub run { my ($self, $of) = @_; return $of->step($self) }
package Tool32; sub new { bless {}, shift } sub run { my ($self, $of) = @_; return $of->step($self) }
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
    my $u9 = Tool9->new;
    my $u10 = Tool10->new;
    my $u11 = Tool11->new;
    my $u12 = Tool12->new;
    my $u13 = Tool13->new;
    my $u14 = Tool14->new;
    my $u15 = Tool15->new;
    my $u16 = Tool16->new;
    my $u17 = Tool17->new;
    my $u18 = Tool18->new;
    my $u19 = Tool19->new;
    my $u20 = Tool20->new;
    my $u21 = Tool21->new;
    my $u22 = Tool22->new;
    my $u23 = Tool23->new;
    my $u24 = Tool24->new;
    my $u25 = Tool25->new;
    my $u26 = Tool26->new;
    my $u27 = Tool27->new;
    my $u28 = Tool28->new;
    my $u29 = Tool29->new;
    my $u30 = Tool30->new;
    my $u31 = Tool31->new;
    my $u32 = Tool32->new;
    return ($u1, $u2, $u3, $u4, $u5, $u6, $u7, $u8, $u9, $u10, $u11, $u12, $u13, $u14, $u15, $u16, $u17, $u18, $u19, $u20, $u21, $u22, $u23, $u24, $u25, $u26, $u27, $u28, $u29, $u30, $u31, $u32);
}
sub all {
    my ($self, $first) = @_;
    my ($t1, $t2, $t3, $t4, $t5, $t6, $t7, $t8, $t9, $t10, $t11, $t12, $t13, $t14, $t15, $t16, $t17, $t18, $t19, $t20, $t21, $t22, $t23, $t24, $t25, $t26, $t27, $t28, $t29, $t30, $t31, $t32) = $self->step($first)->tools($first);
    $t1->run($self);
    $t2->run($self);
    $t3->run($self);
    $t4->run($self);
    $t5->run($self);
    $t6->run($self);
    $t7->run($self);
    $t8->run($self);
    $t9->run($self);
    $t10->run($self);
    $t11->run($self);
    $t12->run($self);
    $t13->run($self);
    $t14->run($self);
    $t15->run($self);
    $t16->run($self);
    $t17->run($self);
    $t18->run($self);
    $t19->run($self);
    $t20->run($self);
    $t21->run($self);
    $t22->run($self);
    $t23->run($self);
    $t24->run($self);
    $t25->run($self);
    $t26->run($self);
    $t27->run($self);
    $t28->run($self);
    $t29->run($self);
    $t30->run($self);
    $t31->run($self);
    $t32->run($self);
    return $t1->run($self) || $t2->run($self) || $t3->run($self) || $t4->run($self) || $t5->run($self) || $t6->run($self) || $t7->run($self) || $t8->run($self) || $t9->run($self) || $t10->run($self) || $t11->run($self) || $t12->run($self) || $t13->run($self) || $t14->run($self) || $t15->run($self) || $t16->run($self) || $t17->run($self) || $t18->run($self) || $t19->run($self) || $t20->run($self) || $t21->run($self) || $t22->run($self) || $t23->run($self) || $t24->run($self) || $t25->run($self) || $t26->run($self) || $t27->run($self) || $t28->run($self) || $t29->run($self) || $t30->run($self) || $t31->run($self) || $t32->run($self);
}
1;
