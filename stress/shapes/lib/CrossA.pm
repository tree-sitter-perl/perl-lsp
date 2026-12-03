package CrossA;
# Two files whose subs return each other's shapes.
use CrossB;
sub new { bless {}, shift }
sub node { my $self = shift; return { a => 1, other => CrossB->new->node } }
sub probe { my $self = shift; return $self->node->{other}{other}{other}{b} }
1;
