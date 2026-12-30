package TypedLate2;
# What a hash holds after code that may have changed it, where typing one of
# its values comes back round to the hash the value was copied from: the value
# is still being solved, and only shows it once typed (xCAT's esx.pm).
use strict;
use warnings;
my (%host, %guest);

sub scan {
    foreach my $h (keys %host) {
        foreach my $n (keys %{ $host{$h}->{nodes} }) { $guest{$n}->{conn} = $host{$h}->{conn}; }
    }
}

sub show1 {
    my %args = @_;
    if (not defined $args{view}) {
        $args{view} = $guest{ $args{node} }->{conn}->find(name => $args{node});
    }
    if (not $args{view}->{config}) { return; }
    my $view = $args{view};
    foreach (@{ $view->layout->file }) {
        if ($_->type eq 'config') { $_->name =~ /(x)/; my $c = $host{ $args{host} }->{map1}->{$1}; last; }
    }
}

sub show2 {
    my %args = @_;
    if (not defined $args{view}) {
        $args{view} = $guest{ $args{node} }->{conn}->find(name => $args{node});
    }
    if (not $args{view}->{config}) { return; }
    my $view = $args{view};
    foreach (@{ $view->layout->file }) {
        if ($_->type eq 'config') { $_->name =~ /(x)/; my $c = $host{ $args{host} }->{map2}->{$1}; last; }
    }
}

1;
