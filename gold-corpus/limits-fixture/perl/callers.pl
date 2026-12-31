use strict;
use warnings;

package Bug { sub new { return bless {}, shift } sub title { return 'crash' } }

package Desk {
    use Moo;
    has top => (is => 'ro', coerce => sub { my ($raw) = @_; return $raw });
    sub BUILD { my ($self, $given) = @_; return }
}

package Sum {
    use overload '+' => \&add;
    sub new { return bless {}, shift }
    sub add { my ($self, $other) = @_; return $other }
}

package Jobs {
    use Minion;
    sub setup { my $m = Minion->new; $m->add_task(mail => sub { my ($job, $bug) = @_; return $bug }); return }
}

package Bus {
    sub new { my $self = bless {}, shift; $self->{note} = \&note; return $self }
    sub note { my ($bus, $heard) = @_; return $heard }
    sub send { my ($self, $name) = @_; return $self->{$name}->($self, Bug->new) }
}

package main;

Desk->new(top => Bug->new);
my $sum = Sum->new + Bug->new;

sub outer { my ($first) = @_; return inner($first) }
sub inner { my ($second) = @_; return $second }
outer(Bug->new);
