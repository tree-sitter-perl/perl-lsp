use v5.38;
use experimental 'class';

class Cart {}
class User {}
class Box {
    field $x :param;
    method open { $x }
}

my @queue  = (Box->new(x => Cart->new), Box->new(x => User->new));
my $first  = shift(@queue)->open;
my $second = shift(@queue)->open;

my @things = @ARGV;    # could be anything
die "carts only\n" if grep { !$_->isa('Cart') } @things;

for my $box (map { Box->new(x => $_) } @things) {
    my $thing = $box->open;
}
