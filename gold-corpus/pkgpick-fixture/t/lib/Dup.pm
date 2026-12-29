package Dup;
use Exporter 'import';
our @EXPORT_OK = ('f');

# The copy the tests load.
sub f { my ($mock_a, $mock_b) = @_; return { m => 1 } }
sub m { my ($class, $mock) = @_; return { m => 1 } }
1;
