package CrossB;
use CrossA;
sub new { bless {}, shift }
sub node { my $self = shift; return { b => 'x', other => CrossA->new->node } if $self->{more}; return { b => 'y' } }
sub probe { my $self = shift; return $self->node->{other}{other}{other}{a} }
1;
