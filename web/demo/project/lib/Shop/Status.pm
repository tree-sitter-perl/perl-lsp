package Shop::Status;
use strict;
use warnings;

my %label = ( new => 'New', paid => 'Paid', shipped => 'On its way' );

sub load { my ( $class, $state ) = @_; return bless { state => $state }, $class }

# One is_... method per status, installed in a loop.
for my $state ( keys %label ) {
    no strict 'refs';
    *{"is_$state"} = sub { $_[0]{state} eq $state };
}

1;
