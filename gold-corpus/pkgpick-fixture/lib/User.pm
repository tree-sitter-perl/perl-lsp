package User;
use Two;
use SplitA;
use SplitB;
use Exp qw(run);

sub go {
    Two::Inner->make(1, 2);
    my $s = Split->new;
    $s->b_one(1, 2);
    run(1, 2);
    Exp::run(1, 2);
    Two::Inner::make(1, 2);
    Split::missing(1);
}
1;
